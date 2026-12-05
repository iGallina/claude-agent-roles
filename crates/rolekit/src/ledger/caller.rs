//! GEN-6: the caller lease comes from `ROLEKIT_SESSION`. With no variable the caller is the
//! operator only in a sandbox home or when it holds the operator token file (F-01).
use super::refuse;
use crate::error::{Res, fail};
use crate::leases::{self, Lease};
use rusqlite::Connection;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const SESSION_VAR: &str = "ROLEKIT_SESSION";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Operator,
    Session(Lease),
}

/// Resolves the caller. A session id with no lease, or with only a `retired` or `vacant` lease,
/// is refused (LSE-3): a stale session changes no state.
pub fn resolve(conn: &Connection, session: Option<&str>) -> Res<Caller> {
    let Some(id) = session.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Caller::Operator);
    };
    match leases::by_session(conn, id)? {
        Some(l) if l.state == "active" => Ok(Caller::Session(l)),
        Some(l) => Err(refuse(
            "LSE-3",
            format!(
                "the lease of {} is {}; a retired session changes no state",
                l.role_key, l.state
            ),
        )),
        None => Err(refuse("GEN-6", "ROLEKIT_SESSION names no lease")),
    }
}

/// The caller of this process. With no `ROLEKIT_SESSION` the caller is the operator only when
/// the home is a sandbox or the operator token file is valid (F-01).
pub fn from_env(conn: &Connection) -> Res<Caller> {
    let session = std::env::var(SESSION_VAR).ok();
    if session.as_deref().is_none_or(|s| s.trim().is_empty())
        && let Some(db) = conn.path().filter(|p| !p.is_empty())
        && let Some(home) = Path::new(db).parent()
    {
        require_operator(home)?;
    }
    resolve(conn, session.as_deref())
}

pub const TOKEN_FILE_VAR: &str = "ROLEKIT_OPERATOR_TOKEN_FILE";
const TOKEN_HEX_LEN: usize = 64;
const VALID: &str = "rolekit operator init, then run the command again";

/// Where the operator token lives: `$ROLEKIT_OPERATOR_TOKEN_FILE` outside a sandbox home, else
/// `$XDG_CONFIG_HOME/rolekit/operator-token` (default `$HOME/.config/rolekit/operator-token`).
pub fn token_path(sandbox: bool) -> Res<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    if !sandbox && let Some(p) = env(TOKEN_FILE_VAR) {
        return Ok(PathBuf::from(p));
    }
    let base = match (env("XDG_CONFIG_HOME"), env("HOME")) {
        (Some(x), _) if Path::new(&x).is_absolute() => PathBuf::from(x),
        (_, Some(h)) if Path::new(&h).is_absolute() => PathBuf::from(h).join(".config"),
        _ => {
            return fail(
                crate::error::NONE,
                "refused GEN-6: neither XDG_CONFIG_HOME nor HOME is an absolute path. Valid: set \
                 ROLEKIT_OPERATOR_TOKEN_FILE=/absolute/path",
            );
        }
    };
    Ok(base.join("rolekit").join("operator-token"))
}

/// Resolves a path the way the kernel does: a relative path starts at the current directory,
/// and `..` applies after the link of the component before it. Each existing component is
/// canonicalized, so a path that does not exist yet still resolves under a linked prefix
/// (macOS `/var`), and `<out>/link/../tok` cannot escape a home that `link` enters (H-04).
fn real_path(p: &Path) -> PathBuf {
    use std::path::Component;
    let absolute;
    let path = if p.is_absolute() {
        p
    } else {
        match std::env::current_dir() {
            Ok(cwd) => {
                absolute = cwd.join(p);
                &absolute
            }
            Err(_) => p,
        }
    };
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                out.push(name);
                if let Ok(real) = out.canonicalize() {
                    out = real;
                }
            }
        }
    }
    strip_data_volume(out)
}

/// macOS keeps `/System/Volumes/Data<path>` as a firmlink alias of `<path>` and `canonicalize`
/// does not fold it, so a token path named through the alias would pass as outside the home.
/// Both sides of a comparison go through here, so the fold stays consistent.
fn strip_data_volume(p: PathBuf) -> PathBuf {
    if cfg!(target_os = "macos") {
        if let Ok(rest) = p.strip_prefix("/System/Volumes/Data") {
            return Path::new("/").join(rest);
        }
    }
    p
}

/// True when `path` (which may not exist yet) lies under `home`.
fn inside(path: &Path, home: &Path) -> bool {
    real_path(path).starts_with(real_path(home))
}

/// SHA-256 of the token text, as lower-case hex: what the store keeps (D8).
fn token_hash(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The hash that `rolekit operator init` stored, if any. A store without the table has none.
fn stored_hash(home: &Path) -> Option<String> {
    let conn = crate::db::open(home).ok()?;
    conn.query_row(
        "SELECT token_sha256 FROM operator_proof WHERE id = 1",
        [],
        |r| r.get(0),
    )
    .ok()
}

/// `Ok` when the token file holds the token whose hash the store keeps and no other account can
/// read it (F-01): a file that only has the right shape is no proof.
fn check_token(path: &Path, home: &Path) -> Result<(), String> {
    if inside(path, home) {
        return Err(format!("{} sits inside ROLEKIT_HOME", path.display()));
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|_| format!("no operator token file at {}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "{} has mode {:o}; group and other bits must be clear (chmod 600)",
            path.display(),
            meta.mode() & 0o777
        ));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    let t = text.trim();
    if t.len() != TOKEN_HEX_LEN || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{} holds no operator token", path.display()));
    }
    match stored_hash(home) {
        Some(h) if h == token_hash(t) => Ok(()),
        Some(_) => Err(format!(
            "{} does not match the token of this ROLEKIT_HOME",
            path.display()
        )),
        None => Err("this ROLEKIT_HOME has no operator token on record".to_string()),
    }
}

/// F-01: a caller with no `ROLEKIT_SESSION` is the operator only in a sandbox home or with the
/// token file that `operator init` made for this home. A session that unsets the variable gets no
/// authority.
pub fn require_operator(home: &Path) -> Res<()> {
    let sandbox = crate::db::is_sandbox(home);
    if sandbox {
        return Ok(());
    }
    token_path(false)
        .map_err(|e| e.msg)
        .and_then(|p| check_token(&p, home))
        .or_else(|why| {
            crate::error::refuse_why("GEN-6", format!("no operator proof: {why}"), VALID)
        })
}

/// `rolekit operator init`: creates the token file (mode 0600) and stores its SHA-256 in the store
/// of `home`; prints its path, never the token. The home must have a store.
pub fn init_token(home: &Path) -> Res<PathBuf> {
    if std::env::var(SESSION_VAR).is_ok_and(|s| !s.trim().is_empty()) {
        return crate::error::refuse_why(
            "GEN-6",
            "a session cannot create the operator token",
            "rolekit operator init, run by the operator",
        );
    }
    let mut conn = crate::db::open(home)?;
    let path = token_path(crate::db::is_sandbox(home))?;
    if inside(&path, home) {
        return fail(
            crate::error::NONE,
            "refused GEN-6: the token file must sit outside ROLEKIT_HOME. Valid: \
             ROLEKIT_OPERATOR_TOKEN_FILE=/path/outside/home rolekit operator init",
        );
    }
    // D12: a token on record is never replaced. The caller may proceed only when the current
    // token file proves it; the file is still never overwritten, and the stored hash never moves.
    if stored_hash(home).is_some() {
        let why = match check_token(&path, home) {
            Ok(()) => "an operator token is already on record; it is never overwritten".to_string(),
            Err(why) => format!(
                "an operator token is already on record; the current token does not prove the \
                 caller: {why}"
            ),
        };
        return crate::error::refuse_why(
            "GEN-6",
            why,
            "use the current token, or delete the operator_proof row as SECURITY.md documents",
        );
    }
    let io = |e: std::io::Error| crate::error::Fail {
        code: crate::error::ERR,
        msg: format!("{}: {e}", path.display()),
    };
    let db = |e: rusqlite::Error| crate::error::Fail {
        code: crate::error::ERR,
        msg: format!("store: {e}"),
    };
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(io)?;
    }
    let mut bytes = [0u8; TOKEN_HEX_LEN / 2];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .map_err(io)?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return crate::error::refuse_why(
                "GEN-6",
                format!("{} exists; it is never overwritten", path.display()),
                "rm the file yourself, then rolekit operator init",
            );
        }
        Err(e) => return Err(io(e)),
    };
    f.write_all(hex.as_bytes()).map_err(io)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(io)?;
    // H-09: the CLI clock stamps `set_at`, and the policy change gets one `events` row with a
    // scope (STO-3). The file is removed again on a store error.
    let at = crate::clock::now()?;
    let stored = crate::db::migrate(&conn).and_then(|()| {
        let tx = conn.transaction().map_err(db)?;
        tx.execute(
            "INSERT INTO operator_proof (id, token_sha256, set_at) VALUES (1, ?1, ?2)",
            rusqlite::params![token_hash(&hex), at],
        )
        .and_then(|_| {
            tx.execute(
                "INSERT INTO events (scope, kind, subject, detail_json, created_at) \
                 VALUES (?1, 'operator_proof', 'operator', ?2, ?3)",
                rusqlite::params![
                    crate::wiring::SET_SCOPE,
                    serde_json::json!({"action": "init"}).to_string(),
                    at
                ],
            )
            .map(|_| ())
        })
        .map_err(db)
        .and_then(|()| tx.commit().map_err(db))
    });
    if let Err(e) = stored {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

impl Caller {
    pub fn lease(&self, verb: &str) -> Res<&Lease> {
        match self {
            Caller::Session(l) => Ok(l),
            Caller::Operator => Err(refuse(
                "GEN-6",
                format!("`{verb}` is a session verb: set {SESSION_VAR}"),
            )),
        }
    }
}

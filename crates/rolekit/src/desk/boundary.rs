use super::{sql, view};
use crate::error::{DRIFT, Fail, NONE, Res, fail};
use crate::store::write_atomic;
use rusqlite::Connection;
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Eq, PartialEq)]
pub struct Scope(String);

impl Scope {
    /// The caller must obtain the scope from a trusted lease or an operator request.
    pub fn new(value: &str) -> Res<Self> {
        if value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return fail(NONE, "invalid desk scope");
        }
        Ok(Self(value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Use this in doctor before opening the aggregate database.
pub fn check_store_mode(path: &Path) -> Res<()> {
    let metadata = fs::symlink_metadata(path).map_err(io)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return fail(
            DRIFT,
            "release blocker: desk store must be a private regular file",
        );
    }
    Ok(())
}

pub(super) fn doctor_store(home: &Path) -> Res<()> {
    let path = home.join("rolekit.db");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        _ => check_store_mode(&path),
    }
}

fn io(error: std::io::Error) -> Fail {
    Fail {
        code: DRIFT,
        msg: format!("desk storage: {error}"),
    }
}

fn payload_error(error: serde_json::Error) -> Fail {
    Fail {
        code: DRIFT,
        msg: format!("Desk scoped payload: {error}"),
    }
}

fn directory(path: &Path) -> Res<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io(error)),
    }
    let metadata = fs::symlink_metadata(path).map_err(io)?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return fail(DRIFT, "desk scope directory must be private");
    }
    Ok(())
}

pub struct ScopedStore {
    home: PathBuf,
    base: PathBuf,
    scope: Scope,
}

impl ScopedStore {
    pub fn open(home: &Path, scope: Scope) -> Res<Self> {
        let root = home.join("desk-scopes");
        let base = root.join(scope.as_str());
        directory(&root)?;
        directory(&base)?;
        Ok(Self {
            home: home.to_path_buf(),
            base,
            scope,
        })
    }

    pub fn scope(&self) -> &str {
        self.scope.as_str()
    }

    /// The one store `rolekit.db` (STO-1); every desk table keys its rows by `scope`. The scope
    /// directory keeps only `desk.md` and the lock.
    pub fn connect(&self) -> Res<Connection> {
        let db = crate::ledger::open(&self.home)?;
        check_store_mode(&self.home.join(crate::db::DB_FILE))?;
        Ok(db)
    }

    pub fn save_row(&self, row: &view::Row) -> Res<()> {
        use sha2::{Digest, Sha256};
        let db = self.connect()?;
        let payload = serde_json::to_vec(&(&row.title, &row.description)).map_err(payload_error)?;
        let name = format!("{:x}.json", Sha256::digest(&payload));
        let dir = self.base.join("payloads");
        directory(&dir)?;
        let _lock = crate::store::Store::locked(&self.base)?;
        write_atomic(&dir, &name, &payload)?;
        let stored = view::Row {
            key: row.key.clone(),
            kind: row.kind,
            title: format!("@payload:{name}"),
            description: String::new(),
            latest_safe_answer_at: row.latest_safe_answer_at,
            created_at: row.created_at,
            est_minutes: row.est_minutes,
            owner_visible: row.owner_visible,
            priority: None,
        };
        view::save(&db, self.scope(), &stored)
    }

    /// DSK-31 (F-95): client text goes to a private file of the scope; the aggregate store keeps
    /// only the `@payload:<sha256>.json` pointer that this returns.
    pub fn put_text(&self, texts: &[&str]) -> Res<String> {
        use sha2::{Digest, Sha256};
        let payload = serde_json::to_vec(texts).map_err(payload_error)?;
        let name = format!("{:x}.json", Sha256::digest(&payload));
        let dir = self.base.join("payloads");
        directory(&dir)?;
        if !dir.join(&name).exists() {
            let _lock = crate::store::Store::locked(&self.base)?;
            write_atomic(&dir, &name, &payload)?;
        }
        Ok(format!("@payload:{name}"))
    }

    /// The texts behind a pointer of `put_text` or `save_row`; any other text comes back as is.
    pub fn get_text(&self, pointer: &str) -> Res<Vec<String>> {
        let Some(name) = pointer.strip_prefix("@payload:") else {
            return Ok(vec![pointer.to_string()]);
        };
        if !name
            .strip_suffix(".json")
            .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return fail(DRIFT, "invalid scoped Desk payload pointer");
        }
        let path = self.base.join("payloads").join(name);
        check_store_mode(&path)?;
        let body = fs::read(path).map_err(io)?;
        serde_json::from_slice(&body).map_err(payload_error)
    }

    fn load_text(&self, row: &mut view::Row) -> Res<()> {
        let Some(name) = row.title.strip_prefix("@payload:") else {
            return Ok(());
        };
        if !name
            .strip_suffix(".json")
            .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return fail(DRIFT, "invalid scoped Desk payload pointer");
        }
        let mut texts = self.get_text(&row.title)?.into_iter();
        row.title = texts.next().unwrap_or_default();
        row.description = texts.next().unwrap_or_default();
        Ok(())
    }

    pub fn render(&self, slots: usize) -> Res<view::View> {
        let db = self.connect()?;
        // The existing store lock also serializes Markdown generation on this scope.
        let _lock = crate::store::Store::locked(&self.base)?;
        let view = view::query(&db, self.scope(), slots, |row| self.load_text(row))?;
        write_atomic(&self.base, "desk.md", view.markdown().as_bytes())?;
        Ok(view)
    }

    pub fn markdown_path(&self) -> PathBuf {
        self.base.join("desk.md")
    }
}
/// Derive the reader's scope from the active lease. An explicit scope must match that lease.
pub fn reader_scope(home: &Path, session: Option<&str>, requested: Option<&str>) -> Res<Scope> {
    use rusqlite::{OpenFlags, OptionalExtension};
    let Some(session) = session else {
        return Scope::new(requested.ok_or_else(|| Fail {
            code: NONE,
            msg: "operator desk view requires --scope".into(),
        })?);
    };
    if !crate::key::is_agent_id(session) {
        return fail(NONE, "desk reader needs an active lease");
    }
    let path = home.join("rolekit.db");
    check_store_mode(&path)?;
    let db = sql(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    ))?;
    let selected: Option<String> = sql(db.query_row(
        "SELECT min(scope) FROM leases WHERE holder_session_id=?1 AND state='active' HAVING count(*)=1",
        [session], |row| row.get(0),
    ).optional())?;
    let Some(scope) = selected else {
        return fail(NONE, "desk reader needs an active lease");
    };
    if requested.is_some_and(|requested| requested != scope) {
        return fail(NONE, "desk scope does not match the active lease");
    }
    Scope::new(&scope)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_file_mode() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("rolekit.db");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            check_store_mode(&file)
                .unwrap_err()
                .msg
                .contains("release blocker")
        );
        assert!(
            super::super::dispatch("doctor", &[], home.path())
                .unwrap()
                .is_err()
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        check_store_mode(&file).unwrap();
        assert!(super::super::dispatch("doctor", &[], home.path()).is_none());
        assert!(Scope::new("../other").is_err());
    }
}

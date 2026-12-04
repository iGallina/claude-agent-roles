//! On-disk store under `ROLEKIT_HOME`: `assignments.json`, mode 0600, atomic write (temp file,
//! fsync, rename) under an exclusive lock.
use crate::error::{DRIFT, Fail, Res, fail};
use crate::state::State;
use fs2::FileExt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub struct Store {
    dir: PathBuf,
    _lock: Option<File>,
}

fn io_fail(what: &Path, e: std::io::Error) -> Fail {
    Fail {
        code: DRIFT,
        msg: format!("{}: {e}", what.display()),
    }
}

impl Store {
    fn open(dir: &Path, locked: bool) -> Res<Store> {
        let dir = dir.to_path_buf();
        if !locked {
            return Ok(Store { dir, _lock: None });
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| io_fail(&dir, e))?;
        let lock = dir.join("assignments.lock");
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock)
            .map_err(|e| io_fail(&lock, e))?;
        f.lock_exclusive().map_err(|e| io_fail(&lock, e))?;
        Ok(Store {
            dir,
            _lock: Some(f),
        })
    }

    /// Takes the exclusive lock, held until the `Store` drops.
    pub fn locked(dir: &Path) -> Res<Store> {
        Store::open(dir, true)
    }

    /// Read-only view (no lock needed: writes are atomic renames).
    pub fn shared(dir: &Path) -> Res<Store> {
        Store::open(dir, false)
    }

    fn file(&self) -> PathBuf {
        self.dir.join("assignments.json")
    }

    /// A missing file is an empty state. A corrupt file is an error and is left untouched.
    pub fn load(&self) -> Res<State> {
        let p = self.file();
        match fs::read_to_string(&p) {
            Ok(t) => serde_json::from_str(&t).or_else(|e| {
                fail(
                    DRIFT,
                    format!("{} is corrupt, left untouched: {e}", p.display()),
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => fail(DRIFT, format!("{} unreadable: {e}", p.display())),
        }
    }

    pub fn save(&self, st: &State) -> Res<()> {
        let mut body = serde_json::to_vec_pretty(st).expect("state serializes");
        body.push(b'\n');
        write_atomic(&self.dir, "assignments.json", &body)
    }
}

/// Writes `<dir>/<name>` atomically: temp file in the same directory (mode 0600), fsync, rename.
/// A crash leaves the old file whole.
pub fn write_atomic(dir: &Path, name: &str, body: &[u8]) -> Res<()> {
    let p = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp.{}", std::process::id()));
    let io = |e: std::io::Error| io_fail(&p, e);
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(io)?;
    f.write_all(body).and_then(|_| f.sync_all()).map_err(io)?;
    // Test-only fault: a crash after the temp file exists, before the rename.
    if crate::clock::sandbox_env("ROLEKIT_FAULT_AFTER_TEMP").is_some() {
        eprintln!("rolekit: injected fault after temp file");
        std::process::exit(70);
    }
    fs::rename(&tmp, &p).map_err(io)?;
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

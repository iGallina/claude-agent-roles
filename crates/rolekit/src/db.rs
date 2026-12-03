//! The SQLite store (STO-1 to STO-3): one file `rolekit.db` in WAL mode under `ROLEKIT_HOME`.
//! Phase 1 holds `monitors` and `events`. The roster of the earlier phases stays in
//! `assignments.json` (see `store`); Phase 2 moves leases into this file.
use crate::error::{ERR, Fail, Res, fail};
use rusqlite::Connection;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

pub const DB_FILE: &str = "rolekit.db";
pub const SANDBOX_MARK: &str = ".sandbox";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS monitors (
  name TEXT PRIMARY KEY,
  scope TEXT NOT NULL CHECK (scope <> ''),
  interval_secs INTEGER NOT NULL CHECK (interval_secs > 0),
  late_after INTEGER NOT NULL CHECK (late_after > 0),
  state TEXT NOT NULL CHECK (state IN ('ok','late','failing','needs-hands')),
  last_ok_at TEXT,
  last_beat_at TEXT,
  last_beat_kind TEXT CHECK (last_beat_kind IS NULL OR last_beat_kind IN ('ok','fail','needs-hands')),
  last_count INTEGER,
  last_proof TEXT,
  episode_id INTEGER,
  repeat_count INTEGER NOT NULL DEFAULT 0,
  runbook_step TEXT,
  canary_required INTEGER NOT NULL DEFAULT 0 CHECK (canary_required IN (0,1)),
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope TEXT NOT NULL CHECK (scope <> ''),
  kind TEXT NOT NULL,
  subject TEXT NOT NULL,
  detail_json TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS events_no_update BEFORE UPDATE ON events
BEGIN SELECT RAISE(ABORT, 'STO-3: events are append-only'); END;
CREATE TRIGGER IF NOT EXISTS events_no_delete BEFORE DELETE ON events
BEGIN SELECT RAISE(ABORT, 'STO-3: events are append-only'); END;
";

fn db_fail(e: rusqlite::Error) -> Fail {
    Fail {
        code: ERR,
        msg: format!("store: {e}"),
    }
}

/// Makes `ROLEKIT_HOME` (mode 0700), the store in WAL mode, and with `sandbox` the mark file.
pub fn init(home: &Path, sandbox: bool) -> Res<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .or_else(|e| fail(ERR, format!("{}: {e}", home.display())))?;
    let conn = Connection::open(home.join(DB_FILE)).map_err(db_fail)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(db_fail)?;
    conn.execute_batch(SCHEMA).map_err(db_fail)?;
    if sandbox {
        std::fs::write(home.join(SANDBOX_MARK), "made by rolekit init --sandbox\n")
            .or_else(|e| fail(ERR, format!("{}: {e}", home.display())))?;
    }
    Ok(())
}

/// Opens the store that `init` made. A missing store is an error, never a silent create.
pub fn open(home: &Path) -> Res<Connection> {
    let p = home.join(DB_FILE);
    if !p.exists() {
        return fail(
            ERR,
            format!("no store at {}: run rolekit init", p.display()),
        );
    }
    let conn = Connection::open(&p).map_err(db_fail)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(db_fail)?;
    Ok(conn)
}

pub fn is_sandbox(home: &Path) -> bool {
    home.join(SANDBOX_MARK).is_file()
}

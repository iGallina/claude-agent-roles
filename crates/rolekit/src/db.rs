//! The SQLite store (STO-1 to STO-3): one file `rolekit.db` in WAL mode under `ROLEKIT_HOME`.
//! Phase 1 holds `monitors` and `events`. The roster of the earlier phases stays in
//! `assignments.json` (see `store`); Phase 2 moves leases into this file.
use crate::error::{ERR, Fail, Res, fail};
use rusqlite::Connection;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

pub const DB_FILE: &str = "rolekit.db";
pub const SANDBOX_MARK: &str = ".sandbox";

/// One migration fragment for each area, applied in this order, once. A lane adds one file under
/// `migrations/` and one line here. A fragment is idempotent SQL (`IF NOT EXISTS`) and never
/// edits another area's table.
pub const MIGRATIONS: &[(&str, &str)] = &[
    ("monitor", include_str!("../migrations/monitor.sql")),
    ("ledger", crate::ledger::MIGRATION),
    ("ledger-envelope", crate::ledger::ENVELOPE_MIGRATION),
    ("ledger-wake", crate::ledger::wake::MIGRATION),
    ("chain", crate::chain::MIGRATION),
    ("pools", crate::pools::SCHEMA_SQL),
    ("digest", crate::digest::MIGRATION),
    // Lifecycle (Phase 3): the `done_when` command of an ephemeral brief (LIF-8).
    ("lifecycle", "ALTER TABLE leases ADD COLUMN done_when TEXT;"),
    ("desk-exec-jobs", include_str!("desk/exec_v2.sql")),
    ("desk-exec", include_str!("desk/exec.sql")),
    ("desk-core", crate::desk::cli::MIGRATION),
    ("desk-core-v2", include_str!("desk/core_v2.sql")),
    ("door-origin", include_str!("door_origin.sql")),
    ("receipt", include_str!("../migrations/receipt.sql")),
    // The stall rule: a rotation links its generations, and a redelivery keeps the first time.
    (
        "ledger-stall",
        "ALTER TABLE leases ADD COLUMN rotated_from INTEGER; ALTER TABLE message_records ADD COLUMN first_at TEXT;",
    ),
    // W3: an idle holder that waits on something it started (`Busy::Waiting`).
    (
        "ledger-waiting",
        "ALTER TABLE agent_state ADD COLUMN waiting INTEGER NOT NULL DEFAULT 0;",
    ),
    // A holder whose turn ended in an error (`Busy::Errored`).
    (
        "ledger-errored",
        "ALTER TABLE agent_state ADD COLUMN errored INTEGER NOT NULL DEFAULT 0;",
    ),
    // Reserve, run, commit: a spawn or delegate reserves its key outside the runner call so the
    // wrapper never holds the store's write lock. A crash leaves a row that expires.
    (
        "spawn-reservations",
        "CREATE TABLE IF NOT EXISTS spawn_reservations (
            role_key   TEXT PRIMARY KEY,
            pool       TEXT,
            scope      TEXT NOT NULL CHECK (scope <> ''),
            token      TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        );",
    ),
    // Delivery sends with no write lock: one claim for each holder's batch (`ledger/claim.rs`).
    (
        "delivery-claims",
        "CREATE TABLE IF NOT EXISTS delivery_claims (
            role_key   TEXT PRIMARY KEY,
            generation INTEGER NOT NULL,
            token      TEXT NOT NULL,
            row_ids    TEXT NOT NULL,
            at         TEXT NOT NULL
        );",
    ),
    // D8: the SHA-256 of the operator token that `rolekit operator init` made for this home.
    (
        "operator",
        "CREATE TABLE IF NOT EXISTS operator_proof (id INTEGER PRIMARY KEY CHECK (id = 1), token_sha256 TEXT NOT NULL, set_at TEXT NOT NULL);",
    ),
];

const MIGRATION_LOG: &str = "CREATE TABLE IF NOT EXISTS schema_migrations (area TEXT PRIMARY KEY, applied_at TEXT NOT NULL);";

/// Applies each fragment of `MIGRATIONS` that the file has not seen. Safe to call on every open.
pub fn migrate(conn: &Connection) -> Res<()> {
    persist_wal(conn);
    conn.execute_batch(MIGRATION_LOG).map_err(db_fail)?;
    for (area, sql) in MIGRATIONS {
        let seen: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM schema_migrations WHERE area = ?1)",
                [area],
                |r| r.get(0),
            )
            .map_err(db_fail)?;
        if !seen {
            run_fragment(
                conn,
                sql.starts_with(FK_OFF),
                &format!(
                    "BEGIN IMMEDIATE;\n{sql}\nINSERT INTO schema_migrations (area, applied_at) VALUES ('{area}', datetime('now'));\nCOMMIT;"
                ),
            )?;
        }
    }
    Ok(())
}

/// A fragment that starts with this line rebuilds a table: `migrate` turns foreign keys off for it
/// and checks them after.
pub const FK_OFF: &str = "-- rolekit:fk-off";

/// Runs one batch. With `fk_off`, foreign keys are off for the batch and checked after it.
pub fn run_fragment(conn: &Connection, fk_off: bool, batch: &str) -> Res<()> {
    if !fk_off {
        return conn.execute_batch(batch).map_err(db_fail);
    }
    conn.pragma_update(None, "foreign_keys", "OFF")
        .map_err(db_fail)?;
    // Triggers of other areas name the rebuilt table: the legacy rename does not re-read them
    // while the old table is gone.
    conn.pragma_update(None, "legacy_alter_table", "ON")
        .map_err(db_fail)?;
    let ran = conn.execute_batch(batch);
    if ran.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    let bad = conn
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut s| Ok(s.query_map([], |_| Ok(()))?.count()))
        .map_err(db_fail);
    conn.pragma_update(None, "legacy_alter_table", "OFF")
        .map_err(db_fail)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(db_fail)?;
    ran.map_err(db_fail)?;
    match bad? {
        0 => Ok(()),
        n => Err(Fail {
            code: ERR,
            msg: format!("store: a table rebuild left {n} broken foreign keys"),
        }),
    }
}

/// The store file is private to the user (mode 0600, DSK-32). SQLite gives `-wal` and `-shm`
/// the mode of the main file.
pub fn private(path: &Path) -> Res<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .or_else(|e| fail(ERR, format!("{}: {e}", path.display())))
}

/// Keeps the `-wal` and `-shm` files after the last close (SQLITE_FCNTL_PERSIST_WAL), so a
/// read-only reader (`sqlite3 -readonly`, an audit) can open the WAL store without write access.
fn persist_wal(conn: &Connection) {
    let mut on: std::os::raw::c_int = 1;
    // SAFETY: the handle is live for the borrow of `conn`; the op reads and writes one c_int.
    unsafe {
        rusqlite::ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            rusqlite::ffi::SQLITE_FCNTL_PERSIST_WAL,
            (&mut on as *mut std::os::raw::c_int).cast(),
        );
    }
}

/// A migrated in-memory store, for tests.
pub fn open_memory() -> Res<Connection> {
    let conn = Connection::open_in_memory().map_err(db_fail)?;
    migrate(&conn)?;
    Ok(conn)
}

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
    private(&home.join(DB_FILE))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(db_fail)?;
    migrate(&conn)?;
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
    persist_wal(&conn);
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(db_fail)?;
    Ok(conn)
}

pub fn is_sandbox(home: &Path) -> bool {
    home.join(SANDBOX_MARK).is_file()
}

//! Phase 2 ledger: leases, messages, the session verbs, delivery, alarms and status.
//! Interfaces that other lanes own (roster, door classifier, spawn admission, events) are traits
//! in `traits`, each with an in-memory fake. Code never reads payload text (GEN-7).
pub mod addr;
pub mod caller;
pub mod cli;
pub mod deliver;
pub mod drill;
pub mod status;
pub mod tick;
pub mod traits;
pub mod verbs;

#[cfg(test)]
mod spec;

use crate::clock;
use crate::error::{ERR, Fail, NONE, Res};
use crate::runner::Runner;
use rusqlite::Connection;
use std::path::Path;
use traits::{Admission, DoorCheck, EventSink, RosterView};

/// The migration fragment for this area.
pub const MIGRATION: &str = include_str!("ledger.sql");
/// File name of the store under `ROLEKIT_HOME` until `db.rs` of Phase 1 lands.
pub const DB_FILE: &str = "rolekit.db";

/// A refusal by a requirement: exit `2`, the message names the requirement ID.
pub fn refuse(id: &str, msg: impl AsRef<str>) -> Fail {
    Fail {
        code: NONE,
        msg: format!("{id}: {}", msg.as_ref()),
    }
}

pub fn db(e: rusqlite::Error) -> Fail {
    Fail {
        code: ERR,
        msg: format!("store: {e}"),
    }
}

pub fn apply_migration(conn: &Connection) -> Res<()> {
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(db)?;
    conn.pragma_update(None, "foreign_keys", "ON").map_err(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))
        .map_err(db)?;
    crate::db::migrate(conn)
}

/// Opens the store file under `home` and applies the fragment.
pub fn open(home: &Path) -> Res<Connection> {
    std::fs::create_dir_all(home).map_err(|e| Fail {
        code: ERR,
        msg: format!("{}: {e}", home.display()),
    })?;
    let conn = Connection::open(home.join(DB_FILE)).map_err(db)?;
    crate::db::private(&home.join(DB_FILE))?;
    apply_migration(&conn)?;
    Ok(conn)
}

/// In-memory store for tests.
pub fn open_test_db() -> Connection {
    let conn = Connection::open_in_memory().expect("memory db");
    apply_migration(&conn).expect("migration");
    conn
}

/// Everything a verb needs. `now` is the injected clock in seconds.
pub struct Ledger<'a> {
    pub conn: &'a Connection,
    pub now: i64,
    pub roster: &'a dyn RosterView,
    pub door: &'a dyn DoorCheck,
    pub admission: &'a dyn Admission,
    pub events: &'a dyn EventSink,
    pub runner: &'a dyn Runner,
}

impl Ledger<'_> {
    pub fn now_text(&self) -> String {
        clock::rfc3339(self.now)
    }
}

/// `10m`, `2h`, `30s`, `1d` to seconds.
pub fn parse_duration(s: &str) -> Res<i64> {
    let bad = || Fail {
        code: crate::error::USAGE,
        msg: format!("bad duration {s:?} (use 30s, 10m, 2h, 1d)"),
    };
    let (n, unit) = s.split_at(s.len().saturating_sub(1));
    let n: i64 = n.parse().map_err(|_| bad())?;
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(bad()),
    };
    n.checked_mul(mult).filter(|v| *v > 0).ok_or_else(bad)
}

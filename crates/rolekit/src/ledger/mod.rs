//! Phase 2 ledger: leases, messages, the session verbs, delivery, alarms and status.
//! Interfaces that other lanes own (roster, door classifier, spawn admission, events) are traits
//! in `traits`, each with an in-memory fake. Code never reads payload text (GEN-7).
pub mod addr;
pub mod caller;
pub(crate) mod claim;
pub mod cli;
pub mod deliver;
pub mod drill;
pub mod ingest;
pub(crate) mod stall;
pub mod status;
pub mod tick;
pub mod traits;
pub mod verbs;
pub mod wake;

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
/// The envelope fragment: `task`, `verdict` and the kinds of the wake rules. Runs after `MIGRATION`.
pub const ENVELOPE_MIGRATION: &str = include_str!("envelope.sql");

/// Applies the envelope fragment to a store that has the v0.1 `messages` table (tests, drills).
/// `db::migrate` runs the same text once for each store.
pub fn widen_envelope(conn: &Connection) -> Res<()> {
    crate::db::run_fragment(
        conn,
        true,
        &format!("BEGIN IMMEDIATE;\n{ENVELOPE_MIGRATION}\nCOMMIT;"),
    )
}
/// File name of the store under `ROLEKIT_HOME` until `db.rs` of Phase 1 lands.
pub const DB_FILE: &str = "rolekit.db";

/// GEN-3: the valid command for a requirement ID. A refusal names one.
fn valid_for(id: &str) -> &'static str {
    match id.split('-').next().unwrap_or("") {
        "VRB" if id == "VRB-3" => "rolekit send --to-role <ROLE_KEY> --payload <PATH>",
        "VRB" if id == "VRB-4" => "rolekit report --status DONE --payload <PATH>",
        "VRB" => "rolekit status",
        "KEY" => "rolekit status",
        "LSE" => "rolekit retire <ROLE_KEY>",
        "MSG" => "rolekit deliver",
        "SPN" => "rolekit escalate --payload <PATH>",
        "DOOR" | "ORG" => "rolekit ask --options <JSON_PATH>",
        "GEN" => "rolekit set <ROLE_KEY> <SESSION_ID> --name <N> --desc <D>",
        _ => "rolekit status",
    }
}

/// A refusal by a requirement: exit `2`, the message names the requirement ID and one valid
/// command (GEN-3). A message that already names a command keeps it.
pub fn refuse(id: &str, msg: impl AsRef<str>) -> Fail {
    let msg = msg.as_ref();
    let tail = if msg.contains("valid:") || msg.contains("Valid:") {
        String::new()
    } else {
        format!(". Valid: {}", valid_for(id))
    };
    Fail {
        code: NONE,
        msg: format!("{id}: {msg}{tail}"),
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

/// Opens the store file under `home` and applies the fragment. The store is made when it is
/// missing: a verb of a session or the operator `send` start a store on a home that has none.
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

/// `open` for a read command (`list`, `resolve`, `whoami`): `rolekit init` makes the store, a read
/// never makes one (same refusal as `db::open`, exit 1; N-03).
pub fn open_existing(home: &Path) -> Res<Connection> {
    if !home.join(DB_FILE).exists() {
        return Err(Fail {
            code: ERR,
            msg: format!(
                "no store at {}: run rolekit init",
                home.join(DB_FILE).display()
            ),
        });
    }
    open(home)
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

/// R8: the one parent rule. The parent of a role key is the `reply_to_role` of its active lease;
/// with no lease, the roster parent (parent type + the key's own suffix). `None` at the top.
pub fn parent_of(l: &Ledger, key: &str) -> Res<Option<String>> {
    if let Some(r) = crate::leases::active(l.conn, key)?.and_then(|x| x.reply_to_role) {
        return Ok(Some(r));
    }
    Ok(l.roster.parent(key))
}

/// F-22: a key that a session supplies lives in its own namespace, never beside the keys that code
/// computes (`route:ASK-7`, `stopped-no-report:...`), and never across roles.
pub fn session_key(role: &str, key: Option<&str>) -> Option<String> {
    key.map(|k| format!("session:{role}:{k}"))
}

/// `10m`, `2h`, `30s`, `1d` to seconds.
pub fn parse_duration(s: &str) -> Res<i64> {
    let bad = || Fail {
        code: crate::error::USAGE,
        msg: format!("bad duration {s:?} (use 30s, 10m, 2h, 1d)"),
    };
    // The unit is the last character, not the last byte: `10é` is a refusal, not a panic.
    let Some(last) = s.chars().last() else {
        return Err(bad());
    };
    let (n, unit) = s.split_at(s.len() - last.len_utf8());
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

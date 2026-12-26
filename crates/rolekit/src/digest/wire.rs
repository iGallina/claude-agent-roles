//! Where the digest meets the ledger. A home `digest.json` names one role: `deliver` leaves that
//! role's rows to the digest job, and the digest commit writes their delivery records. With no
//! file, nothing here changes anything.
use super::item::Meta;
use super::{ASKS, Config};
use crate::error::{ERR, Fail, Res};
use crate::ledger::verbs::{MSG_COLS, Msg, msg_row};
use crate::ledger::{addr, db, wake};
use crate::{clock, leases};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeSet;
use std::path::Path;

/// The home file that turns the digest on: the digest [`Config`] with its `role`.
pub const CONFIG_FILE: &str = "digest.json";

fn bad(msg: String) -> Fail {
    Fail { code: ERR, msg }
}

/// `None`: the home has no file, so the digest is off.
pub fn load(home: &Path) -> Res<Option<Config>> {
    let at = home.join(CONFIG_FILE);
    let text = match std::fs::read_to_string(&at) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(format!("{}: {e}", at.display()))),
    };
    let config: Config =
        serde_json::from_str(&text).map_err(|e| bad(format!("{CONFIG_FILE}: {e}")))?;
    let Some(role) = &config.role else {
        return Err(bad(format!("{CONFIG_FILE}: no \"role\"")));
    };
    addr::parse(role)?;
    config
        .ceiling()
        .map_err(|e| bad(format!("{CONFIG_FILE}: hold_max: {}", e.msg)))?;
    Ok(Some(config))
}

/// The digest role of the store at `conn`, and the alarm of a config that does not load.
pub(crate) fn role_or_alarm(conn: &Connection) -> (Option<String>, Option<String>) {
    let home = conn
        .path()
        .filter(|p| !p.is_empty())
        .and_then(|p| Path::new(p).parent());
    match home.map(load) {
        None | Some(Ok(None)) => (None, None),
        Some(Ok(Some(config))) => (config.role, None),
        Some(Err(e)) => (None, Some(format!("ALARM digest-config {}", e.msg))),
    }
}

/// Whether the row is the digest's to send. Two kinds stay with `deliver`: a reply its target
/// awaits (it passes a busy turn), and an ask that a holder already got and whose item is still
/// open, so that a new holder gets it once.
pub(crate) fn takes(conn: &Connection, role: Option<&str>, m: &Msg) -> Res<bool> {
    if role.is_none() || role != m.to_role.as_deref() {
        return Ok(false);
    }
    if m.status == "delivered" && ASKS.contains(&m.kind.as_str()) {
        return super::store::closed_row(conn, m.id);
    }
    Ok(!wake::awaited_in(conn, m)?)
}

pub(crate) fn row(conn: &Connection, id: i64) -> Res<Option<Msg>> {
    conn.query_row(
        &format!("SELECT {MSG_COLS} FROM messages WHERE id = ?1"),
        [id],
        msg_row,
    )
    .optional()
    .map_err(db)
}

/// The queued rows of `role` that the digest takes; with a `scope`, those of that scope only, so a
/// row of another scope stays for `deliver` to refuse (MSG-6).
pub(crate) fn queued(conn: &Connection, role: &str, scope: Option<&str>) -> Res<Vec<Msg>> {
    let mut st = conn
        .prepare(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE to_role = ?1 AND status = 'queued' ORDER BY id"
        ))
        .map_err(db)?;
    let rows: Vec<Msg> = st
        .query_map([role], msg_row)
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let mut out = Vec::new();
    for m in rows {
        if scope.is_none_or(|s| s == m.scope) && takes(conn, Some(role), &m)? {
            out.push(m);
        }
    }
    Ok(out)
}

/// The generation of the holder of the digest role; 0 with no role or no holder.
pub(crate) fn generation(conn: &Connection, config: &Config) -> Res<i64> {
    let Some(role) = &config.role else {
        return Ok(0);
    };
    Ok(leases::active(conn, role)?.map_or(0, |l| l.generation))
}

/// Brings the ledger up to what the digest did, in the caller's transaction: a printed row is
/// `delivered` with its record, a row closed before its send is `closed`.
pub(crate) fn settle(conn: &Connection, config: &Config, rows: &[Meta]) -> Res<()> {
    let Some(role) = &config.role else {
        return Ok(());
    };
    let mut st = conn
        .prepare("SELECT id FROM messages WHERE to_role = ?1 AND status = 'queued'")
        .map_err(db)?;
    let waiting: BTreeSet<i64> = st
        .query_map([role], |r| r.get(0))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for r in rows.iter().filter(|r| r.delivered) {
        let Some(id) = r.id.parse().ok().filter(|id| waiting.contains(id)) else {
            continue;
        };
        match r.printed {
            Some(generation) => record(conn, role, id, generation)?,
            None => {
                conn.execute(
                    "UPDATE messages SET status = 'closed' WHERE id = ?1 AND status = 'queued'",
                    [id],
                )
                .map_err(db)?;
                event(
                    conn,
                    "closed",
                    &r.scope,
                    &format!("row {id} before its send"),
                )?;
            }
        }
    }
    Ok(())
}

/// The delivery record of a row that reached the holder of `generation`, and `delivered`.
pub(crate) fn record(conn: &Connection, role: &str, id: i64, generation: i64) -> Res<()> {
    let Some(lease) = leases::at(conn, role, generation)? else {
        return Ok(());
    };
    let changed = conn
        .execute(
            "UPDATE messages SET status = 'delivered' WHERE id = ?1 AND status = 'queued'",
            [id],
        )
        .map_err(db)?;
    if changed == 0 {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'delivery',?2,?3,?4,?5)
         ON CONFLICT(message_id, record) DO UPDATE SET role_key = excluded.role_key, generation = excluded.generation, at = excluded.at,
           first_at = COALESCE(message_records.first_at, message_records.at)",
        params![id, role, lease.generation, lease.scope, clock::now()?],
    )
    .map_err(db)?;
    event(
        conn,
        "delivered",
        &lease.scope,
        &format!("row {id} to {role}"),
    )
}

fn event(conn: &Connection, kind: &str, scope: &str, detail: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, ?2, 'ledger', ?3, ?4)",
        params![scope, kind, serde_json::json!({ "detail": detail }).to_string(), clock::now()?],
    )
    .map_err(db)?;
    Ok(())
}

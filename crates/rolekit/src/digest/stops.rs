//! The `[watch]` door: the plain stop of a coordinator under the digest role is one `report` row
//! to that role, so it rides in the digest. The row is the notice: it is told when it is queued,
//! and it is queued once for a turn. A stop with background work waits for the end of that work.
use super::watch::Turn;
use crate::error::{ERR, Fail, Res};
use crate::leases;
use crate::ledger::{db, stall};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

/// A held stop goes out this long after its background work ended.
const HELD_IDLE: f64 = 300.0;
/// The most of what the coordinator said that the line carries.
const SAID: usize = 160;

#[derive(Debug, Serialize, Deserialize)]
struct Held {
    turn: String,
    started: f64,
    line: String,
    /// When the background work was first seen gone.
    gone_since: Option<f64>,
}

/// What the door remembers of one coordinator role.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stops {
    /// The newest turn that was looked at.
    turn: String,
    held: Option<Held>,
}

/// A coordinator that reports to the digest role, as the job sees it.
pub struct Under {
    pub role: String,
    pub title: String,
    pub running: bool,
    pub turn: Turn,
    pub background: u64,
}

/// One look. `first`: no watch state can be read, so each turn is only recorded. A role that
/// appears later is told of a turn that started after its lease was bound. `desk` is the digest
/// role.
pub(super) fn look(
    conn: &Connection,
    home: &Path,
    desk: &str,
    stops: &mut std::collections::BTreeMap<String, Stops>,
    under: &[Under],
    first: bool,
    now: f64,
) -> Res<()> {
    for c in under {
        let known = stops.contains_key(&c.role);
        let seen = stops.entry(c.role.clone()).or_default();
        if c.running {
            if let Some(held) = &mut seen.held {
                held.gone_since = None;
            }
            continue;
        }
        if seen.turn != c.turn.id {
            seen.turn = c.turn.id.clone();
            if !known && (first || !after_lease(conn, &c.role, c.turn.started)?) {
                continue;
            }
            let said: String = super::text::flat(&c.turn.said).chars().take(SAID).collect();
            seen.held = Some(Held {
                turn: c.turn.id.clone(),
                started: c.turn.started,
                line: format!("{} stopped: {said}", c.title),
                gone_since: None,
            });
            if c.background == 0 {
                say(conn, home, desk, &c.role, seen, now)?;
            }
            continue;
        }
        let Some(held) = &mut seen.held else {
            continue;
        };
        if c.background > 0 {
            held.gone_since = None;
        } else if now - *held.gone_since.get_or_insert(now) >= HELD_IDLE {
            say(conn, home, desk, &c.role, seen, now)?;
        }
    }
    Ok(())
}

/// Whether a turn that started at `started` began after the active lease of `role` was bound.
fn after_lease(conn: &Connection, role: &str, started: f64) -> Res<bool> {
    let bound: Option<String> = conn
        .query_row(
            "SELECT updated_at FROM leases WHERE role_key = ?1 AND state = 'active'",
            [role],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    Ok(bound
        .and_then(|b| crate::clock::parse_rfc3339(&b))
        .is_some_and(|b| started >= b as f64))
}

/// Queues the held line, unless the desk already heard from the role since the turn began. The line
/// is let go only after that: a failure keeps it for the next look.
fn say(
    conn: &Connection,
    home: &Path,
    desk: &str,
    role: &str,
    seen: &mut Stops,
    now: f64,
) -> Res<()> {
    let Some(held) = &seen.held else {
        return Ok(());
    };
    // A vacant desk, or another scope (MSG-6): the line stays held.
    let (Some(to), Some(from)) = (leases::active(conn, desk)?, leases::active(conn, role)?) else {
        return Ok(());
    };
    if to.scope != from.scope {
        return Ok(());
    }
    // A delegated role with an order that nothing covers: the stall rule tells it.
    if from.reply_to_role.is_some() {
        let first = stall::tenure(conn, role, from.generation)?;
        let order = stall::newest_order(conn, role, &from.scope, first)?;
        if order.is_some() && !stall::covered(conn, role, first, order.as_ref(), true)? {
            seen.held = None;
            return Ok(());
        }
    }
    let since = crate::clock::rfc3339(held.started as i64);
    let told: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE from_role = ?1 AND to_role = ?2 AND created_at >= ?3)",
            params![role, desk, since],
            |r| r.get(0),
        )
        .map_err(db)?;
    if !told {
        let key = format!("watch:{role}:{}", held.turn);
        let name: String = Sha256::digest(key.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = home.join("payloads");
        let path = dir.join(format!("watch-{name}.md"));
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, format!("{}\n", held.line)))
            .map_err(|e| Fail {
                code: ERR,
                msg: format!("{}: {e}", path.display()),
            })?;
        conn.execute(
            "INSERT OR IGNORE INTO messages (idempotency_key, kind, from_role, to_role, scope, generation, status, payload_path, created_at)
             VALUES (?1, 'report', ?2, ?3, ?4, ?5, 'queued', ?6, ?7)",
            params![
                key,
                role,
                desk,
                from.scope,
                from.generation,
                path.to_string_lossy(),
                crate::clock::rfc3339(now as i64)
            ],
        )
        .map_err(db)?;
    }
    seen.held = None;
    Ok(())
}

//! The timing table and the no-interrupt rules of delivery (R1 steps 2 and 3).
//!
//! The table is data: `kind -> now | ride | max wait`. `now` wakes the holder at once when its turn
//! is not running; `ride` never wakes, it goes out with a row that does; `max_wait` rides, with a
//! ceiling. Rolekit ships neutral defaults (every kind `now`); a home file `wake-table.json`
//! replaces them. Code reads kinds and ledger links, never payload text (GEN-7).
use super::verbs::Msg;
use super::{Ledger, db, parse_duration, refuse};
use crate::clock;
use crate::error::Res;
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};

/// The neutral defaults that ship with rolekit.
pub const NEUTRAL: &str = include_str!("wake-table.json");
/// File name of a home table.
pub const TABLE_FILE: &str = "wake-table.json";
/// Migration fragment of `agent_state`.
pub const MIGRATION: &str = include_str!("wake.sql");

pub const KINDS: [&str; 12] = [
    "report",
    "ask",
    "answer",
    "escalate",
    "delegate",
    "stopped-no-report",
    "alarm",
    "blocked",
    "decision",
    "error",
    "urgent",
    "notification",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    Now,
    Ride,
    /// Rides, but goes out alone once the row is this many seconds old.
    MaxWait(i64),
}

#[derive(Debug, Clone)]
pub struct TimingTable {
    rows: BTreeMap<String, Timing>,
    /// W3: more new stopped-no-report rows than this for one owner in one tick fold into one alarm.
    pub burst_max: usize,
}

impl TimingTable {
    pub fn neutral() -> TimingTable {
        TimingTable::parse(NEUTRAL).expect("the shipped table parses")
    }

    /// The table of `home`, or the neutral defaults when the home has none.
    pub fn load(home: &std::path::Path) -> Res<TimingTable> {
        match std::fs::read_to_string(home.join(TABLE_FILE)) {
            Ok(t) => TimingTable::parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TimingTable::neutral()),
            Err(e) => Err(refuse("GEN-3", format!("{TABLE_FILE}: {e}"))),
        }
    }

    pub fn parse(text: &str) -> Res<TimingTable> {
        let bad = |m: String| refuse("GEN-3", format!("{TABLE_FILE}: {m}"));
        let v: serde_json::Value =
            serde_json::from_str(text).map_err(|e| bad(format!("not JSON: {e}")))?;
        let mut rows: BTreeMap<String, Timing> =
            KINDS.iter().map(|k| (k.to_string(), Timing::Now)).collect();
        if let Some(t) = v.get("timing") {
            let obj = t
                .as_object()
                .ok_or_else(|| bad("timing is not an object".into()))?;
            for (k, val) in obj {
                if !KINDS.contains(&k.as_str()) {
                    return Err(bad(format!("unknown kind {k:?}")));
                }
                let timing = match val {
                    serde_json::Value::String(s) if s == "now" => Timing::Now,
                    serde_json::Value::String(s) if s == "ride" => Timing::Ride,
                    serde_json::Value::Object(o) => {
                        let w = o
                            .get("max_wait")
                            .and_then(|x| x.as_str())
                            .ok_or_else(|| bad(format!("{k}: expected max_wait")))?;
                        Timing::MaxWait(parse_duration(w)?)
                    }
                    _ => {
                        return Err(bad(format!(
                            "{k}: use \"now\", \"ride\" or {{\"max_wait\":..}}"
                        )));
                    }
                };
                rows.insert(k.clone(), timing);
            }
        }
        let burst_max = v.get("burst_max").and_then(|x| x.as_u64()).unwrap_or(3) as usize;
        Ok(TimingTable { rows, burst_max })
    }

    pub fn timing(&self, kind: &str) -> Timing {
        self.rows.get(kind).copied().unwrap_or(Timing::Now)
    }
}

/// What the ledger knows of a holder's turn (A4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    Running,
    /// Waiting on a tool call: the turn is open.
    Tool,
    Idle,
    Closed,
}

impl Busy {
    fn name(self) -> &'static str {
        match self {
            Busy::Running => "running",
            Busy::Tool => "tool",
            Busy::Idle => "idle",
            Busy::Closed => "closed",
        }
    }
    pub fn parse(s: &str) -> Option<Busy> {
        Some(match s {
            "running" => Busy::Running,
            "tool" => Busy::Tool,
            "idle" => Busy::Idle,
            "closed" => Busy::Closed,
            _ => return None,
        })
    }
    pub fn is_busy(self) -> bool {
        matches!(self, Busy::Running | Busy::Tool)
    }
}

/// Records the state of a holder's turn: the operator verb `state`, and `feed_states`.
pub fn set_state(l: &Ledger, role: &str, state: Busy) -> Res<()> {
    l.conn
        .execute(
            "INSERT INTO agent_state (role_key, state, since) VALUES (?1,?2,?3)
             ON CONFLICT(role_key) DO UPDATE SET state = excluded.state,
               since = CASE WHEN state = excluded.state THEN since ELSE excluded.since END",
            params![role, state.name(), l.now_text()],
        )
        .map_err(db)?;
    Ok(())
}

/// Records what the runner sees of each lease holder's turn, so the busy hold and W3 read the
/// present. A runner that cannot be read leaves the recorded states: it must not stop delivery.
pub fn feed_states(l: &Ledger) -> Res<()> {
    let Ok(seen) = l.runner.turn_states() else {
        return Ok(());
    };
    let mut st = l
        .conn
        .prepare("SELECT role_key, holder_session_id FROM leases WHERE state = 'active' AND holder_session_id IS NOT NULL")
        .map_err(db)?;
    let holders: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for (role, session) in holders {
        if let Some((_, state)) = seen.iter().find(|(s, _)| *s == session) {
            set_state(l, &role, *state)?;
        }
    }
    Ok(())
}

/// The recorded state of a role; a role never seen reads `Idle`.
pub fn state(l: &Ledger, role: &str) -> Res<Busy> {
    Ok(recorded(l, role)?.unwrap_or(Busy::Idle))
}

/// The recorded state of a role, or `None` for a role the ledger never heard of.
pub fn recorded(l: &Ledger, role: &str) -> Res<Option<Busy>> {
    Ok(l.conn
        .query_row(
            "SELECT state FROM agent_state WHERE role_key = ?1",
            [role],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(db)?
        .and_then(|s| Busy::parse(&s)))
}

/// A1: the row answers an ask (or a blocked) that its target sent: the target awaits it. The link
/// is `parent_id`, set by code; the sender's word does not count.
pub fn awaited(l: &Ledger, m: &Msg) -> Res<bool> {
    let (Some(pid), Some(to)) = (m.parent_id, m.to_role.as_deref()) else {
        return Ok(false);
    };
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND from_role = ?2 AND kind IN ('ask','blocked'))",
            params![pid, to],
            |r| r.get(0),
        )
        .map_err(db)
}

/// The ids of `rows` (queued or re-delivery candidates) that may go out now. `rows` are in id order.
pub fn allowed(l: &Ledger, table: &TimingTable, rows: &[Msg]) -> Res<BTreeSet<i64>> {
    let mut by_role: BTreeMap<&str, Vec<&Msg>> = BTreeMap::new();
    for m in rows {
        if let Some(to) = m.to_role.as_deref() {
            by_role.entry(to).or_default().push(m);
        }
    }
    let mut out = BTreeSet::new();
    for (role, rs) in by_role {
        let busy = state(l, role)?.is_busy();
        let mut passes = Vec::new();
        let mut wakes = false;
        for m in &rs {
            if awaited(l, m)? {
                passes.push(m.id);
                continue;
            }
            match table.timing(&m.kind) {
                Timing::Now => wakes |= !busy,
                Timing::Ride => {}
                Timing::MaxWait(w) => {
                    let age = clock::parse_rfc3339(&m.created_at).map_or(0, |c| l.now - c);
                    wakes |= !busy && age >= w;
                }
            }
        }
        out.extend(passes);
        if wakes {
            out.extend(rs.iter().map(|m| m.id));
        }
    }
    Ok(out)
}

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
    /// A4: a turn that is busy for this many seconds holds no row any more.
    pub hold_max: i64,
    /// W3: an idle holder that waits on something it started is excused for this many seconds.
    pub wait_excuse: i64,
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

    /// `load`, where a home file that does not load costs one alarm line and not the run: the
    /// neutral table holds until the file is right.
    pub fn load_or_neutral(home: &std::path::Path) -> (TimingTable, Option<String>) {
        match TimingTable::load(home) {
            Ok(t) => (t, None),
            Err(e) => (
                TimingTable::neutral(),
                Some(format!("ALARM wake-table {}", e.msg)),
            ),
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
        let burst_max = match v.get("burst_max") {
            None => 3,
            Some(x) => x
                .as_u64()
                .ok_or_else(|| bad("burst_max is not a number".into()))?
                as usize,
        };
        let hold_max = match v.get("hold_max") {
            None => 2 * 3600,
            Some(x) => parse_duration(
                x.as_str()
                    .ok_or_else(|| bad("hold_max is not a duration".into()))?,
            )
            .map_err(|e| bad(format!("hold_max: {}", e.msg)))?,
        };
        let wait_excuse = match v.get("wait_excuse") {
            None => 30 * 60,
            Some(x) => parse_duration(
                x.as_str()
                    .ok_or_else(|| bad("wait_excuse is not a duration".into()))?,
            )
            .map_err(|e| bad(format!("wait_excuse: {}", e.msg)))?,
        };
        Ok(TimingTable {
            rows,
            burst_max,
            hold_max,
            wait_excuse,
        })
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
    /// Idle, with something it started still running (background work, an awaited agent). It is
    /// recorded as `idle` plus a mark: it holds no row, and W3 excuses it for a limited time.
    Waiting,
    /// The turn ended in an error (a usage limit is one). It is recorded as `idle` plus a mark: the
    /// holder is not running, and no row goes to it until it takes a turn again.
    Errored,
    Closed,
}

impl Busy {
    fn name(self) -> &'static str {
        match self {
            Busy::Running => "running",
            Busy::Tool => "tool",
            Busy::Idle | Busy::Waiting | Busy::Errored => "idle",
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

/// The generation a state belongs to: that of the active lease, 0 with none.
const HOLDER: &str =
    "COALESCE((SELECT generation FROM leases WHERE role_key = ?1 AND state = 'active'), 0)";

/// Records the state of the turn of the holder that is active now (tests and drills).
pub fn set_state(l: &Ledger, role: &str, state: Busy) -> Res<()> {
    let holder: i64 = l
        .conn
        .query_row(&format!("SELECT {HOLDER}"), [role], |r| r.get(0))
        .map_err(db)?;
    set_state_of(l, role, state, holder)?;
    Ok(())
}

/// Records the state of the turn of the holder of `generation`, and drops the word of a generation
/// that is not active: the next holder of the role does not inherit it. `false` when dropped. The
/// operator verb `state` and `feed_states` call it.
pub fn set_state_of(l: &Ledger, role: &str, state: Busy, generation: i64) -> Res<bool> {
    write_state(l.conn, l.now, role, state, generation)
}

fn write_state(
    conn: &rusqlite::Connection,
    now: i64,
    role: &str,
    state: Busy,
    generation: i64,
) -> Res<bool> {
    // `since` and the ceiling alarm live as long as the holder stays busy, or stays not busy.
    let same = "agent_state.generation = excluded.generation
                AND (agent_state.state IN ('running','tool')) = (excluded.state IN ('running','tool'))
                AND (agent_state.state = excluded.state OR excluded.state IN ('running','tool'))
                AND agent_state.errored = excluded.errored";
    let written = conn
        .execute(
            &format!(
                "INSERT INTO agent_state (role_key, state, since, generation, waiting, errored)
                 SELECT ?1,?2,?3,?4,?5,?6 WHERE ?4 = {HOLDER}
                 ON CONFLICT(role_key) DO UPDATE SET state = excluded.state, generation = excluded.generation,
                   waiting = excluded.waiting, errored = excluded.errored,
                   since = CASE WHEN {same} THEN since ELSE excluded.since END,
                   hold_alarm_at = CASE WHEN {same} THEN hold_alarm_at END"
            ),
            params![
                role,
                state.name(),
                clock::rfc3339(now),
                generation,
                state == Busy::Waiting,
                state == Busy::Errored
            ],
        )
        .map_err(db)?;
    Ok(written > 0)
}

/// Records what the runner sees of each lease holder's turn, so the busy hold and W3 read the
/// present. A runner that cannot be read leaves the recorded states: it must not stop delivery.
pub fn feed_states(l: &Ledger) -> Res<()> {
    feed_states_at(l.conn, l.runner, l.now)
}

/// `feed_states` for a caller that has no [`Ledger`].
pub(crate) fn feed_states_at(
    conn: &rusqlite::Connection,
    runner: &dyn crate::runner::Runner,
    now: i64,
) -> Res<()> {
    let Ok(seen) = runner.turn_states() else {
        return Ok(());
    };
    let mut st = conn
        .prepare("SELECT role_key, holder_session_id, generation FROM leases WHERE state = 'active' AND holder_session_id IS NOT NULL")
        .map_err(db)?;
    let holders: Vec<(String, String, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for (role, session, generation) in holders {
        if let Some((_, state)) = seen.iter().find(|(s, _)| *s == session) {
            // The generation of the session that was seen: a rotation since then drops the word.
            write_state(conn, now, &role, *state, generation)?;
        }
    }
    Ok(())
}

/// The recorded state of a role; a role never seen reads `Idle`.
pub fn state(l: &Ledger, role: &str) -> Res<Busy> {
    Ok(recorded(l, role)?.unwrap_or(Busy::Idle))
}

/// The recorded state of the role's holder, or `None` when the ledger never heard of its turn.
pub fn recorded(l: &Ledger, role: &str) -> Res<Option<Busy>> {
    Ok(current_turn(l.conn, role)?.map(|turn| turn.state))
}

/// Whether the role's holder is idle and waits on something it started, for less than
/// `wait_excuse` since it went idle.
pub(crate) fn waits_on_its_own(l: &Ledger, table: &TimingTable, role: &str) -> Res<bool> {
    let since: Option<String> = l
        .conn
        .query_row(
            &format!(
                "SELECT since FROM agent_state
                 WHERE role_key = ?1 AND waiting = 1 AND generation = {HOLDER}"
            ),
            [role],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    Ok(since
        .and_then(|s| clock::parse_rfc3339(&s))
        .is_some_and(|s| l.now - s < table.wait_excuse))
}

/// An `error` holder gets its alarm after this long.
const ERROR_ALARM_SECS: i64 = 60 * 60;

/// Whether the holder's last turn ended in an error: nothing goes to it, however long it lasts.
pub(crate) fn errored(conn: &rusqlite::Connection, role: &str) -> Res<bool> {
    Ok(current_turn(conn, role)?.is_some_and(|turn| turn.errored))
}

struct TurnState {
    state: Busy,
    since: String,
    generation: i64,
    errored: bool,
    alarmed: bool,
}

fn current_turn(conn: &rusqlite::Connection, role: &str) -> Res<Option<TurnState>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT state, since, generation, errored, hold_alarm_at IS NOT NULL FROM agent_state
                 WHERE role_key = ?1 AND generation = {HOLDER}"
            ),
            [role],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            },
        )
        .optional()
        .map_err(db)?
        .and_then(|(state, since, generation, errored, alarmed)| {
            Busy::parse(&state).map(|state| TurnState {
                state,
                since,
                generation,
                errored,
                alarmed,
            })
        }))
}

impl TurnState {
    fn holds(&self, now: i64, table: &TimingTable) -> bool {
        self.errored
            || (self.state.is_busy()
                && clock::parse_rfc3339(&self.since).is_some_and(|s| now - s < table.hold_max))
    }

    fn claim_alarm(&self, conn: &rusqlite::Connection, role: &str, now: &str) -> Res<bool> {
        if self.alarmed {
            return Ok(false);
        }
        let changed = conn
            .execute(
                &format!(
                    "UPDATE agent_state SET hold_alarm_at = ?2
                     WHERE role_key = ?1 AND generation = ?3 AND generation = {HOLDER}
                       AND since = ?4 AND errored = ?5 AND hold_alarm_at IS NULL
                       AND (errored = 1 OR state IN ('running','tool'))"
                ),
                params![role, now, self.generation, self.since, self.errored],
            )
            .map_err(db)?;
        Ok(changed == 1)
    }
}

/// Lifecycle and delivery claim the same mark for an error stretch.
pub(crate) fn claim_held_alarm(
    conn: &rusqlite::Connection,
    role: &str,
    generation: i64,
    now: &str,
) -> Res<Option<bool>> {
    let Some(turn) = current_turn(conn, role)?.filter(|turn| turn.errored) else {
        return Ok(None);
    };
    Ok(Some(
        turn.generation == generation && turn.claim_alarm(conn, role, now)?,
    ))
}

/// A4: whether the holder's turn holds rows now. A busy stretch past `hold_max` holds nothing; an
/// error holds with no limit.
pub fn holds(l: &Ledger, table: &TimingTable, role: &str) -> Res<bool> {
    holds_at(l.conn, l.now, table, role)
}

/// `holds` for a caller that has no [`Ledger`]: it only reads.
pub(crate) fn holds_at(
    conn: &rusqlite::Connection,
    now: i64,
    table: &TimingTable,
    role: &str,
) -> Res<bool> {
    Ok(current_turn(conn, role)?.is_some_and(|turn| turn.holds(now, table)))
}

/// The one alarm of a busy or error stretch that reached the ceiling.
pub(crate) fn ceiling_alarm(l: &Ledger, table: &TimingTable, role: &str) -> Res<bool> {
    let Some(turn) = current_turn(l.conn, role)? else {
        return Ok(false);
    };
    let due = if turn.errored {
        clock::parse_rfc3339(&turn.since).is_some_and(|s| l.now - s >= ERROR_ALARM_SECS)
    } else {
        turn.state.is_busy() && !turn.holds(l.now, table)
    };
    Ok(due && turn.claim_alarm(l.conn, role, &l.now_text())?)
}

/// A1: the row answers an ask (or a blocked) that its target sent: the target awaits it. The link
/// is `parent_id`, set by code; the sender's word does not count.
pub fn awaited(l: &Ledger, m: &Msg) -> Res<bool> {
    awaited_in(l.conn, m)
}

pub(crate) fn awaited_in(conn: &rusqlite::Connection, m: &Msg) -> Res<bool> {
    let (Some(pid), Some(to)) = (m.parent_id, m.to_role.as_deref()) else {
        return Ok(false);
    };
    conn.query_row(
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
        let busy = holds(l, table, role)?;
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

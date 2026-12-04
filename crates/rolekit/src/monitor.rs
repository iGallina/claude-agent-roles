//! The monitor (C3, SPEC Section 10). `beat` records a read, `tick` compares each deadline with the
//! clock. One alarm for each episode; later ticks and failed beats only count. No function here
//! takes a runner: a monitor cannot wake a model.
use crate::clock::rfc3339;
use crate::error::{ERR, Fail, Res, fail};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;

/// Exit code of a refusal by a requirement (GEN-3).
pub const REFUSED: i32 = 2;
/// Scope of an event that no monitor owns, such as the refusal of an unknown name.
const UNSCOPED: &str = "unscoped";
const REGISTER_USAGE: &str =
    "rolekit monitor register <name> --scope <scope> --interval <secs> --late-after <n>";

pub enum Beat {
    Ok {
        count: i64,
        proof: String,
        canary: bool,
    },
    Fail {
        reason: String,
    },
    NeedsHands {
        runbook: String,
    },
}

/// Quiet hours of the owner, in UTC whole hours: `start` to `end`, `end` excluded (MON-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quiet {
    pub start: u32,
    pub end: u32,
}

impl Quiet {
    /// `22-07`, `0-8`. Hours 0 to 23. Equal bounds mean no quiet hours.
    pub fn parse(s: &str) -> Res<Quiet> {
        let bad = || {
            fail(
                ERR,
                format!("ROLEKIT_QUIET_HOURS must look like 22-07 (UTC hours), got {s:?}"),
            )
        };
        let Some((a, b)) = s.split_once('-') else {
            return bad();
        };
        match (a.parse::<u32>(), b.parse::<u32>()) {
            (Ok(start), Ok(end)) if start < 24 && end < 24 => Ok(Quiet { start, end }),
            _ => bad(),
        }
    }

    pub fn from_env() -> Res<Option<Quiet>> {
        match std::env::var("ROLEKIT_QUIET_HOURS") {
            Ok(v) if !v.is_empty() => Quiet::parse(&v).map(Some),
            _ => Ok(None),
        }
    }

    pub fn holds(&self, now: i64) -> bool {
        let h = (now.rem_euclid(86_400) / 3600) as u32;
        match self.start.cmp(&self.end) {
            std::cmp::Ordering::Less => (self.start..self.end).contains(&h),
            std::cmp::Ordering::Greater => h >= self.start || h < self.end,
            std::cmp::Ordering::Equal => false,
        }
    }
}

fn held(quiet: Option<Quiet>, now: i64) -> bool {
    quiet.is_some_and(|q| q.holds(now))
}

#[derive(Debug)]
pub struct Mon {
    pub name: String,
    pub scope: String,
    pub interval_secs: i64,
    pub late_after: i64,
    pub state: String,
    pub last_ok_at: Option<String>,
    pub last_beat_kind: Option<String>,
    pub last_count: Option<i64>,
    pub last_proof: Option<String>,
    pub episode_id: Option<i64>,
    pub repeat_count: i64,
    pub runbook_step: Option<String>,
    pub canary_required: bool,
}

const COLS: &str = "name, scope, interval_secs, late_after, state, last_ok_at, last_beat_kind, last_count, last_proof, episode_id, repeat_count, runbook_step, canary_required";

pub fn get(conn: &Connection, name: &str) -> Res<Option<Mon>> {
    conn.query_row(
        &format!("SELECT {COLS} FROM monitors WHERE name = ?1"),
        [name],
        from_row,
    )
    .optional()
    .map_err(sql)
}

fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Mon> {
    Ok(Mon {
        name: r.get(0)?,
        scope: r.get(1)?,
        interval_secs: r.get(2)?,
        late_after: r.get(3)?,
        state: r.get(4)?,
        last_ok_at: r.get(5)?,
        last_beat_kind: r.get(6)?,
        last_count: r.get(7)?,
        last_proof: r.get(8)?,
        episode_id: r.get(9)?,
        repeat_count: r.get(10)?,
        runbook_step: r.get(11)?,
        canary_required: r.get::<_, i64>(12)? == 1,
    })
}

fn sql(e: rusqlite::Error) -> Fail {
    Fail {
        code: ERR,
        msg: format!("store: {e}"),
    }
}

fn immediate(conn: &mut Connection) -> Res<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)
}

/// Appends one event and returns its id. The id is the next integer, so a caller can name an
/// episode by the id of the event that opens it.
fn next_id(tx: &Transaction) -> Res<i64> {
    tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM events", [], |r| {
        r.get(0)
    })
    .map_err(sql)
}

fn event(
    tx: &Transaction,
    scope: &str,
    kind: &str,
    subject: &str,
    detail: serde_json::Value,
    at: i64,
) -> Res<i64> {
    let id = next_id(tx)?;
    tx.execute(
        "INSERT INTO events (id, scope, kind, subject, detail_json, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
        params![id, scope, kind, subject, detail.to_string(), rfc3339(at)],
    )
    .map_err(sql)?;
    Ok(id)
}

/// A refusal is an event and an exit 2 that names the requirement and the valid command (GEN-3, STO-3).
fn refuse<T>(
    conn: &mut Connection,
    scope: &str,
    subject: &str,
    req: &str,
    msg: &str,
    valid: &str,
    at: i64,
) -> Res<T> {
    let tx = immediate(conn)?;
    event(
        &tx,
        scope,
        "refused",
        subject,
        json!({ "requirement": req, "reason": msg }),
        at,
    )?;
    tx.commit().map_err(sql)?;
    fail(REFUSED, format!("refused {req}: {msg}. Valid: {valid}"))
}

pub fn register(
    conn: &mut Connection,
    name: &str,
    scope: &str,
    interval: i64,
    late_after: i64,
    at: i64,
) -> Res<()> {
    if scope.trim().is_empty() {
        return refuse(
            conn,
            UNSCOPED,
            name,
            "STO-2",
            "a monitor needs a non-empty scope",
            REGISTER_USAGE,
            at,
        );
    }
    if interval <= 0 || late_after <= 0 {
        return fail(ERR, "--interval and --late-after must be positive integers");
    }
    let tx = immediate(&mut *conn)?;
    if get(&tx, name)?.is_some() {
        return fail(ERR, format!("monitor {name:?} is already registered"));
    }
    let now = rfc3339(at);
    // `last_ok_at` starts at the registration time: the deadline of a reader that never beats.
    tx.execute(
        "INSERT INTO monitors (name, scope, interval_secs, late_after, state, last_ok_at, repeat_count, canary_required, updated_at)
         VALUES (?1,?2,?3,?4,'ok',?5,0,0,?5)",
        params![name, scope, interval, late_after, now],
    )
    .map_err(sql)?;
    event(
        &tx,
        scope,
        "monitor_registered",
        name,
        json!({ "interval_secs": interval, "late_after": late_after }),
        at,
    )?;
    tx.commit().map_err(sql)
}

pub fn require_canary(conn: &mut Connection, name: &str, at: i64) -> Res<()> {
    let Some(m) = get(conn, name)? else {
        return unknown(conn, name, at);
    };
    let tx = immediate(conn)?;
    tx.execute(
        "UPDATE monitors SET canary_required = 1, updated_at = ?2 WHERE name = ?1",
        params![name, rfc3339(at)],
    )
    .map_err(sql)?;
    event(&tx, &m.scope, "canary_required", name, json!({}), at)?;
    tx.commit().map_err(sql)
}

fn unknown<T>(conn: &mut Connection, name: &str, at: i64) -> Res<T> {
    refuse(
        conn,
        UNSCOPED,
        name,
        "MON-10",
        &format!("monitor {name:?} is not registered"),
        REGISTER_USAGE,
        at,
    )
}

/// Opens an episode. The alarm line prints now, or waits for the end of the quiet hours (MON-9).
fn open_episode(
    tx: &Transaction,
    m: &Mon,
    state: &str,
    at: i64,
    quiet: Option<Quiet>,
    out: &mut Vec<String>,
) -> Res<()> {
    let id = next_id(tx)?;
    let hold = held(quiet, at);
    event(
        tx,
        &m.scope,
        if hold { "alarm_held" } else { "alarm_raised" },
        &m.name,
        json!({ "episode": id, "state": state }),
        at,
    )?;
    tx.execute(
        "UPDATE monitors SET episode_id = ?2, repeat_count = 0 WHERE name = ?1",
        params![m.name, id],
    )
    .map_err(sql)?;
    if !hold {
        out.push(format!("ALARM {} {state}", m.name));
    }
    Ok(())
}

/// Counts a repeat in the open episode: no alarm, no wake.
fn repeat(tx: &Transaction, m: &Mon, at: i64) -> Res<()> {
    let n = m.repeat_count + 1;
    tx.execute(
        "UPDATE monitors SET repeat_count = ?2, updated_at = ?3 WHERE name = ?1",
        params![m.name, n, rfc3339(at)],
    )
    .map_err(sql)?;
    event(
        tx,
        &m.scope,
        "alarm_suppressed",
        &m.name,
        json!({ "episode": m.episode_id, "repeat": n }),
        at,
    )?;
    Ok(())
}

pub fn beat(
    conn: &mut Connection,
    name: &str,
    b: Beat,
    at: i64,
    quiet: Option<Quiet>,
) -> Res<Vec<String>> {
    // MON-5: read the row under the write lock, so two beats at one time see one state.
    let tx = immediate(conn)?;
    let Some(m) = get(&tx, name)? else {
        drop(tx);
        return unknown(conn, name, at);
    };
    let (now, mut out) = (rfc3339(at), Vec::new());
    match b {
        Beat::Ok {
            count,
            proof,
            canary,
        } => {
            event(
                &tx,
                &m.scope,
                "beat_ok",
                name,
                json!({ "count": count, "proof": proof, "canary": canary, "episode": m.episode_id }),
                at,
            )?;
            tx.execute(
                "UPDATE monitors SET last_beat_at = ?2, last_beat_kind = 'ok', last_count = ?3, last_proof = ?4, updated_at = ?2 WHERE name = ?1",
                params![name, now, count, proof],
            )
            .map_err(sql)?;
            // MON-8: while a canary is required, only a canary read counts as proof of health.
            if !m.canary_required || canary {
                tx.execute(
                    "UPDATE monitors SET last_ok_at = ?2, canary_required = 0 WHERE name = ?1",
                    params![name, now],
                )
                .map_err(sql)?;
                if let Some(ep) = m.episode_id {
                    tx.execute(
                        "UPDATE monitors SET state = 'ok', episode_id = NULL, repeat_count = 0, runbook_step = NULL WHERE name = ?1",
                        [name],
                    )
                    .map_err(sql)?;
                    event(
                        &tx,
                        &m.scope,
                        "recovered",
                        name,
                        json!({ "episode": ep, "repeat": m.repeat_count, "proof": proof }),
                        at,
                    )?;
                    out.push(format!("RECOVERED {name} {proof}"));
                }
            }
        }
        Beat::Fail { reason } => {
            event(
                &tx,
                &m.scope,
                "beat_fail",
                name,
                json!({ "reason": reason, "episode": m.episode_id }),
                at,
            )?;
            tx.execute("UPDATE monitors SET last_beat_at = ?2, last_beat_kind = 'fail', updated_at = ?2 WHERE name = ?1", params![name, now])
                .map_err(sql)?;
            match (m.episode_id, m.state.as_str()) {
                (_, "needs-hands") => {} // the owner has the step: no retry, no alarm
                (Some(_), _) => {
                    tx.execute(
                        "UPDATE monitors SET state = 'failing' WHERE name = ?1",
                        [name],
                    )
                    .map_err(sql)?;
                    repeat(&tx, &m, at)?;
                }
                (None, _) => {
                    tx.execute(
                        "UPDATE monitors SET state = 'failing' WHERE name = ?1",
                        [name],
                    )
                    .map_err(sql)?;
                    open_episode(&tx, &m, "failing", at, quiet, &mut out)?;
                }
            }
        }
        Beat::NeedsHands { runbook } => {
            let own = event(
                &tx,
                &m.scope,
                "needs_hands",
                name,
                json!({ "runbook": runbook, "episode": m.episode_id }),
                at,
            )?;
            tx.execute(
                "UPDATE monitors SET last_beat_at = ?2, last_beat_kind = 'needs-hands', state = 'needs-hands', runbook_step = ?3, updated_at = ?2 WHERE name = ?1",
                params![name, now, runbook],
            )
            .map_err(sql)?;
            if m.episode_id.is_none() {
                // The owner already knows: this episode opens with no alarm line. It is named by
                // the id of the event that opened it.
                tx.execute(
                    "UPDATE monitors SET episode_id = ?2, repeat_count = 0 WHERE name = ?1",
                    params![name, own],
                )
                .map_err(sql)?;
            }
        }
    }
    tx.commit().map_err(sql)?;
    Ok(out)
}

/// An episode whose opening alarm is held and not yet raised.
fn pending(tx: &Transaction, m: &Mon) -> Res<bool> {
    let Some(ep) = m.episode_id else {
        return Ok(false);
    };
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM events WHERE id = ?1 AND kind = 'alarm_held')
            AND NOT EXISTS (SELECT 1 FROM events WHERE id > ?1 AND kind = 'alarm_raised' AND subject = ?2)",
        params![ep, m.name],
        |r| r.get(0),
    )
    .map_err(sql)
}

pub fn tick(conn: &mut Connection, at: i64, quiet: Option<Quiet>) -> Res<Vec<String>> {
    let tx = immediate(conn)?;
    let mons: Vec<Mon> = {
        let mut st = tx
            .prepare(&format!("SELECT {COLS} FROM monitors ORDER BY name"))
            .map_err(sql)?;
        st.query_map([], from_row)
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?
    };
    let mut out = Vec::new();
    for m in mons {
        match m.state.as_str() {
            "ok" => {
                let base = crate::clock::parse_rfc3339(m.last_ok_at.as_deref().unwrap_or_default())
                    .unwrap_or(at);
                if at > base.saturating_add(m.interval_secs.saturating_mul(m.late_after)) {
                    tx.execute(
                        "UPDATE monitors SET state = 'late', updated_at = ?2 WHERE name = ?1",
                        params![m.name, rfc3339(at)],
                    )
                    .map_err(sql)?;
                    open_episode(&tx, &m, "late", at, quiet, &mut out)?;
                }
            }
            "late" | "failing" => {
                if pending(&tx, &m)? {
                    if held(quiet, at) {
                        // MON-4: a held alarm still counts each tick as a repeat.
                        repeat(&tx, &m, at)?;
                    } else {
                        event(
                            &tx,
                            &m.scope,
                            "alarm_raised",
                            &m.name,
                            json!({ "episode": m.episode_id, "state": m.state, "released": true }),
                            at,
                        )?;
                        out.push(format!("ALARM {} {}", m.name, m.state));
                    }
                } else {
                    repeat(&tx, &m, at)?;
                }
            }
            _ => {} // needs-hands: no retry, no alarm, no wake
        }
    }
    tx.commit().map_err(sql)?;
    Ok(out)
}

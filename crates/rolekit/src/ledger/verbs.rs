//! The session verbs and the operator `send`. Code computes `to_role` and stamps `id`, `from_role`,
//! `generation`, `scope` and `created_at` (VRB-1, VRB-2). Payload text is never read (STO-4, GEN-7).
use super::caller::Caller;
use super::traits::AskSpec;
use super::{Ledger, addr, db, parent_of, parse_duration, refuse, session_key};
use crate::error::Res;
use crate::leases::{self, Lease};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Msg {
    pub id: i64,
    pub kind: String,
    pub from_role: String,
    pub to_role: Option<String>,
    pub scope: String,
    pub generation: i64,
    pub door: Option<String>,
    pub status: String,
    pub payload_path: Option<String>,
    pub due_at: Option<String>,
    pub parent_id: Option<i64>,
    pub origin: Option<String>,
    pub decided: Option<String>,
    pub report_state: Option<String>,
    pub task: Option<String>,
    pub verdict: Option<String>,
    pub created_at: String,
}

pub const MSG_COLS: &str = "id, kind, from_role, to_role, scope, generation, door, status, payload_path, due_at, parent_id, origin, decided, report_state, task, verdict, created_at";

pub fn msg_row(r: &rusqlite::Row) -> rusqlite::Result<Msg> {
    Ok(Msg {
        id: r.get(0)?,
        kind: r.get(1)?,
        from_role: r.get(2)?,
        to_role: r.get(3)?,
        scope: r.get(4)?,
        generation: r.get(5)?,
        door: r.get(6)?,
        status: r.get(7)?,
        payload_path: r.get(8)?,
        due_at: r.get(9)?,
        parent_id: r.get(10)?,
        origin: r.get(11)?,
        decided: r.get(12)?,
        report_state: r.get(13)?,
        task: r.get(14)?,
        verdict: r.get(15)?,
        created_at: r.get(16)?,
    })
}

pub fn get(l: &Ledger, id: i64) -> Res<Option<Msg>> {
    l.conn
        .query_row(
            &format!("SELECT {MSG_COLS} FROM messages WHERE id = ?1"),
            [id],
            msg_row,
        )
        .optional()
        .map_err(db)
}

/// Input to `enqueue`: the fields code computed, never fields a session supplied.
#[derive(Default)]
pub struct NewMsg<'a> {
    /// A row id reserved by [`reserve_row_id`]; `None` takes the next one.
    pub id: Option<i64>,
    pub kind: &'a str,
    pub from_role: &'a str,
    pub to_role: Option<&'a str>,
    pub reply_to_role: Option<&'a str>,
    pub spawned_by_role: Option<&'a str>,
    pub scope: &'a str,
    pub generation: i64,
    pub door: Option<&'a str>,
    pub decided: Option<String>,
    pub status: &'a str,
    pub payload_path: Option<&'a str>,
    pub due_at: Option<String>,
    pub parent_id: Option<i64>,
    pub origin: Option<String>,
    pub report_state: Option<&'a str>,
    pub task: Option<&'a str>,
    pub verdict: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

/// Takes the next row id of `messages` for a row written later, so that a prompt can name it. The
/// table is `AUTOINCREMENT`: a reserved id that is never written leaves a gap and nothing else.
fn reserve_row_id(l: &Ledger) -> Res<i64> {
    l.conn
        .execute(
            "INSERT INTO sqlite_sequence (name, seq) SELECT 'messages', 0
             WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'messages')",
            [],
        )
        .map_err(db)?;
    l.conn
        .query_row(
            "UPDATE sqlite_sequence SET seq = seq + 1 WHERE name = 'messages' RETURNING seq",
            [],
            |r| r.get(0),
        )
        .map_err(db)
}

/// Looks up an existing message row by its idempotency key (VRB-5).
pub fn find_by_idempotency_key(l: &Ledger, key: &str) -> Res<Option<Msg>> {
    let Some(id) = l
        .conn
        .query_row(
            "SELECT id FROM messages WHERE idempotency_key = ?1",
            [key],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(db)?
    else {
        return Ok(None);
    };
    get(l, id)
}

/// Atomic insert. A second enqueue with the same `idempotency_key` returns the first row (VRB-5).
pub fn enqueue(l: &Ledger, m: NewMsg) -> Res<Msg> {
    Ok(enqueue_with_status(l, m)?.0)
}

/// Atomic insert returning `(row, inserted)`. `inserted == false` when an existing row matched
/// `idempotency_key` (VRB-5).
pub fn enqueue_with_status(l: &Ledger, m: NewMsg) -> Res<(Msg, bool)> {
    if m.scope.is_empty() {
        return Err(refuse("STO-2", "a row needs a non-empty scope"));
    }
    for a in [
        Some(m.from_role),
        m.to_role,
        m.reply_to_role,
        m.spawned_by_role,
    ]
    .into_iter()
    .flatten()
    {
        if !addr::is_role_key(a) {
            return Err(refuse("KEY-5", format!("address {a:?} is not a role key")));
        }
    }
    if let Some(k) = m.idempotency_key
        && let Some(existing) = find_by_idempotency_key(l, k)?
    {
        return Ok((existing, false));
    }
    let inserted = l.conn
        .execute(
            "INSERT INTO messages (idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role, scope, generation,
                                   origin, door, decided, status, payload_path, due_at, created_at, parent_id, report_state, task, verdict, id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
            params![
                m.idempotency_key,
                m.kind,
                m.from_role,
                m.to_role,
                m.reply_to_role,
                m.spawned_by_role,
                m.scope,
                m.generation,
                m.origin,
                m.door,
                m.decided,
                m.status,
                m.payload_path,
                m.due_at,
                l.now_text(),
                m.parent_id,
                m.report_state,
                m.task,
                m.verdict,
                m.id
            ],
        );
    if let Err(e) = inserted {
        // VRB-5: two calls with one key at one time: the loser returns the row of the winner.
        if let Some(k) = m.idempotency_key
            && let Some(existing) = find_by_idempotency_key(l, k)?
        {
            return Ok((existing, false));
        }
        return Err(db(e));
    }
    let row = get(l, l.conn.last_insert_rowid())?.expect("row exists");
    // STO-3: each new row is one transition.
    l.events.record(
        "enqueued",
        &row.scope,
        &format!("{} row {}", row.kind, row.id),
    );
    Ok((row, true))
}

/// The line after `WAIT ASK-<id>` (A2): the caller ends its turn; the reply is delivered at the turn
/// end and wakes it. A wait inside the turn blocks the answerer's way back (a deadlock).
pub fn wait_hint(id: i64) -> String {
    format!(
        "END TURN: end your turn now, do not wait inside it; the reply to ASK-{id} wakes you (resume ASK-{id})"
    )
}

fn payload(path: &str) -> Res<&str> {
    if path.is_empty() || !std::path::Path::new(path).is_file() {
        return Err(crate::error::Fail {
            code: crate::error::ERR,
            msg: format!("payload file {path:?} does not exist"),
        });
    }
    Ok(path)
}

/// The parent of what the caller sends next (ORG-2, G-05). With `re`, the row the caller names
/// (it must be addressed to the caller, in the caller's scope, and open). With none: the newest
/// open row in the caller's scope that carries an origin, else the newest open row in that scope:
/// a newer originless row never drops the origin of an older order, and a rebound role never reads
/// a retired scope's rows.
fn current_parent(
    l: &Ledger,
    lease: &Lease,
    re: Option<i64>,
) -> Res<Option<(i64, Option<String>)>> {
    if let Some(id) = re {
        let row: Option<(i64, Option<String>, String)> = l
            .conn
            .query_row(
                "SELECT id, origin, scope FROM messages WHERE id = ?1 AND to_role = ?2 AND status IN ('queued','delivered','acked')",
                params![id, &lease.role_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db)?;
        return match row {
            Some((rid, origin, scope)) => {
                if scope != lease.scope {
                    return Err(refuse(
                        "MSG-6",
                        format!(
                            "--re {id}: row {id} has scope {scope:?}, the caller {} has scope {:?}",
                            lease.role_key, lease.scope
                        ),
                    ));
                }
                Ok(Some((rid, origin)))
            }
            None => Err(refuse(
                "VRB-1",
                format!("--re {id}: no open row addressed to {}", lease.role_key),
            )),
        };
    }
    l.conn
        .query_row(
            "SELECT id, origin FROM messages WHERE to_role = ?1 AND scope = ?2 AND status IN ('queued','delivered','acked') ORDER BY (origin IS NOT NULL) DESC, id DESC LIMIT 1",
            params![&lease.role_key, &lease.scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db)
}

fn base<'a>(lease: &'a Lease, kind: &'a str) -> NewMsg<'a> {
    NewMsg {
        kind,
        from_role: &lease.role_key,
        reply_to_role: lease.reply_to_role.as_deref(),
        spawned_by_role: lease.spawned_by_role.as_deref(),
        scope: &lease.scope,
        generation: lease.generation,
        status: "queued",
        ..NewMsg::default()
    }
}

/// `report --status <STATE> [--payload <PATH>]`: to `reply_to_role` of the caller lease.
pub fn report(
    l: &Ledger,
    who: &Caller,
    state: &str,
    payload_path: Option<&str>,
    key: Option<&str>,
) -> Res<Msg> {
    report_with(l, who, state, payload_path, key, None, None)
}

/// `report` with the envelope fields: the `task` the report closes and a `verdict` (a reviewer's
/// word; code reads it, never the payload).
pub fn report_with(
    l: &Ledger,
    who: &Caller,
    state: &str,
    payload_path: Option<&str>,
    key: Option<&str>,
    task: Option<&str>,
    verdict: Option<&str>,
) -> Res<Msg> {
    let lease = who.lease("report")?;
    let skey = session_key(&lease.role_key, key);
    if !["DONE", "BLOCKED", "PARTIAL"].contains(&state) {
        return Err(refuse(
            "VRB-1",
            format!("report state {state:?} is not DONE, BLOCKED or PARTIAL"),
        ));
    }
    let Some(to) = lease.reply_to_role.as_deref() else {
        return Err(refuse(
            "VRB-1",
            format!(
                "{} has no reply_to_role: nobody receives a report",
                lease.role_key
            ),
        ));
    };
    let parent = current_parent(l, lease, None)?;
    let path = payload_path.map(payload).transpose()?;
    enqueue(
        l,
        NewMsg {
            to_role: Some(to),
            payload_path: path,
            report_state: Some(state),
            task,
            verdict,
            parent_id: parent.as_ref().map(|p| p.0),
            origin: parent.and_then(|p| p.1),
            idempotency_key: skey.as_deref(),
            ..base(lease, "report")
        },
    )
}

/// `ask --options <JSON_PATH> [--due <DURATION>]`: `two-way` has no receiver and proceeds; `one-way`
/// goes to `reply_to_role` and waits. Returns the row and the first stdout line.
pub fn ask(
    l: &Ledger,
    who: &Caller,
    spec: &AskSpec,
    due: Option<&str>,
    key: Option<&str>,
) -> Res<(Msg, String)> {
    let lease = who.lease("ask")?;
    let skey = session_key(&lease.role_key, key);
    // G-04 (VRB-5): a repeat idempotency key returns the first row and its original verdict
    // without classifying the new options file or emitting a new `decided` event.
    if let Some(ref k) = skey
        && let Some(existing) = find_by_idempotency_key(l, k)?
    {
        let line = if existing.door.as_deref() == Some("two-way") {
            "PROCEED".into()
        } else {
            format!("WAIT ASK-{}", existing.id)
        };
        return Ok((existing, line));
    }
    let verdict = l.door.classify(spec)?;
    let parent = current_parent(l, lease, None)?;
    let (parent_id, origin) = (parent.as_ref().map(|p| p.0), parent.and_then(|p| p.1));
    if verdict.door == "two-way" {
        let decided = json!({"rule": verdict.rule, "undo": verdict.undo,
            "override_until": crate::clock::rfc3339(l.now + 86400)});
        let (m, inserted) = enqueue_with_status(
            l,
            NewMsg {
                to_role: None,
                door: Some("two-way"),
                decided: Some(decided.to_string()),
                status: "closed",
                parent_id,
                origin,
                idempotency_key: skey.as_deref(),
                ..base(lease, "ask")
            },
        )?;
        if inserted {
            l.events.record(
                "decided",
                &m.scope,
                &format!("ASK-{} {}", m.id, verdict.rule),
            );
        }
        let line = if m.door.as_deref() == Some("two-way") {
            "PROCEED".into()
        } else {
            format!("WAIT ASK-{}", m.id)
        };
        return Ok((m, line));
    }
    let Some(to) = lease.reply_to_role.as_deref() else {
        return Err(refuse(
            "VRB-1",
            format!(
                "{} has no reply_to_role: a one-way ask has nobody to wait for",
                lease.role_key
            ),
        ));
    };
    let due_at = due
        .map(parse_duration)
        .transpose()?
        .map(|s| crate::clock::rfc3339(l.now + s));
    let (m, _) = enqueue_with_status(
        l,
        NewMsg {
            to_role: Some(to),
            door: Some("one-way"),
            due_at,
            parent_id,
            origin,
            idempotency_key: skey.as_deref(),
            ..base(lease, "ask")
        },
    )?;
    let line = if m.door.as_deref() == Some("two-way") {
        "PROCEED".into()
    } else {
        format!("WAIT ASK-{}", m.id)
    };
    Ok((m, line))
}

/// `answer --id <ID> --payload <PATH>`: to `from_role` of row `<ID>`. Closes the ask.
pub fn answer(
    l: &Ledger,
    who: &Caller,
    id: i64,
    payload_path: &str,
    key: Option<&str>,
) -> Res<Msg> {
    let lease = who.lease("answer")?;
    let skey = session_key(&lease.role_key, key);
    let Some(mut ask) = get(l, id)? else {
        return Err(refuse("VRB-1", format!("no row {id}")));
    };
    // DOOR-5 (D4): the word of a session never closes a one-way ask: its way out is the approval
    // origin (`approval record`), and the parent escalates.
    if ask.door.as_deref() == Some("one-way") {
        return Err(refuse(
            "DOOR-5",
            format!(
                "row {id} is a one-way ask: an answer does not close it. valid: rolekit escalate --payload <PATH>"
            ),
        ));
    }
    if ask.to_role.as_deref() != Some(lease.role_key.as_str()) {
        return Err(refuse(
            "VRB-1",
            format!("row {id} is not addressed to {}", lease.role_key),
        ));
    }
    if ask.scope != lease.scope {
        return Err(refuse(
            "MSG-6",
            format!(
                "row {id} has scope {:?}, the caller {} has scope {:?}",
                ask.scope, lease.role_key, lease.scope
            ),
        ));
    }
    // An answer closes an ask that the holder received and nobody answered yet (MSG-1, DOOR-8).
    if ask.status == "queued" && super::claim::settle(l, id, lease)? {
        ask.status = "delivered".into();
    }
    if ask.kind != "ask" || !["delivered", "acked"].contains(&ask.status.as_str()) {
        return Err(refuse(
            "VRB-1",
            format!(
                "row {id} is a {} row with status {}: only a delivered or acked ask takes an answer",
                ask.kind, ask.status
            ),
        ));
    }
    let m = enqueue(
        l,
        NewMsg {
            to_role: Some(&ask.from_role),
            payload_path: Some(payload(payload_path)?),
            parent_id: Some(ask.id),
            origin: ask.origin.clone(),
            idempotency_key: skey.as_deref(),
            ..base(lease, "answer")
        },
    )?;
    close_outcome(l, ask.id, &lease.role_key, lease.generation, &lease.scope)?;
    Ok(m)
}

/// Records the outcome (third record) and closes a row.
pub fn close_outcome(l: &Ledger, id: i64, role: &str, generation: i64, scope: &str) -> Res<()> {
    l.conn
        .execute(
            "INSERT OR IGNORE INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'outcome',?2,?3,?4,?5)",
            params![id, role, generation, scope, l.now_text()],
        )
        .map_err(db)?;
    let changed = l
        .conn
        .execute(
            "UPDATE messages SET status = 'closed' WHERE id = ?1 AND status <> 'closed'",
            [id],
        )
        .map_err(db)?;
    if changed > 0 {
        // STO-3 (F-04): closing a row is one state transition.
        l.events.record("closed", scope, &format!("row {id}"));
    }
    Ok(())
}

/// `escalate --payload <PATH>`: to the parent of `reply_to_role` in the roster.
pub fn escalate(l: &Ledger, who: &Caller, payload_path: &str, key: Option<&str>) -> Res<Msg> {
    let lease = who.lease("escalate")?;
    let skey = session_key(&lease.role_key, key);
    // A role with no reply_to_role (the head of its chain) escalates to its own parent.
    let reply = lease.reply_to_role.as_deref().unwrap_or(&lease.role_key);
    let Some(to) = parent_of(l, reply)? else {
        return Err(refuse(
            "VRB-1",
            format!("{reply} has no parent in the roster"),
        ));
    };
    let parent = current_parent(l, lease, None)?;
    enqueue(
        l,
        NewMsg {
            to_role: Some(&to),
            payload_path: Some(payload(payload_path)?),
            parent_id: parent.as_ref().map(|p| p.0),
            origin: parent.and_then(|p| p.1),
            idempotency_key: skey.as_deref(),
            ..base(lease, "escalate")
        },
    )
}

/// SPN-2, SPN-4, SPN-6: a new session needs a pool that serves an allowed provider of the role,
/// allows the scope, is open and has room. A store with no pool has no gate (the roster alone
/// admits): `None`.
pub fn pool_for(
    conn: &rusqlite::Connection,
    now: i64,
    scope: &str,
) -> Res<Option<crate::pools::Pool>> {
    pool_for_role(conn, now, scope, &[], None)
}

/// Provider-aware pool selection for `delegate` (F-26: SPN-2, SPN-4, SPN-6), matching
/// `spawn::admit::select_pool`. Returns `Ok(None)` only when the store has no pools configured.
pub fn pool_for_role(
    conn: &rusqlite::Connection,
    now: i64,
    scope: &str,
    allowed_providers: &[String],
    requested_pool: Option<&str>,
) -> Res<Option<crate::pools::Pool>> {
    let all = crate::pools::list_pools(conn)?;
    if all.is_empty() {
        return Ok(None);
    }
    if let Some(pool_name) = requested_pool {
        let Some(p) = crate::pools::get_pool(conn, pool_name)? else {
            return Err(refuse(
                "SPN-4",
                format!("pool {pool_name:?} does not exist. valid: rolekit pool list"),
            ));
        };
        if !allowed_providers.is_empty() && !allowed_providers.iter().any(|ap| ap == &p.provider) {
            return Err(refuse(
                "SPN-4",
                format!(
                    "pool {:?} uses provider {:?} which the roster does not allow. valid: rolekit pool list",
                    p.name, p.provider
                ),
            ));
        }
        if !p.allows_scope(scope) {
            return Err(refuse(
                "SPN-2",
                format!(
                    "pool {:?} does not allow scope {scope:?}. valid: rolekit pool list",
                    p.name
                ),
            ));
        }
        if let Some(until) = p.is_closed_at(now)? {
            return Err(refuse(
                "SPN-4",
                format!(
                    "pool {:?} is closed until {until}. valid: rolekit pool list",
                    p.name
                ),
            ));
        }
        if !p.has_capacity() {
            return Err(refuse(
                "SPN-6",
                format!(
                    "pool {:?} reached its work-in-progress limit ({}/{}). valid: rolekit pool list",
                    p.name, p.active_wip, p.wip_limit
                ),
            ));
        }
        return Ok(Some(p));
    }

    let roster_pools: Vec<crate::pools::Pool> = if allowed_providers.is_empty() {
        all
    } else {
        all.into_iter()
            .filter(|p| allowed_providers.iter().any(|ap| ap == &p.provider))
            .collect()
    };
    if roster_pools.is_empty() {
        return Err(refuse(
            "SPN-4",
            format!(
                "no pool exists for roster-allowed providers {allowed_providers:?}. valid: rolekit pool list"
            ),
        ));
    }

    let scope_pools: Vec<crate::pools::Pool> = roster_pools
        .into_iter()
        .filter(|p| p.allows_scope(scope))
        .collect();
    if scope_pools.is_empty() {
        return Err(refuse(
            "SPN-2",
            format!("no roster-allowed pool allows scope {scope:?}. valid: rolekit pool list"),
        ));
    }

    let mut open_pools = Vec::new();
    let mut earliest_closed: Option<(i64, String, String)> = None;
    for p in scope_pools {
        if let Some(until) = p.is_closed_at(now)? {
            let until_secs = crate::clock::parse_rfc3339(&until).unwrap_or(i64::MAX);
            if earliest_closed
                .as_ref()
                .is_none_or(|(s, _, _)| until_secs < *s)
            {
                earliest_closed = Some((until_secs, until, p.name.clone()));
            }
        } else {
            open_pools.push(p);
        }
    }
    if open_pools.is_empty() {
        let (_, until, name) = earliest_closed.expect("at least one closed pool");
        return Err(refuse(
            "SPN-4",
            format!("pool {name:?} is closed until {until}. valid: rolekit pool list"),
        ));
    }
    for p in open_pools {
        if p.has_capacity() {
            return Ok(Some(p));
        }
    }
    Err(refuse(
        "SPN-6",
        "all open roster-allowed pools reached their work-in-progress limit. valid: rolekit pool list",
    ))
}

/// Null-safe spawn chain depth walk over `leases.spawned_by_role` (SPN-1 cycle & `max_depth`).
fn spawn_chain_depth_safe(
    conn: &rusqlite::Connection,
    start_role: &str,
    target_role_type: &str,
) -> Res<Result<usize, String>> {
    let mut depth = 0usize;
    let mut cur = start_role.to_string();
    let mut visited = vec![cur.clone()];
    while cur != "operator" {
        if addr::role_type(&cur) == target_role_type {
            return Ok(Err(format!(
                "cycle detected: ancestor {cur:?} already has role type {target_role_type:?}"
            )));
        }
        let parent: Option<Option<String>> = conn
            .query_row(
                "SELECT spawned_by_role FROM leases WHERE role_key = ?1 ORDER BY generation DESC LIMIT 1",
                [&cur],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        let Some(Some(p)) = parent else {
            break;
        };
        if p.is_empty() {
            break;
        }
        depth += 1;
        if visited.contains(&p) {
            return Ok(Err(format!("cycle detected in spawn chain at {p:?}")));
        }
        visited.push(p.clone());
        cur = p;
    }
    Ok(Ok(depth))
}

/// What a child would run on: the roster values of its role, or the values of a chain step.
pub struct ChildAsk<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub options: &'a std::collections::BTreeMap<String, serde_json::Value>,
    pub preset: &'a str,
}

/// F-26: full spawn-admission gate for `delegate` when the child has no active lease yet
/// (LSE-1 rotating, SPN-1 cycle & `max_depth`, SPN-3 provider-model map, SPN-5 unattended preset,
/// SPN-2/SPN-4/SPN-6 provider-filtered pool).
pub fn check_delegate_spawn(
    conn: &rusqlite::Connection,
    now: i64,
    roster: &crate::spawn::spec::SpawnRoster,
    parent: &Lease,
    role: &str,
) -> Res<Option<crate::pools::Pool>> {
    let target_type = addr::role_type(role);
    let Some(target_spec) = roster.roles.get(target_type) else {
        return Err(refuse(
            "KEY-4",
            format!("role type {target_type:?} is not in the roster"),
        ));
    };
    let ask = ChildAsk {
        provider: &target_spec.provider,
        model: &target_spec.model,
        options: &target_spec.options,
        preset: target_spec.permission_preset.as_deref().unwrap_or(""),
    };
    check_child(conn, roster, &parent.role_key, role, &ask)?;
    let allowed_providers = target_spec.effective_allowed_providers();
    pool_for_role(
        conn,
        now,
        &parent.scope,
        &allowed_providers,
        target_spec.pool.as_deref(),
    )
}

/// The gates of a new child that do not depend on capacity: LSE-1 rotating, KEY-1 and KEY-4,
/// SPN-1 cycle and depth, SPN-3 provider, model and options, SPN-5 preset.
pub fn check_child(
    conn: &rusqlite::Connection,
    roster: &crate::spawn::spec::SpawnRoster,
    parent_role: &str,
    role: &str,
    ask: &ChildAsk,
) -> Res<()> {
    if leases::is_rotating(conn, role)? {
        return Err(refuse(
            "LSE-1",
            format!(
                "{role} is rotating: it holds the key until the rotation ends. valid: rolekit status"
            ),
        ));
    }
    let target_type = addr::role_type(role);
    let Some(target_spec) = roster.roles.get(target_type) else {
        return Err(refuse(
            "KEY-4",
            format!("role type {target_type:?} is not in the roster"),
        ));
    };
    let parsed = crate::spawn::spec::validate_role_key(role).map_err(|e| refuse("KEY-1", e))?;
    if let Err((why, valid)) = roster.check_shape(&parsed) {
        return Err(refuse("KEY-4", format!("{why}. valid: {valid}")));
    }
    match spawn_chain_depth_safe(conn, parent_role, target_type)? {
        Err(why) => {
            return Err(refuse(
                "SPN-1",
                format!("{why}. valid: rolekit escalate --payload <PATH>"),
            ));
        }
        Ok(depth) => {
            if let Some(max_d) = target_spec.max_depth
                && depth + 1 > max_d
            {
                return Err(refuse(
                    "SPN-1",
                    format!(
                        "spawn depth {} exceeds limit {max_d}. valid: rolekit escalate --payload <PATH>",
                        depth + 1
                    ),
                ));
            }
        }
    }
    // SPN-3: check provider, model, and options against provider_model_map whenever a map is
    // declared or the role sets a model or options.
    if (!roster.provider_models.providers.is_empty()
        || !ask.model.is_empty()
        || !ask.options.is_empty())
        && let Err(why) =
            roster
                .provider_models
                .validate_role_options(ask.provider, ask.model, ask.options)
    {
        return Err(refuse(
            "SPN-3",
            format!("{why}. valid: rolekit escalate --payload <PATH>"),
        ));
    }
    // SPN-5: an unattended role must carry its own generated permission preset.
    let preset = ask.preset.trim();
    if target_spec.unattended && (preset.is_empty() || preset != target_type) {
        let why = if preset.is_empty() {
            format!("unattended role {target_type:?} has no permission preset")
        } else {
            format!(
                "unattended role {target_type:?} names permission preset {preset:?}; presets generate makes {target_type:?} for it"
            )
        };
        return Err(refuse(
            "SPN-5",
            format!("{why}. valid: rolekit presets generate"),
        ));
    }
    Ok(())
}

/// `delegate --role <ROLE_KEY> --payload <PATH>`: the only verb that names a receiver, and it names
/// a role key after admission. The origin of the parent row travels with the row (ORG-2).
pub fn delegate(
    l: &Ledger,
    who: &Caller,
    role: &str,
    payload_path: &str,
    key: Option<&str>,
) -> Res<Msg> {
    delegate_re(l, who, role, payload_path, key, None)
}

pub fn delegate_re(
    l: &Ledger,
    who: &Caller,
    role: &str,
    payload_path: &str,
    key: Option<&str>,
    re: Option<i64>,
) -> Res<Msg> {
    let lease = who.lease("delegate")?;
    let skey = session_key(&lease.role_key, key);
    addr::parse(role)?;
    if !l.roster.has_type(addr::role_type(role)) {
        return Err(refuse(
            "KEY-4",
            format!("role type {:?} is not in the roster", addr::role_type(role)),
        ));
    }
    l.admission.admit(&lease.role_key, role)?;
    if let Some(ref k) = skey
        && let Some(existing) = find_by_idempotency_key(l, k)?
    {
        return Ok(existing);
    }
    // F-26: every gate runs before the row exists and before a session starts.
    match leases::active(l.conn, role)? {
        Some(held) => {
            if held.spawned_by_role.as_deref() != Some(lease.role_key.as_str()) {
                return Err(refuse(
                    "SPN-1",
                    format!(
                        "{role} belongs to {}, not to {}. valid: rolekit escalate --payload <PATH>",
                        held.spawned_by_role.as_deref().unwrap_or("no parent"),
                        lease.role_key
                    ),
                ));
            }
            if held.scope != lease.scope {
                return Err(refuse(
                    "SPN-2",
                    format!(
                        "{role} is in scope {:?}, the caller in scope {:?}. valid: rolekit escalate --payload <PATH>",
                        held.scope, lease.scope
                    ),
                ));
            }
        }
        None => {
            if leases::is_rotating(l.conn, role)? {
                return Err(refuse(
                    "LSE-1",
                    format!(
                        "{role} is rotating: it holds the key until the rotation ends. valid: rolekit status"
                    ),
                ));
            }
            if let Some(until) = crate::spawn::reserve::active(l.conn, role, l.now)? {
                return Err(refuse(
                    "LSE-1",
                    format!(
                        "{role} already has a spawn in progress (reserved until {until}). valid: rolekit status"
                    ),
                ));
            }
            pool_for(l.conn, l.now, &lease.scope)?;
        }
    }
    let parent = current_parent(l, lease, re)?;
    enqueue(
        l,
        NewMsg {
            to_role: Some(role),
            payload_path: Some(payload(payload_path)?),
            parent_id: parent.as_ref().map(|p| p.0),
            origin: parent.and_then(|p| p.1),
            idempotency_key: skey.as_deref(),
            ..base(lease, "delegate")
        },
    )
}

/// Result of Phase 1 of CLI `delegate`: either the row is already enqueued (child was live, or
/// repeat idempotency key) or a spawn reservation was recorded for a new child.
pub enum DelegatePlan {
    Done {
        row: Msg,
        created: bool,
    },
    Reserved {
        parent: Lease,
        pool: Option<crate::pools::Pool>,
        parent_id: Option<i64>,
        origin: Option<String>,
        skey: Option<String>,
        token: String,
        /// The id of the order row that Phase 3 writes.
        row_id: i64,
    },
}

/// Phase 1 of CLI `delegate` (reserve, run, commit): validates every gate against `spawn_roster`
/// (F-26) inside a short write transaction. When the child is already active or the idempotency
/// key already exists, returns `Done`. Otherwise reserves `role` (and its pool slot) without
/// inserting the message row yet, so the runner wrapper runs outside the write transaction.
pub fn reserve_delegate(
    l: &Ledger,
    who: &Caller,
    spawn_roster: &crate::spawn::spec::SpawnRoster,
    role: &str,
    payload_path: &str,
    key: Option<&str>,
    re: Option<i64>,
) -> Res<DelegatePlan> {
    crate::spawn::reserve::purge_expired(l.conn, l.now)?;
    let lease = who.lease("delegate")?;
    let skey = session_key(&lease.role_key, key);
    addr::parse(role)?;
    if !l.roster.has_type(addr::role_type(role)) {
        return Err(refuse(
            "KEY-4",
            format!("role type {:?} is not in the roster", addr::role_type(role)),
        ));
    }
    // H-10 (KEY-4): a delegate must not bind a key whose shape its role forbids.
    let parsed = crate::spawn::spec::validate_role_key(role).map_err(|e| refuse("KEY-1", e))?;
    if let Err((why, valid)) = spawn_roster.check_shape(&parsed) {
        return Err(refuse("KEY-4", format!("{why}. valid: {valid}")));
    }
    l.admission.admit(&lease.role_key, role)?;
    if let Some(ref k) = skey
        && let Some(existing) = find_by_idempotency_key(l, k)?
    {
        return Ok(DelegatePlan::Done {
            row: existing,
            created: false,
        });
    }
    if let Some(held) = leases::active(l.conn, role)? {
        if held.spawned_by_role.as_deref() != Some(lease.role_key.as_str()) {
            return Err(refuse(
                "SPN-1",
                format!(
                    "{role} belongs to {}, not to {}. valid: rolekit escalate --payload <PATH>",
                    held.spawned_by_role.as_deref().unwrap_or("no parent"),
                    lease.role_key
                ),
            ));
        }
        if held.scope != lease.scope {
            return Err(refuse(
                "SPN-2",
                format!(
                    "{role} is in scope {:?}, the caller in scope {:?}. valid: rolekit escalate --payload <PATH>",
                    held.scope, lease.scope
                ),
            ));
        }
        let parent = current_parent(l, lease, re)?;
        let (row, created) = enqueue_with_status(
            l,
            NewMsg {
                to_role: Some(role),
                payload_path: Some(payload(payload_path)?),
                parent_id: parent.as_ref().map(|p| p.0),
                origin: parent.and_then(|p| p.1),
                idempotency_key: skey.as_deref(),
                ..base(lease, "delegate")
            },
        )?;
        return Ok(DelegatePlan::Done { row, created });
    }
    // New child: validate payload, reservation, gates and parent row before reserving.
    payload(payload_path)?;
    let chosen_pool = check_delegate_spawn(l.conn, l.now, spawn_roster, lease, role)?;
    if let Some(until) = crate::spawn::reserve::active(l.conn, role, l.now)? {
        return Err(refuse(
            "LSE-1",
            format!(
                "{role} already has a spawn in progress (reserved until {until}). valid: rolekit status"
            ),
        ));
    }
    let parent = current_parent(l, lease, re)?;
    let token = crate::spawn::reserve::next_token();
    if !crate::spawn::reserve::insert(
        l.conn,
        role,
        chosen_pool.as_ref().map(|p| p.name.as_str()),
        &lease.scope,
        &token,
        l.now,
        crate::spawn::reserve::ttl_secs(),
    )? {
        return Err(refuse(
            "LSE-1",
            format!("{role} already has a spawn in progress. valid: rolekit status"),
        ));
    }
    Ok(DelegatePlan::Reserved {
        parent: lease.clone(),
        pool: chosen_pool,
        parent_id: parent.as_ref().map(|p| p.0),
        origin: parent.and_then(|p| p.1),
        skey,
        token,
        row_id: reserve_row_id(l)?,
    })
}

/// Phase 3 helper: inserts the delegate message row for a newly spawned child, under the id that
/// its prepared brief names.
#[allow(clippy::too_many_arguments)]
pub fn enqueue_delegated(
    l: &Ledger,
    parent: &Lease,
    role: &str,
    brief_path: &str,
    parent_id: Option<i64>,
    origin: Option<String>,
    skey: Option<&str>,
    row_id: i64,
) -> Res<(Msg, bool)> {
    enqueue_with_status(
        l,
        NewMsg {
            id: Some(row_id),
            to_role: Some(role),
            payload_path: Some(payload(brief_path)?),
            parent_id,
            origin,
            idempotency_key: skey,
            ..base(parent, "delegate")
        },
    )
}

/// CLI entry for `delegate`: runs the full spawn admission gates against `spawn_roster` (F-26)
/// and returns `(row, created, chosen_pool)` so a repeat `--idempotency-key` never re-wraps the
/// brief or starts a second session.
pub fn delegate_re_admitted(
    l: &Ledger,
    who: &Caller,
    spawn_roster: &crate::spawn::spec::SpawnRoster,
    role: &str,
    payload_path: &str,
    key: Option<&str>,
    re: Option<i64>,
) -> Res<(Msg, bool, Option<crate::pools::Pool>)> {
    let lease = who.lease("delegate")?;
    let skey = session_key(&lease.role_key, key);
    addr::parse(role)?;
    if !l.roster.has_type(addr::role_type(role)) {
        return Err(refuse(
            "KEY-4",
            format!("role type {:?} is not in the roster", addr::role_type(role)),
        ));
    }
    // H-10 (KEY-4): a delegate must not bind a key whose shape its role forbids (a bare
    // ephemeral role, or a part on a role that takes no area). `retire` refuses such a key, so
    // binding it here would leave a lease no verb can close.
    let parsed = crate::spawn::spec::validate_role_key(role).map_err(|e| refuse("KEY-1", e))?;
    if let Err((why, valid)) = spawn_roster.check_shape(&parsed) {
        return Err(refuse("KEY-4", format!("{why}. valid: {valid}")));
    }
    l.admission.admit(&lease.role_key, role)?;
    if let Some(ref k) = skey
        && let Some(existing) = find_by_idempotency_key(l, k)?
    {
        return Ok((existing, false, None));
    }
    let chosen_pool = match leases::active(l.conn, role)? {
        Some(held) => {
            if held.spawned_by_role.as_deref() != Some(lease.role_key.as_str()) {
                return Err(refuse(
                    "SPN-1",
                    format!(
                        "{role} belongs to {}, not to {}. valid: rolekit escalate --payload <PATH>",
                        held.spawned_by_role.as_deref().unwrap_or("no parent"),
                        lease.role_key
                    ),
                ));
            }
            if held.scope != lease.scope {
                return Err(refuse(
                    "SPN-2",
                    format!(
                        "{role} is in scope {:?}, the caller in scope {:?}. valid: rolekit escalate --payload <PATH>",
                        held.scope, lease.scope
                    ),
                ));
            }
            None
        }
        None => check_delegate_spawn(l.conn, l.now, spawn_roster, lease, role)?,
    };
    let parent = current_parent(l, lease, re)?;
    let (row, created) = enqueue_with_status(
        l,
        NewMsg {
            to_role: Some(role),
            payload_path: Some(payload(payload_path)?),
            parent_id: parent.as_ref().map(|p| p.0),
            origin: parent.and_then(|p| p.1),
            idempotency_key: skey.as_deref(),
            ..base(lease, "delegate")
        },
    )?;
    Ok((row, created, chosen_pool))
}

/// `pending`: rows for the caller role key and scope that are not `acked` (and not closed).
pub fn pending(l: &Ledger, who: &Caller) -> Res<Vec<Msg>> {
    let lease = who.lease("pending")?;
    let mut st = l
        .conn
        .prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE to_role = ?1 AND scope = ?2 AND status IN ('queued','delivered') ORDER BY id"))
        .map_err(db)?;
    st.query_map(params![&lease.role_key, &lease.scope], msg_row)
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)
}

/// `ack --id <ID>`: the receipt. Only the holder of the target role, at the current generation.
pub fn ack(l: &Ledger, who: &Caller, id: i64) -> Res<Msg> {
    let lease = who.lease("ack")?;
    ack_at(l, lease, id)
}

/// `ack` with an explicit lease: a lease whose generation is not the current one is refused (LSE-3).
pub fn ack_at(l: &Ledger, lease: &Lease, id: i64) -> Res<Msg> {
    match leases::active(l.conn, &lease.role_key)? {
        Some(cur) if cur.generation == lease.generation => {}
        _ => {
            return Err(refuse(
                "LSE-3",
                format!(
                    "generation {} of {} is stale",
                    lease.generation, lease.role_key
                ),
            ));
        }
    }
    let Some(mut m) = get(l, id)? else {
        return Err(refuse("VRB-1", format!("no row {id}")));
    };
    if m.to_role.as_deref() != Some(lease.role_key.as_str()) {
        return Err(refuse(
            "VRB-1",
            format!("row {id} is not addressed to {}", lease.role_key),
        ));
    }
    if m.scope != lease.scope {
        return Err(refuse(
            "MSG-6",
            format!(
                "row {id} has scope {:?}, the caller {} has scope {:?}",
                m.scope, lease.role_key, lease.scope
            ),
        ));
    }
    // The send may be under way: an ack proves that the row arrived.
    if m.status == "queued" && super::claim::settle(l, id, lease)? {
        m.status = "delivered".into();
    }
    if m.status == "queued" {
        return Err(refuse(
            "MSG-1",
            format!("row {id} was not delivered yet; a receipt follows a delivery"),
        ));
    }
    if m.status == "delivered" {
        l.conn
            .execute(
                "INSERT OR IGNORE INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'receipt',?2,?3,?4,?5)",
                params![id, lease.role_key, lease.generation, lease.scope, l.now_text()],
            )
            .map_err(db)?;
        l.conn
            .execute("UPDATE messages SET status = 'acked' WHERE id = ?1", [id])
            .map_err(db)?;
        l.events.record("acked", &m.scope, &format!("{id}"));
        // An accepted report is its own outcome.
        if m.kind == "report" || m.kind == "stopped-no-report" || m.kind == "answer" {
            close_outcome(l, id, &lease.role_key, lease.generation, &lease.scope)?;
        }
    }
    Ok(get(l, id)?.expect("row exists"))
}

/// Operator `send --to-role <ROLE_KEY> --payload <PATH>`. A session caller is refused (VRB-4); a
/// session id as the target is refused and stores no row (VRB-3).
pub fn send(
    l: &Ledger,
    who: &Caller,
    to_role: &str,
    payload_path: &str,
    scope: Option<&str>,
    key: Option<&str>,
) -> Res<Msg> {
    if matches!(who, Caller::Session(_)) {
        return Err(refuse(
            "VRB-4",
            "send --to-role is an operator verb; a session calls report, ask, answer, escalate or delegate",
        ));
    }
    addr::parse(to_role)?;
    if !l.roster.has_type(addr::role_type(to_role)) {
        return Err(refuse(
            "KEY-4",
            format!(
                "role type {:?} is not in the roster",
                addr::role_type(to_role)
            ),
        ));
    }
    let skey = key.map(|k| format!("operator:{k}"));
    let scope = match (scope, leases::latest(l.conn, to_role)?) {
        (Some(s), _) if !s.is_empty() => s.to_string(),
        (_, Some(lease)) => lease.scope,
        // A role with no lease yet takes the default scope (the lease sets it at bind).
        _ => "default".to_string(),
    };
    enqueue(
        l,
        NewMsg {
            kind: "delegate",
            from_role: "operator",
            to_role: Some(to_role),
            scope: &scope,
            generation: 0,
            status: "queued",
            payload_path: Some(payload(payload_path)?),
            idempotency_key: skey.as_deref(),
            ..NewMsg::default()
        },
    )
}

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
}

pub const MSG_COLS: &str = "id, kind, from_role, to_role, scope, generation, door, status, payload_path, due_at, parent_id, origin, decided, report_state";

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
    pub idempotency_key: Option<&'a str>,
}

/// Atomic insert. A second enqueue with the same `idempotency_key` returns the first row (VRB-5).
pub fn enqueue(l: &Ledger, m: NewMsg) -> Res<Msg> {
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
        && let Some(id) = l
            .conn
            .query_row(
                "SELECT id FROM messages WHERE idempotency_key = ?1",
                [k],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(db)?
    {
        return Ok(get(l, id)?.expect("row exists"));
    }
    let inserted = l.conn
        .execute(
            "INSERT INTO messages (idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role, scope, generation,
                                   origin, door, decided, status, payload_path, due_at, created_at, parent_id, report_state)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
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
                m.report_state
            ],
        );
    if let Err(e) = inserted {
        // VRB-5: two calls with one key at one time: the loser returns the row of the winner.
        if let Some(k) = m.idempotency_key
            && let Some(id) = l
                .conn
                .query_row(
                    "SELECT id FROM messages WHERE idempotency_key = ?1",
                    [k],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(db)?
        {
            return Ok(get(l, id)?.expect("row exists"));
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
    Ok(row)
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

/// The parent of what the caller sends next (ORG-2). With `re`, the row the caller names (it must be
/// addressed to the caller and open). With none: the newest open row that carries an origin, else
/// the newest open row: a newer originless row never drops the origin of an older order.
fn current_parent(
    l: &Ledger,
    lease: &Lease,
    re: Option<i64>,
) -> Res<Option<(i64, Option<String>)>> {
    let one = |sql: &str, p: &[&dyn rusqlite::ToSql]| {
        l.conn
            .query_row(sql, p, |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(db)
    };
    if let Some(id) = re {
        let row = one(
            "SELECT id, origin FROM messages WHERE id = ?1 AND to_role = ?2 AND status IN ('queued','delivered','acked')",
            &[&id, &lease.role_key],
        )?;
        return match row {
            Some(r) => Ok(Some(r)),
            None => Err(refuse(
                "VRB-1",
                format!("--re {id}: no open row addressed to {}", lease.role_key),
            )),
        };
    }
    one(
        "SELECT id, origin FROM messages WHERE to_role = ?1 AND status IN ('queued','delivered','acked') ORDER BY (origin IS NOT NULL) DESC, id DESC LIMIT 1",
        &[&lease.role_key],
    )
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
    let verdict = l.door.classify(spec)?;
    let parent = current_parent(l, lease, None)?;
    let (parent_id, origin) = (parent.as_ref().map(|p| p.0), parent.and_then(|p| p.1));
    if verdict.door == "two-way" {
        let decided = json!({"rule": verdict.rule, "undo": verdict.undo,
            "override_until": crate::clock::rfc3339(l.now + 86400)});
        let m = enqueue(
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
        l.events.record(
            "decided",
            &m.scope,
            &format!("ASK-{} {}", m.id, verdict.rule),
        );
        return Ok((m, "PROCEED".into()));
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
    let m = enqueue(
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
    let line = format!("WAIT ASK-{}", m.id);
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
    let Some(ask) = get(l, id)? else {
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
    // An answer closes an ask that the holder received and nobody answered yet (MSG-1, DOOR-8).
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
    l.conn
        .execute("UPDATE messages SET status = 'closed' WHERE id = ?1", [id])
        .map_err(db)?;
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

/// SPN-2, SPN-4, SPN-6: a new session needs a pool that allows the scope, is open and has room.
/// The pool it returns takes the new key (`pools::bind_pool`). A store with no pool has no gate
/// (the roster alone admits, as `rolekit spawn` does with no pool file): `None`.
pub fn pool_for(
    conn: &rusqlite::Connection,
    now: i64,
    scope: &str,
) -> Res<Option<crate::pools::Pool>> {
    let pools = crate::pools::list_pools(conn)?;
    if pools.is_empty() {
        return Ok(None);
    }
    let mut why = ("SPN-2", format!("no pool allows scope {scope:?}"));
    for p in pools.into_iter().filter(|p| p.allows_scope(scope)) {
        match p.is_closed_at(now)? {
            Some(until) => {
                why = (
                    "SPN-4",
                    format!("pool {:?} is closed until {until}", p.name),
                )
            }
            None if p.has_capacity() => return Ok(Some(p)),
            None => {
                why = (
                    "SPN-6",
                    format!(
                        "pool {:?} reached its work-in-progress limit ({}/{})",
                        p.name, p.active_wip, p.wip_limit
                    ),
                )
            }
        }
    }
    Err(refuse(
        why.0,
        format!("{}. valid: rolekit pool list", why.1),
    ))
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

/// `pending`: rows for the caller role key that are not `acked` (and not closed).
pub fn pending(l: &Ledger, who: &Caller) -> Res<Vec<Msg>> {
    let lease = who.lease("pending")?;
    let mut st = l
        .conn
        .prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE to_role = ?1 AND status IN ('queued','delivered') ORDER BY id"))
        .map_err(db)?;
    st.query_map([&lease.role_key], msg_row)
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
    let Some(m) = get(l, id)? else {
        return Err(refuse("VRB-1", format!("no row {id}")));
    };
    if m.to_role.as_deref() != Some(lease.role_key.as_str()) {
        return Err(refuse(
            "VRB-1",
            format!("row {id} is not addressed to {}", lease.role_key),
        ));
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

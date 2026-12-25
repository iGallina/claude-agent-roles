//! The ledger part of `tick`: `stopped-no-report` rows (MSG-5) and the overdue alarm (MSG-4).
//! One alarm for each episode: the row remembers that it alarmed.
use super::verbs::{NewMsg, enqueue};
use super::wake::{self, TimingTable};
use super::{Ledger, db};
use crate::clock;
use crate::error::Res;
use crate::leases;
use crate::runner::Agent;
use rusqlite::{OptionalExtension, params};

/// Returns the alarm lines this tick raised, under the neutral timing table.
pub fn tick(l: &Ledger) -> Res<Vec<String>> {
    tick_with(l, &TimingTable::neutral())
}

/// `tick` under a timing table: the same lines, plus A3 (a wait-for cycle is broken).
pub fn tick_with(l: &Ledger, table: &TimingTable) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    stopped_no_report(l, table)?;
    let mut st = l
        .conn
        .prepare(
            "SELECT id, scope, due_at FROM messages WHERE kind = 'ask' AND status IN ('queued','delivered')
             AND due_at IS NOT NULL AND overdue_alarm_at IS NULL ORDER BY id",
        )
        .map_err(db)?;
    let due: Vec<(i64, String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for (id, scope, due_at) in due {
        if clock::parse_rfc3339(&due_at).is_some_and(|d| d < l.now) {
            l.conn
                .execute(
                    "UPDATE messages SET overdue_alarm_at = ?2 WHERE id = ?1",
                    params![id, l.now_text()],
                )
                .map_err(db)?;
            l.events
                .record("alarm_raised", &scope, &format!("ask-overdue ASK-{id}"));
            lines.push(format!("ALARM ask-overdue ASK-{id}"));
        }
    }
    lines.extend(break_cycles(l, table)?);
    Ok(lines)
}

/// W3: a child whose session ended, or whose turn the ledger records as idle or closed while it
/// waits for nothing (`waits`), with no `report` that covers its newest order, gets one `stopped-no-report` row to its
/// `reply_to_role`. The idempotency key makes a repeat tick insert nothing. More new rows for one
/// owner in one tick than `burst_max` fold into one alarm: the extra rows are recorded `closed`, and
/// the payload of the alarm names every stalled child.
fn stopped_no_report(l: &Ledger, table: &TimingTable) -> Res<()> {
    let mut fresh: Vec<(leases::Lease, String)> = Vec::new();
    for lease in leases::active_children(l.conn)? {
        let session = lease
            .holder_session_id
            .as_deref()
            .expect("an active lease has a holder");
        let ended = !matches!(l.runner.inspect(session)?, Agent::Live)
            || (matches!(
                wake::recorded(l, &lease.role_key)?,
                Some(wake::Busy::Idle | wake::Busy::Closed)
            ) && !waits(l, &lease)?);
        if !ended {
            continue;
        }
        let order = newest_order(l, &lease)?;
        if reported(l, &lease, order.as_ref())? {
            continue;
        }
        // One alarm for each episode: the order the child stalls on, else the idle turn.
        let episode = match &order {
            Some((id, _)) => Some(format!("order-{id}")),
            None => idle_since(l, &lease.role_key)?.map(|t| format!("since-{t}")),
        };
        let mut key = format!("stopped-no-report:{}:{}", lease.role_key, lease.generation);
        if let Some(e) = episode {
            key = format!("{key}:{e}");
        }
        if super::verbs::find_by_idempotency_key(l, &key)?.is_some() {
            continue;
        }
        fresh.push((lease, key));
    }
    // One transaction: a `closed` row and the alarm that names it stand or fall together.
    l.conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
    let wrote = write_stalls(l, table, &fresh);
    l.conn
        .execute_batch(if wrote.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .map_err(db)?;
    wrote
}

/// One row for each stalled child, and one alarm for each owner past `burst_max`.
fn write_stalls(l: &Ledger, table: &TimingTable, fresh: &[(leases::Lease, String)]) -> Res<()> {
    let mut by_owner: std::collections::BTreeMap<&str, Vec<&(leases::Lease, String)>> =
        Default::default();
    for f in fresh {
        let owner = f.0.reply_to_role.as_deref().unwrap_or_default();
        by_owner.entry(owner).or_default().push(f);
    }
    for (owner, stalls) in by_owner {
        for (i, (lease, key)) in stalls.iter().enumerate() {
            enqueue(
                l,
                NewMsg {
                    kind: "stopped-no-report",
                    from_role: &lease.role_key,
                    to_role: lease.reply_to_role.as_deref(),
                    reply_to_role: lease.reply_to_role.as_deref(),
                    spawned_by_role: lease.spawned_by_role.as_deref(),
                    scope: &lease.scope,
                    generation: lease.generation,
                    status: if i < table.burst_max { "queued" } else { "closed" },
                    idempotency_key: Some(key),
                    ..NewMsg::default()
                },
            )?;
        }
        if stalls.len() <= table.burst_max {
            continue;
        }
        let (lease, key) = stalls[table.burst_max];
        let path = burst_payload(l, key, &stalls)?;
        let akey = format!("burst:{key}");
        enqueue(
            l,
            NewMsg {
                kind: "alarm",
                from_role: owner,
                to_role: Some(owner),
                scope: &lease.scope,
                generation: lease.generation,
                status: "queued",
                payload_path: Some(&path),
                idempotency_key: Some(&akey),
                ..NewMsg::default()
            },
        )?;
    }
    Ok(())
}

/// The payload of a burst alarm: the count and every stalled child of this tick. It sits beside the
/// store file; a store in memory has none and uses the temp directory.
fn burst_payload(l: &Ledger, key: &str, stalls: &[&(leases::Lease, String)]) -> Res<String> {
    let dir = l
        .conn
        .path()
        .filter(|p| !p.is_empty())
        .and_then(|p| std::path::Path::new(p).parent())
        .map_or_else(
            || std::env::temp_dir().join(format!("rolekit-alarms-{}", std::process::id())),
            |d| d.join("alarms"),
        );
    let name: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let path = dir.join(format!("burst-{name}.txt"));
    let mut text = format!("stopped-no-report {}\n", stalls.len());
    for (lease, _) in stalls {
        text.push_str(&format!(
            "{} generation={}\n",
            lease.role_key, lease.generation
        ));
    }
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&path, text))
        .map_err(|e| crate::error::Fail {
            code: crate::error::ERR,
            msg: format!("{}: {e}", path.display()),
        })?;
    Ok(path.to_string_lossy().into_owned())
}

/// The newest order to the child in this generation (a `delegate` or an `answer`): its id and,
/// once delivered, the time of the delivery.
fn newest_order(l: &Ledger, lease: &leases::Lease) -> Res<Option<(i64, Option<String>)>> {
    l.conn
        .query_row(
            "SELECT m.id, d.at FROM messages m
             LEFT JOIN message_records d ON d.message_id = m.id AND d.record = 'delivery' AND d.generation = ?2
             WHERE m.to_role = ?1 AND m.scope = ?3 AND m.kind IN ('delegate','answer')
               AND (m.status = 'queued' OR d.id IS NOT NULL)
             ORDER BY m.id DESC LIMIT 1",
            params![lease.role_key, lease.generation, lease.scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db)
}

/// A `report` of this generation that covers the order: newer than the order, and not made before
/// the order reached the child (a held order arrives after the report of the earlier task).
fn reported(l: &Ledger, lease: &leases::Lease, order: Option<&(i64, Option<String>)>) -> Res<bool> {
    let (id, arrived) = order.map_or((0, None), |o| (o.0, o.1.as_deref()));
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE kind = 'report' AND from_role = ?1
                    AND generation = ?2 AND id > ?3 AND (?4 IS NULL OR created_at >= ?4))",
            params![lease.role_key, lease.generation, id, arrived],
            |r| r.get(0),
        )
        .map_err(db)
}

/// The start of the recorded state of a role.
fn idle_since(l: &Ledger, role: &str) -> Res<Option<String>> {
    l.conn
        .query_row(
            "SELECT since FROM agent_state WHERE role_key = ?1",
            [role],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)
}

/// An idle child that waits as designed. It waits for: the reply to an `ask` of this generation;
/// what follows its `blocked`, `decision` or `escalate`, until a newer row reaches it; a row on its
/// way to it (`queued`, or delivered after its turn ended and not acked); or a child of its own.
fn waits(l: &Ledger, lease: &leases::Lease) -> Res<bool> {
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages m WHERE m.from_role = ?1 AND m.generation = ?2
                    AND m.status IN ('queued','delivered','acked')
                    AND (m.kind = 'ask' OR (m.kind IN ('blocked','decision','escalate')
                         AND NOT EXISTS (SELECT 1 FROM messages n WHERE n.to_role = ?1 AND n.id > m.id))))
             OR EXISTS (SELECT 1 FROM messages m WHERE m.to_role = ?1 AND (m.status = 'queued'
                    OR (m.status = 'delivered' AND EXISTS (SELECT 1 FROM message_records d
                        JOIN agent_state s ON s.role_key = ?1
                        WHERE d.message_id = m.id AND d.record = 'delivery' AND d.generation = ?2
                          AND d.at >= s.since))))
             OR EXISTS (SELECT 1 FROM leases c WHERE c.state = 'active' AND c.reply_to_role = ?1)",
            params![lease.role_key, lease.generation],
            |r| r.get(0),
        )
        .map_err(db)
}

/// A3: the wait-for graph. An edge is an open one-way ask, from the asker to the role it waits on.
/// A held row is no wait. A busy holder whose own ask leads, ask by ask, to the sender of a held
/// row waits for that row and holds it with its turn: it is delivered now, with one alarm for the
/// episode (a retry after a failed send raises none).
fn break_cycles(l: &Ledger, table: &TimingTable) -> Res<Vec<String>> {
    let queued = super::deliver::queued_rows(l)?;
    let ok = wake::allowed(l, table, &queued)?;
    let held: Vec<&super::verbs::Msg> = queued.iter().filter(|m| !ok.contains(&m.id)).collect();
    if held.is_empty() {
        return Ok(vec![]);
    }
    let mut st = l
        .conn
        .prepare(
            "SELECT from_role, to_role FROM messages WHERE kind = 'ask' AND door = 'one-way'
             AND status IN ('queued','delivered','acked') AND to_role IS NOT NULL",
        )
        .map_err(db)?;
    let edges: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let mut lines = Vec::new();
    let mut release = std::collections::BTreeSet::new();
    for m in &held {
        let (from, to) = (m.from_role.as_str(), m.to_role.as_deref().expect("target"));
        if from != to && wake::state(l, to)?.is_busy() && reaches(&edges, to, from) {
            release.insert(m.id);
        }
    }
    if release.is_empty() {
        return Ok(lines);
    }
    for id in &release {
        let first = l
            .conn
            .execute(
                "UPDATE messages SET held_alarm_at = ?2 WHERE id = ?1 AND held_alarm_at IS NULL",
                params![id, l.now_text()],
            )
            .map_err(db)?;
        if first > 0 {
            let scope = held
                .iter()
                .find(|m| m.id == *id)
                .map(|m| m.scope.clone())
                .unwrap_or_default();
            l.events
                .record("alarm_raised", &scope, &format!("wait-cycle ROW-{id}"));
            lines.push(format!("ALARM wait-cycle ROW-{id}"));
        }
    }
    super::deliver::deliver_only(l, &release)?;
    Ok(lines)
}

/// Whether `goal` is reachable from `start` along `edges`.
fn reaches(edges: &[(String, String)], start: &str, goal: &str) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = vec![start.to_string()];
    while let Some(n) = todo.pop() {
        if n == goal {
            return true;
        }
        if !seen.insert(n.clone()) {
            continue;
        }
        todo.extend(
            edges
                .iter()
                .filter(|(a, _)| *a == n)
                .map(|(_, b)| b.clone()),
        );
    }
    false
}

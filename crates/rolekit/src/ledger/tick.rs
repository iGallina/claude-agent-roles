//! The ledger part of `tick`: `stopped-no-report` rows (MSG-5) and the overdue alarm (MSG-4).
//! One alarm for each episode: the row remembers that it alarmed.
use super::verbs::{NewMsg, enqueue};
use super::wake::{self, TimingTable};
use super::{Ledger, db};
use crate::clock;
use crate::error::Res;
use crate::leases;
use crate::runner::Agent;
use rusqlite::params;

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

/// W3: a child whose session ended, or whose turn the ledger records as idle or closed, with no
/// `report` of its generation and no open ask, gets one `stopped-no-report` row to its
/// `reply_to_role`. The idempotency key makes a repeat tick insert nothing. More new rows for one
/// owner in one tick than `burst_max` fold into one alarm: the extra rows are recorded `closed`.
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
            ) && !has_open_ask(l, &lease.role_key)?);
        if !ended {
            continue;
        }
        let reported: i64 = l
            .conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE kind = 'report' AND from_role = ?1 AND generation = ?2",
                params![lease.role_key, lease.generation],
                |r| r.get(0),
            )
            .map_err(db)?;
        if reported > 0 {
            continue;
        }
        let key = format!("stopped-no-report:{}:{}", lease.role_key, lease.generation);
        if super::verbs::find_by_idempotency_key(l, &key)?.is_some() {
            continue;
        }
        fresh.push((lease, key));
    }
    let mut sent: std::collections::BTreeMap<String, usize> = Default::default();
    for (lease, key) in &fresh {
        let owner = lease.reply_to_role.clone().unwrap_or_default();
        let n = sent.entry(owner.clone()).or_default();
        *n += 1;
        let over = *n > table.burst_max;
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
                status: if over { "closed" } else { "queued" },
                idempotency_key: Some(key),
                ..NewMsg::default()
            },
        )?;
        if *n == table.burst_max + 1
            && let Some(owner) = lease.reply_to_role.as_deref()
        {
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
                    idempotency_key: Some(&akey),
                    ..NewMsg::default()
                },
            )?;
        }
    }
    Ok(())
}

fn has_open_ask(l: &Ledger, role: &str) -> Res<bool> {
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE kind = 'ask' AND from_role = ?1 AND status IN ('queued','delivered','acked'))",
            [role],
            |r| r.get(0),
        )
        .map_err(db)
}

/// A3: the wait-for graph. An edge runs from an asker to the role it waits on (an open one-way
/// ask), and from the sender of a held row to its holder. A held row on a cycle is the reply the
/// holder waits for, held by the holder's own turn: it is delivered now, with one alarm for the
/// episode (a retry after a failed send raises none).
fn break_cycles(l: &Ledger, table: &TimingTable) -> Res<Vec<String>> {
    let queued = super::deliver::queued_rows(l)?;
    let ok = wake::allowed(l, table, &queued)?;
    let held: Vec<&super::verbs::Msg> = queued.iter().filter(|m| !ok.contains(&m.id)).collect();
    if held.is_empty() {
        return Ok(vec![]);
    }
    let mut edges: Vec<(String, String)> = Vec::new();
    let mut st = l
        .conn
        .prepare(
            "SELECT from_role, to_role FROM messages WHERE kind = 'ask' AND door = 'one-way'
             AND status IN ('queued','delivered','acked') AND to_role IS NOT NULL",
        )
        .map_err(db)?;
    let asks = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(db)?;
    for e in asks {
        edges.push(e.map_err(db)?);
    }
    for m in &held {
        edges.push((
            m.from_role.clone(),
            m.to_role.clone().expect("queued row has a target"),
        ));
    }
    let mut lines = Vec::new();
    let mut release = std::collections::BTreeSet::new();
    for m in &held {
        let (from, to) = (m.from_role.as_str(), m.to_role.as_deref().expect("target"));
        if reaches(&edges, to, from) {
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

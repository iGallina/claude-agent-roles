//! The ledger part of `tick`: `stopped-no-report` rows (MSG-5) and the overdue alarm (MSG-4).
//! One alarm for each episode: the row remembers that it alarmed.
use super::verbs::{NewMsg, enqueue};
use super::{Ledger, db};
use crate::clock;
use crate::error::Res;
use crate::leases;
use crate::runner::Agent;
use rusqlite::params;

/// Returns the alarm lines this tick raised.
pub fn tick(l: &Ledger) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    stopped_no_report(l)?;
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
    Ok(lines)
}

/// A child whose session ended with no `report` of its generation gets one `stopped-no-report`
/// row to its `reply_to_role`. The idempotency key makes a repeat tick insert nothing.
fn stopped_no_report(l: &Ledger) -> Res<()> {
    for lease in leases::active_children(l.conn)? {
        let session = lease
            .holder_session_id
            .as_deref()
            .expect("an active lease has a holder");
        if matches!(l.runner.inspect(session)?, Agent::Live) {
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
                status: "queued",
                idempotency_key: Some(&key),
                ..NewMsg::default()
            },
        )?;
    }
    Ok(())
}

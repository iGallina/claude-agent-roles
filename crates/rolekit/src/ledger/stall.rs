//! The stall rule. An idle child is stalled when its newest order (a `delegate` or an `answer`, by
//! role) has no covering `report` and nothing will move it: no open wait of its own, no row that
//! will wake it, no child of its own that still works, no open chain.
//!
//! "By role" means across one tenure: the generations that rotations link. A role key that was
//! retired or vacated and bound again starts a new tenure and inherits nothing.
use super::wake::{self, Timing, TimingTable};
use super::{Ledger, db};
use crate::clock;
use crate::error::Res;
use crate::leases::Lease;
use rusqlite::{Connection, OptionalExtension, params};

/// The first generation of the tenure that `generation` belongs to.
pub(crate) fn tenure(conn: &Connection, role: &str, generation: i64) -> Res<i64> {
    let mut first = generation;
    while let Some(Some(from)) = conn
        .query_row(
            "SELECT rotated_from FROM leases WHERE role_key = ?1 AND generation = ?2",
            params![role, first],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()
        .map_err(db)?
    {
        first = from;
    }
    Ok(first)
}

/// An order to a child: its row id and the time it first reached the child, once delivered.
pub(crate) type Order = (i64, Option<String>);

/// The newest order of the tenure that started at `first`: queued, or delivered to one of its
/// holders.
pub(crate) fn newest_order(
    conn: &Connection,
    role: &str,
    scope: &str,
    first: i64,
) -> Res<Option<Order>> {
    conn
        .query_row(
            "SELECT m.id, COALESCE(d.first_at, d.at) FROM messages m
             LEFT JOIN message_records d ON d.message_id = m.id AND d.record = 'delivery' AND d.generation >= ?2
             WHERE m.to_role = ?1 AND m.scope = ?3 AND m.kind IN ('delegate','answer')
               AND (m.status = 'queued' OR d.id IS NOT NULL)
             ORDER BY m.id DESC LIMIT 1",
            params![role, first, scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db)
}

/// A `report` of the tenure, not one of the `[watch]` door, that covers the order: newer than the order, and not made before the
/// order first reached the role (a held order arrives after the report of the earlier task).
/// With `or_stopped`, a `stopped-no-report` row of the role covers it too: its owner was told.
pub(crate) fn covered(
    conn: &Connection,
    role: &str,
    first: i64,
    order: Option<&Order>,
    or_stopped: bool,
) -> Res<bool> {
    let (id, arrived) = order.map_or((0, None), |o| (o.0, o.1.as_deref()));
    let other = if or_stopped {
        "stopped-no-report"
    } else {
        "report"
    };
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE kind IN ('report', ?5) AND from_role = ?1
                    AND generation >= ?2 AND id > ?3 AND (?4 IS NULL OR created_at >= ?4)
                    AND (idempotency_key IS NULL OR idempotency_key NOT LIKE 'watch:%'))",
        params![role, first, id, arrived, other],
        |r| r.get(0),
    )
    .map_err(db)
}

/// Something will move this idle child, so it is not stalled.
pub(crate) fn excused(l: &Ledger, table: &TimingTable, lease: &Lease, first: i64) -> Res<bool> {
    Ok(open_wait(l, &lease.role_key, first)?
        || row_on_its_way(l, table, lease)?
        || active_child(l, &lease.role_key)?
        || open_chain(l, &lease.role_key)?
        || wake::waits_on_its_own(l, table, &lease.role_key)?)
}

/// An open `ask`, `blocked`, `decision` or `escalate` of the role. A newer `delegate` or `answer`
/// to the role ends the wait. A newer `report` or `stopped-no-report` to the role ends it too,
/// except for an `ask`: the matter it raised can reach the role that way, with no answer to it.
fn open_wait(l: &Ledger, role: &str, first: i64) -> Res<bool> {
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages m WHERE m.from_role = ?1 AND m.generation >= ?2
                    AND m.kind IN ('ask','blocked','decision','escalate')
                    AND m.status IN ('queued','delivered','acked')
                    AND NOT EXISTS (SELECT 1 FROM messages n WHERE n.to_role = ?1 AND n.id > m.id
                                    AND (n.kind IN ('delegate','answer')
                                         OR (m.kind <> 'ask'
                                             AND n.kind IN ('report','stopped-no-report')))))",
            params![role, first],
            |r| r.get(0),
        )
        .map_err(db)
}

/// A `queued` row of the lease's scope that wakes (not `ride`), or a row delivered after the child
/// went idle, not acked, and younger than `hold_max`.
fn row_on_its_way(l: &Ledger, table: &TimingTable, lease: &Lease) -> Res<bool> {
    let mut st = l
        .conn
        .prepare(
            "SELECT kind FROM messages WHERE to_role = ?1 AND status = 'queued' AND scope = ?2",
        )
        .map_err(db)?;
    let kinds: Vec<String> = st
        .query_map(params![lease.role_key, lease.scope], |r| r.get(0))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    if kinds.iter().any(|k| table.timing(k) != Timing::Ride) {
        return Ok(true);
    }
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages m
                    JOIN message_records d ON d.message_id = m.id AND d.record = 'delivery'
                    JOIN agent_state s ON s.role_key = m.to_role
                    WHERE m.to_role = ?1 AND m.status = 'delivered' AND d.generation = ?2
                      AND d.at >= s.since AND d.at > ?3)",
            params![
                lease.role_key,
                lease.generation,
                clock::rfc3339(l.now - table.hold_max)
            ],
            |r| r.get(0),
        )
        .map_err(db)
}

/// A child of the role that is busy, or that has an order which nothing covers and does not wait
/// itself (a child that waits for an answer is not working).
fn active_child(l: &Ledger, role: &str) -> Res<bool> {
    let mut st = l
        .conn
        .prepare(
            "SELECT role_key, generation, scope FROM leases
             WHERE reply_to_role = ?1 AND state IN ('active','rotating')",
        )
        .map_err(db)?;
    let children: Vec<(String, i64, String)> = st
        .query_map([role], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for (child, generation, scope) in children {
        if wake::recorded(l, &child)?.is_some_and(wake::Busy::is_busy) {
            return Ok(true);
        }
        let first = tenure(l.conn, &child, generation)?;
        if let Some(order) = newest_order(l.conn, &child, &scope, first)?
            && !covered(l.conn, &child, first, Some(&order), true)?
            && !open_wait(l, &child, first)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A chain of the role that is still `open` wakes it when it ends.
fn open_chain(l: &Ledger, role: &str) -> Res<bool> {
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM chains WHERE owner = ?1 AND state = 'open')",
            [role],
            |r| r.get(0),
        )
        .map_err(db)
}

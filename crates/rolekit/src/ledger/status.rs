//! `rolekit status` counters of the ledger (VRB-6).
use super::{Ledger, db};
use crate::error::Res;
use rusqlite::Connection;

#[derive(Debug, PartialEq)]
pub struct Counters {
    pub hops_per_ask: f64,
    pub two_way_reached_owner: i64,
}

/// `hops_per_ask`: for each one-way ask, 1 (ask to `reply_to_role`) plus the `escalate` rows that
/// descend from it; the mean over all one-way asks (0 when there is none).
/// `two_way_reached_owner`: `two-way` asks that have any receiver (code gives them none).
pub fn counters(l: &Ledger) -> Res<Counters> {
    counters_of(l.conn)
}

/// The same counters, read from a store connection alone (for the merged `rolekit status`).
pub fn counters_of(conn: &Connection) -> Res<Counters> {
    let hops: Option<f64> = conn
        .query_row(
            "WITH RECURSIVE tree(root, id, kind) AS (
                 SELECT id, id, kind FROM messages WHERE kind = 'ask' AND door = 'one-way'
                 UNION ALL
                 SELECT tree.root, m.id, m.kind FROM messages m JOIN tree ON m.parent_id = tree.id
             )
             SELECT AVG(h) FROM (
                 SELECT root, 1 + SUM(CASE WHEN id <> root AND kind = 'escalate' THEN 1 ELSE 0 END) AS h FROM tree GROUP BY root
             )",
            [],
            |r| r.get(0),
        )
        .map_err(db)?;
    let two: i64 = conn
        .query_row("SELECT COUNT(*) FROM messages WHERE kind = 'ask' AND door = 'two-way' AND to_role IS NOT NULL", [], |r| r.get(0))
        .map_err(db)?;
    Ok(Counters {
        hops_per_ask: hops.unwrap_or(0.0),
        two_way_reached_owner: two,
    })
}

pub fn lines(l: &Ledger) -> Res<Vec<String>> {
    let c = counters(l)?;
    Ok(vec![
        format!("hops_per_ask {:.1}", c.hops_per_ask),
        format!("two_way_reached_owner {}", c.two_way_reached_owner),
    ])
}

//! `deliver`: queued rows go to the holder of `to_role` at delivery time (LSE-4). A role with no
//! holder keeps its rows and raises one alarm with no payload (MSG-3). A scope mismatch is refused
//! (MSG-6). The delivered text names the row and the payload path, never the payload.
use super::verbs::{MSG_COLS, Msg, msg_row};
use super::{Ledger, addr, db, refuse};
use crate::digest::wire;
use crate::error::Res;
use crate::leases;
use rusqlite::{OptionalExtension, params};

#[derive(Debug, Default)]
pub struct Delivery {
    pub delivered: Vec<i64>,
    /// One line each, no payload text.
    pub alarms: Vec<String>,
    /// Refusals (exit `2`); the rows stay `queued`.
    pub refused: Vec<String>,
    /// Adapter failures (exit `1`, GEN-3): the rows stay `queued` and the next `deliver` retries.
    pub failed: Vec<String>,
}

/// Rows to deliver: every `queued` row, and each `delivered` row that nobody acked whose holder
/// changed since (F-31): the new holder gets it once; the delivery record moves to the new
/// generation, so a repeat `deliver` finds nothing to do.
fn candidates(l: &Ledger) -> Res<Vec<Msg>> {
    let mut st = l
        .conn
        .prepare(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE to_role IS NOT NULL AND (status = 'queued' OR status = 'delivered') ORDER BY id"
        ))
        .map_err(db)?;
    st.query_map([], msg_row)
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)
}

/// The rows still `queued`: the ones a timing rule can hold.
pub(crate) fn queued_rows(l: &Ledger) -> Res<Vec<Msg>> {
    Ok(sendable(l, candidates(l)?)?
        .into_iter()
        .filter(|m| m.status == "queued")
        .collect())
}

/// The rows a pass would really send: a holder of the same scope that has not got the row yet. Only
/// these may wake a holder, or take `ride` rows with them.
fn sendable(l: &Ledger, rows: Vec<Msg>) -> Res<Vec<Msg>> {
    let mut out = Vec::new();
    for m in rows {
        let to = m.to_role.as_deref().expect("query filtered");
        let Some(lease) = leases::active(l.conn, to)? else {
            continue;
        };
        if lease.scope != m.scope
            || (m.status == "delivered"
                && delivered_to_generation(l, m.id)? == Some(lease.generation))
        {
            continue;
        }
        out.push(m);
    }
    Ok(out)
}

/// The delivery id: stable for one row and one holder generation. A restart after a crash sends
/// the same text, so an adapter that keeps the id drops the repeat (MSG-2).
pub(crate) fn delivery_id(id: i64, generation: i64) -> String {
    format!("{id}-g{generation}")
}

/// The text of `rolekit deliver` for one row: the one copy, shared with cold rotation.
pub(crate) fn text(
    id: i64,
    kind: &str,
    from_role: &str,
    payload_path: Option<&str>,
    generation: i64,
) -> String {
    let mut t = format!(
        "rolekit row {id} delivery={} kind={kind} from={from_role}",
        delivery_id(id, generation),
    );
    if let Some(p) = payload_path {
        t.push_str(&format!(" payload={p}"));
    }
    if kind == "ask" {
        t.push_str(&format!(
            " reply: rolekit answer --id {id} --payload <PATH>"
        ));
    }
    t.push_str(&format!(" then: rolekit ack --id {id}"));
    t
}

/// MSG-1: a session that starts with the row as its prompt (`delegate`) has the row: the delivery
/// record and `delivered`, in the transaction of the caller.
pub(crate) fn started_with(l: &Ledger, m: &Msg, lease: &leases::Lease) -> Res<()> {
    l.conn
        .execute(
            "INSERT INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'delivery',?2,?3,?4,?5)",
            params![m.id, lease.role_key, lease.generation, lease.scope, l.now_text()],
        )
        .map_err(db)?;
    l.conn
        .execute(
            "UPDATE messages SET status = 'delivered' WHERE id = ?1 AND status = 'queued'",
            [m.id],
        )
        .map_err(db)?;
    l.events.record(
        "delivered",
        &m.scope,
        &format!("row {} to {}", m.id, lease.role_key),
    );
    Ok(())
}

/// The generation of the holder that already got a `delivered` row.
fn delivered_to_generation(l: &Ledger, id: i64) -> Res<Option<i64>> {
    l.conn
        .query_row(
            "SELECT generation FROM message_records WHERE message_id = ?1 AND record = 'delivery'",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)
}

/// Delivery with no timing rules: every candidate goes out (the v0.1 behaviour).
pub fn deliver(l: &Ledger) -> Res<Delivery> {
    run(l, None)
}

/// Delivery under the timing table and the busy hold (R1 steps 2 and 3): a row goes out when its
/// kind wakes and the holder's turn is not running, rides with a row that wakes, or passes as an
/// awaited reply (A1).
pub fn deliver_with(l: &Ledger, table: &super::wake::TimingTable) -> Res<Delivery> {
    run(l, Some(table))
}

/// Delivery of exactly these rows, whatever the table and the busy hold say (A3 breaks a cycle).
pub fn deliver_only(l: &Ledger, ids: &std::collections::BTreeSet<i64>) -> Res<Delivery> {
    let rows = candidates(l)?
        .into_iter()
        .filter(|m| ids.contains(&m.id))
        .collect();
    run_set(l, rows, None, None)
}

fn run(l: &Ledger, table: Option<&super::wake::TimingTable>) -> Res<Delivery> {
    // The rows of the digest role are its job's; a config that does not load strands none.
    let (digest, bad_digest) = wire::role_or_alarm(l.conn);
    let digest = digest.as_deref();
    let Some(t) = table else {
        let mut out = run_set(l, candidates(l)?, None, digest)?;
        out.alarms.extend(bad_digest);
        return Ok(out);
    };
    let rows = sendable(l, candidates(l)?)?;
    let mut own = Vec::new();
    for m in &rows {
        if !wire::takes(l.conn, digest, m)? {
            own.push(m.clone());
        }
    }
    let ok = super::wake::allowed(l, t, &own)?;
    // A4: a row waits for a holder that has been busy past the ceiling: one alarm for the stretch.
    let mut ceiling = Vec::new();
    for m in rows.iter().filter(|m| m.status == "queued") {
        let to = m.to_role.as_deref().expect("query filtered");
        if super::wake::ceiling_alarm(l, t, to)? {
            ceiling.push(format!("ALARM hold-ceiling {to}"));
            l.events
                .record("alarm_raised", &m.scope, &format!("hold-ceiling {to}"));
        }
    }
    let mut out = run_set(l, candidates(l)?, Some(ok), digest)?;
    out.alarms.extend(ceiling);
    out.alarms.extend(bad_digest);
    Ok(out)
}

/// One pass over `rows`; `ok`, when given, is the set of ids the timing rules let out.
fn run_set(
    l: &Ledger,
    rows: Vec<Msg>,
    ok: Option<std::collections::BTreeSet<i64>>,
    digest: Option<&str>,
) -> Res<Delivery> {
    let mut out = Delivery::default();
    for m in rows {
        let to = m.to_role.clone().expect("query filtered");
        // A `chain` address is no session: the chain's own tick reads its rows.
        if addr::role_type(&to) == "chain" {
            continue;
        }
        let lease = leases::active(l.conn, &to)?;
        let Some(lease) = lease else {
            // MSG-3: one alarm for each vacancy of a role, not one for each held row. The flag of a
            // row is read while the row is `queued`: a delivered row ends the vacancy of its role.
            if m.status == "queued" {
                let flagged: bool = l
                    .conn
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM messages WHERE to_role = ?1 AND status = 'queued' AND held_alarm_at IS NOT NULL)",
                        [&to],
                        |r| r.get(0),
                    )
                    .map_err(db)?;
                l.conn
                    .execute(
                        "UPDATE messages SET held_alarm_at = ?2 WHERE id = ?1 AND held_alarm_at IS NULL",
                        params![m.id, l.now_text()],
                    )
                    .map_err(db)?;
                if !flagged {
                    out.alarms.push(format!("ALARM no-holder {to}"));
                    l.events
                        .record("alarm_raised", &m.scope, &format!("no-holder {to}"));
                }
            }
            continue;
        };
        if m.status == "delivered" && delivered_to_generation(l, m.id)? == Some(lease.generation) {
            continue;
        }
        if lease.scope != m.scope {
            let f = refuse(
                "MSG-6",
                format!(
                    "row {} has scope {:?}, the lease of {to} has scope {:?}",
                    m.id, m.scope, lease.scope
                ),
            );
            l.events.record("refused", &m.scope, &f.msg);
            out.refused.push(f.msg);
            continue;
        }
        if ok.as_ref().is_some_and(|ids| !ids.contains(&m.id)) || wire::takes(l.conn, digest, &m)? {
            continue;
        }
        // Test-only fault (LSE-4): a retire between the lease read and the claim.
        if crate::clock::sandbox_env("ROLEKIT_FAULT_RETIRE_BEFORE_CLAIM")
            .is_some_and(|v| v == to.as_str())
        {
            leases::retire(l.conn, &to, &l.now_text())?;
        }
        let lease_generation = lease.generation;
        // MSG-2: claim the row under the write lock, send, then commit. A second `deliver` waits for
        // the lock and finds the row delivered; a crash before the commit rolls back and the
        // restart sends the same delivery id.
        l.conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
        let step = (|| -> Res<bool> {
            // LSE-4: the holder is read again under the lock; a retire or a rebind since the first
            // read means this pass sends nothing, and the next `deliver` finds the new holder.
            let Some(lease) = leases::active(l.conn, &to)? else {
                return Ok(false);
            };
            if lease.generation != lease_generation {
                return Ok(false);
            }
            let session = lease
                .holder_session_id
                .as_deref()
                .expect("an active lease has a holder");
            let again = get_status(l, m.id)?;
            let fresh = match again.as_str() {
                "queued" => true,
                "delivered" => delivered_to_generation(l, m.id)? != Some(lease.generation),
                _ => false,
            };
            if !fresh {
                return Ok(false);
            }
            if let Err(e) = l.runner.send_with_id(
                session,
                &text(
                    m.id,
                    &m.kind,
                    &m.from_role,
                    m.payload_path.as_deref(),
                    lease.generation,
                ),
                &delivery_id(m.id, lease.generation),
            ) {
                out.failed
                    .push(format!("row {}: adapter send failed: {}", m.id, e.msg));
                return Ok(false);
            }
            // Test-only fault (MSG-2): a crash after the adapter send, before the delivery commit.
            if crate::clock::sandbox_env("ROLEKIT_FAULT_BEFORE_DELIVERY_COMMIT").is_some() {
                eprintln!("rolekit: injected fault before the delivery commit");
                std::process::exit(70);
            }
            l.conn
                .execute(
                    "INSERT INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'delivery',?2,?3,?4,?5)
                     ON CONFLICT(message_id, record) DO UPDATE SET role_key = excluded.role_key, generation = excluded.generation, at = excluded.at,
                       first_at = COALESCE(message_records.first_at, message_records.at)",
                    params![m.id, to, lease.generation, lease.scope, l.now_text()],
                )
                .map_err(db)?;
            l.conn
                .execute("UPDATE messages SET status = 'delivered' WHERE id = ?1 AND status IN ('queued','delivered')", [m.id])
                .map_err(db)?;
            l.events
                .record("delivered", &m.scope, &format!("row {} to {to}", m.id));
            Ok(true)
        })();
        match step {
            Ok(true) => {
                l.conn.execute_batch("COMMIT").map_err(db)?;
                out.delivered.push(m.id);
            }
            Ok(false) => {
                l.conn.execute_batch("ROLLBACK").map_err(db)?;
            }
            Err(e) => {
                let _ = l.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
    }
    Ok(out)
}

fn get_status(l: &Ledger, id: i64) -> Res<String> {
    l.conn
        .query_row("SELECT status FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .map_err(db)
}

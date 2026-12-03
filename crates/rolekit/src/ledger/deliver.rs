//! `deliver`: queued rows go to the holder of `to_role` at delivery time (LSE-4). A role with no
//! holder keeps its rows and raises one alarm with no payload (MSG-3). A scope mismatch is refused
//! (MSG-6). The delivered text names the row and the payload path, never the payload.
use super::verbs::{MSG_COLS, Msg, msg_row};
use super::{Ledger, db, refuse};
use crate::error::Res;
use crate::leases;
use rusqlite::params;

#[derive(Debug, Default)]
pub struct Delivery {
    pub delivered: Vec<i64>,
    /// One line each, no payload text.
    pub alarms: Vec<String>,
    /// Refusals (exit `2`) and adapter failures; the rows stay `queued`.
    pub refused: Vec<String>,
}

fn queued(l: &Ledger) -> Res<Vec<Msg>> {
    let mut st = l
        .conn
        .prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE status = 'queued' AND to_role IS NOT NULL ORDER BY id"))
        .map_err(db)?;
    st.query_map([], msg_row)
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)
}

fn text(m: &Msg) -> String {
    let mut t = format!("rolekit row {} kind={} from={}", m.id, m.kind, m.from_role);
    if let Some(p) = &m.payload_path {
        t.push_str(&format!(" payload={p}"));
    }
    if m.kind == "ask" {
        t.push_str(&format!(
            " reply: rolekit answer --id {} --payload <PATH>",
            m.id
        ));
    }
    t.push_str(&format!(" then: rolekit ack --id {}", m.id));
    t
}

pub fn deliver(l: &Ledger) -> Res<Delivery> {
    let mut out = Delivery::default();
    for m in queued(l)? {
        let to = m.to_role.clone().expect("query filtered");
        let Some(lease) = leases::active(l.conn, &to)? else {
            let first = l
                .conn
                .execute("UPDATE messages SET held_alarm_at = ?2 WHERE id = ?1 AND held_alarm_at IS NULL", params![m.id, l.now_text()])
                .map_err(db)?;
            if first > 0 {
                out.alarms.push(format!("ALARM no-holder {to}"));
                l.events
                    .record("alarm_raised", &m.scope, &format!("no-holder {to}"));
            }
            continue;
        };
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
        let session = lease
            .holder_session_id
            .as_deref()
            .expect("an active lease has a holder");
        if let Err(e) = l.runner.send(session, &text(&m)) {
            out.refused
                .push(format!("row {}: adapter send failed: {}", m.id, e.msg));
            continue;
        }
        // Test-only fault (MSG-2): a crash after the adapter send, before the delivery commit.
        // The restart sends the same text again; the adapter drops a text it already holds.
        if std::env::var_os("ROLEKIT_FAULT_BEFORE_DELIVERY_COMMIT").is_some() {
            eprintln!("rolekit: injected fault before the delivery commit");
            std::process::exit(70);
        }
        l.conn
            .execute_batch("BEGIN IMMEDIATE")
            .and_then(|_| {
                l.conn.execute(
                    "INSERT OR IGNORE INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'delivery',?2,?3,?4,?5)",
                    params![m.id, to, lease.generation, lease.scope, l.now_text()],
                )?;
                l.conn.execute("UPDATE messages SET status = 'delivered' WHERE id = ?1 AND status = 'queued'", [m.id])?;
                l.conn.execute_batch("COMMIT")
            })
            .map_err(db)?;
        out.delivered.push(m.id);
    }
    Ok(out)
}

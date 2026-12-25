//! The rolekit side of the ingest bridge: one message of the inbox (kind, task, result) becomes
//! one ledger row. The inbox script's side is not here. Code reads the three fields and the lease
//! of the sender, never the text of a payload (GEN-7).
use super::verbs::{Msg, NewMsg, enqueue};
use super::wake::KINDS;
use super::{Ledger, parent_of, refuse};
use crate::error::Res;
use crate::leases;

/// One inbox message. `to_role` defaults to the owner of the sender: the `reply_to_role` of its
/// lease, else its roster parent.
pub struct Ingest<'a> {
    pub from_role: &'a str,
    pub to_role: Option<&'a str>,
    pub kind: &'a str,
    pub task: Option<&'a str>,
    /// A short result word: a report state (`DONE`, `BLOCKED`, `PARTIAL`) or a verdict.
    pub result: Option<&'a str>,
    pub payload: Option<&'a str>,
    /// The id of the inbox message: a repeat with the same id returns the first row.
    pub key: Option<&'a str>,
}

pub fn ingest(l: &Ledger, m: Ingest) -> Res<Msg> {
    if !KINDS.contains(&m.kind) {
        return Err(refuse(
            "VRB-1",
            format!(
                "kind {:?} is not one of {}. Valid: rolekit ingest --kind report",
                m.kind,
                KINDS.join(", ")
            ),
        ));
    }
    let Some(lease) = leases::active(l.conn, m.from_role)? else {
        return Err(refuse(
            "KEY-5",
            format!("{} holds no lease: nothing to ingest from it", m.from_role),
        ));
    };
    let to = match m.to_role {
        Some(t) => Some(t.to_string()),
        None => match lease.reply_to_role.clone() {
            Some(r) => Some(r),
            None => parent_of(l, m.from_role)?,
        },
    };
    let Some(to) = to else {
        return Err(refuse(
            "VRB-1",
            format!(
                "{} has no owner and the message names no target",
                m.from_role
            ),
        ));
    };
    if let Some(p) = m.payload
        && !std::path::Path::new(p).is_file()
    {
        return Err(refuse(
            "VRB-1",
            format!("payload file {p:?} does not exist"),
        ));
    }
    let report_state = (m.kind == "report")
        .then_some(m.result)
        .flatten()
        .filter(|r| ["DONE", "BLOCKED", "PARTIAL"].contains(r));
    let skey = m.key.map(|k| format!("ingest:{}:{k}", m.from_role));
    enqueue(
        l,
        NewMsg {
            kind: m.kind,
            from_role: &lease.role_key,
            to_role: Some(&to),
            reply_to_role: lease.reply_to_role.as_deref(),
            spawned_by_role: lease.spawned_by_role.as_deref(),
            scope: &lease.scope,
            generation: lease.generation,
            status: "queued",
            payload_path: m.payload,
            report_state,
            task: m.task,
            verdict: m.result,
            idempotency_key: skey.as_deref(),
            ..NewMsg::default()
        },
    )
}

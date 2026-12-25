//! The rolekit side of the ingest bridge: one message of the inbox (kind, task, result) becomes
//! one ledger row. The inbox script's side is not here. Code reads the three fields and the lease
//! of the sender, never the text of a payload (GEN-7).
use super::verbs::{Msg, NewMsg, enqueue, find_by_idempotency_key};
use super::wake::KINDS;
use super::{Ledger, addr, parent_of, refuse};
use crate::error::Res;
use crate::leases;

/// The kinds only a verb or `tick` writes.
const NO_WAY_IN: [&str; 4] = ["ask", "answer", "delegate", "stopped-no-report"];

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
    /// The lease generation of the session that wrote the message. The bridge is asynchronous:
    /// with none, the row takes the active lease of the role, else its newest one.
    pub generation: Option<i64>,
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
    // These rows need a link or a door that an inbox message has no field for: a verb writes them.
    if NO_WAY_IN.contains(&m.kind) {
        return Err(refuse(
            "VRB-1",
            format!(
                "ingest takes no {} row. Valid: rolekit ingest --kind report",
                m.kind
            ),
        ));
    }
    let report_state = m
        .result
        .filter(|r| m.kind == "report" && ["DONE", "BLOCKED", "PARTIAL"].contains(r));
    if m.kind == "report" && report_state.is_none() {
        return Err(refuse(
            "VRB-1",
            "a report needs --result DONE, BLOCKED or PARTIAL. Valid: rolekit ingest --kind report --result DONE",
        ));
    }
    if m.key == Some("") {
        return Err(refuse("VRB-1", "an empty --key names no message"));
    }
    if let Some(t) = m.to_role {
        addr::parse(t)?;
        if !l.roster.has_type(addr::role_type(t)) {
            return Err(refuse(
                "KEY-4",
                format!("role type {:?} is not in the roster", addr::role_type(t)),
            ));
        }
    }
    let skey = m.key.map(|k| format!("ingest:{}:{k}", m.from_role));
    // A repeat returns the first row, whatever happened to the lease of the sender since.
    if let Some(k) = &skey
        && let Some(first) = find_by_idempotency_key(l, k)?
    {
        return Ok(first);
    }
    // The bridge is late: the session may be gone, or the role may have a new holder.
    let lease = match m.generation {
        Some(g) => leases::at(l.conn, m.from_role, g)?,
        None => match leases::active(l.conn, m.from_role)? {
            Some(x) => Some(x),
            None => leases::latest(l.conn, m.from_role)?,
        },
    };
    let Some(lease) = lease else {
        return Err(refuse(
            "KEY-5",
            format!(
                "{} holds no such lease: nothing to ingest from it",
                m.from_role
            ),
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

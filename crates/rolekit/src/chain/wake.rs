//! The one row that wakes the owner of a chain.
use super::probe::Raw;
use super::{Kind, Spec, chain_role};
use crate::error::Res;
use crate::ledger::verbs::{NewMsg, enqueue};
use crate::ledger::{Ledger, db};
use rusqlite::params;
use std::path::PathBuf;

/// What the owner reads when the chain wakes them.
#[derive(Debug, Default)]
pub(super) struct Wake {
    pub kind: &'static str,
    pub why: &'static str,
    pub detail: String,
    pub verdict: Option<&'static str>,
    pub report_state: Option<&'static str>,
    pub child: Raw,
    /// The step the wake is about: its kind and the role key of its child.
    pub step: Option<(Kind, String)>,
}

impl Wake {
    pub fn new(kind: &'static str, why: &'static str) -> Wake {
        Wake {
            kind,
            why,
            ..Wake::default()
        }
    }
}

/// Who is woken: read from the columns of the chain, so it needs no spec.
pub(super) struct Target<'a> {
    pub id: &'a str,
    pub owner: &'a str,
    pub scope: &'a str,
    /// Where the report file goes; `None`: the row carries no file.
    pub file: Option<PathBuf>,
}

/// Writes the wake row and takes the chain out of `open`, so a later tick finds nothing to wake
/// (no silent retry, W7). The caller holds the write transaction.
pub(super) fn wake_owner(l: &Ledger, t: &Target, w: Wake) -> Res<String> {
    let mut text = format!("chain: {}\nreason: {}\n", t.id, w.why);
    if let Some((kind, child)) = &w.step {
        text.push_str(&format!("step: {}\nchild: {child}\n", kind.as_str()));
    }
    if let Some(row) = w.child.row {
        text.push_str(&format!("row: {row}\n"));
    }
    if w.report_state != Some("DONE") {
        // A woken chain reads nothing more: a late report of the child stays unread.
        text.push_str(&format!("stop: rolekit chain cancel --id {}\n", t.id));
    }
    if let Some(v) = w.verdict {
        text.push_str(&format!("verdict: {v}\n"));
    }
    if let Some(p) = &w.child.payload_path {
        text.push_str(&format!("child payload: {p}\n"));
    }
    if !w.detail.is_empty() {
        text.push_str(&format!("detail: {}\n", w.detail));
    }
    // A file that cannot be written must not keep the owner asleep.
    let payload = t.file.as_ref().and_then(|file| {
        std::fs::write(file, text)
            .ok()
            .map(|()| file.to_string_lossy().into_owned())
    });
    enqueue(
        l,
        NewMsg {
            kind: w.kind,
            from_role: &chain_role(t.id),
            to_role: Some(t.owner),
            reply_to_role: Some(t.owner),
            scope: t.scope,
            generation: 1,
            status: "queued",
            task: Some(t.id),
            verdict: w.verdict,
            report_state: w.report_state,
            payload_path: payload.as_deref(),
            parent_id: w.child.row,
            idempotency_key: Some(&format!("chain:{}:wake", t.id)),
            ..NewMsg::default()
        },
    )?;
    let state = if w.report_state == Some("DONE") {
        "done"
    } else {
        "woken"
    };
    l.conn
        .execute(
            "UPDATE chains SET state = ?2 WHERE id = ?1",
            params![t.id, state],
        )
        .map_err(db)?;
    l.events.record(
        "alarm_raised",
        t.scope,
        &format!("chain {} {}", t.id, w.why),
    );
    Ok(format!("CHAIN {} {}", t.id, w.why))
}

/// A child that could not be stopped, of a chain or step that had already ended: the wake of the
/// chain may be written or the chain cancelled, so this row has its own key and moves no state.
/// The caller holds the write transaction.
pub(super) fn tell_of_orphan(l: &Ledger, s: &Spec, session: &str, left: &str) -> Res<()> {
    let file = super::open::side_file(s, "orphan");
    let text = format!("chain: {}\nreason: orphan-child\ndetail: {left}\n", s.id);
    let payload = std::fs::write(&file, text)
        .ok()
        .map(|()| file.to_string_lossy().into_owned());
    enqueue(
        l,
        NewMsg {
            kind: "alarm",
            from_role: &chain_role(&s.id),
            to_role: Some(&s.owner),
            reply_to_role: Some(&s.owner),
            scope: &s.scope,
            generation: 1,
            status: "queued",
            task: Some(&s.id),
            payload_path: payload.as_deref(),
            idempotency_key: Some(&format!("chain:{}:orphan:{session}", s.id)),
            ..NewMsg::default()
        },
    )?;
    Ok(())
}

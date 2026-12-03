//! Cold rotation: the new holder starts from the ledger, the role state file and the origin.
//! No call reaches the old holder (`LIF-2`). A note is read, never awaited (`LIF-3`).
use super::model::*;
use super::observe::{DoneWhen, NoteSource, Observer, RoleState};
use crate::error::Res;
use crate::runner::Runner;

/// Longest note a cold start takes, in bytes.
pub const NOTE_MAX: usize = 2048;

/// Everything a lifecycle step reads or calls. Borrowed, so each caller builds its own.
pub struct Deps<'a> {
    pub leases: &'a dyn LeaseStore,
    pub msgs: &'a dyn MessageStore,
    pub runner: &'a dyn Runner,
    pub obs: &'a dyn Observer,
    pub notes: &'a dyn NoteSource,
    pub state: &'a dyn RoleState,
    pub done: &'a dyn DoneWhen,
}

pub(super) fn truncate(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The first text a new holder receives: state file, open rows with their origin, one note.
pub fn brief(role: &Lease, state: Option<&str>, open: &[Message], note: Option<&str>) -> String {
    let mut t = format!(
        "COLD START {} generation {} scope {}\n",
        role.role_key, role.generation, role.scope
    );
    match state {
        Some(s) => t.push_str(&format!("STATE FILE\n{s}\n")),
        None => t.push_str("STATE FILE none\n"),
    }
    for m in open {
        t.push_str(&format!(
            "OPEN {} {} from {} payload {}\n",
            m.id, m.kind, m.from_role, m.payload_path
        ));
        if let Some(o) = &m.origin {
            t.push_str(&format!("ORIGIN {}\n", o));
        }
    }
    if let Some(n) = note {
        t.push_str(&format!("NOTE\n{}\n", truncate(n, NOTE_MAX)));
    }
    t
}

/// Rotate `role_key` from `generation`. `healthy` allows the old holder's note; a holder that
/// cannot take a turn leaves none. The old session is archived after the new lease is active.
pub fn rotate_cold(d: &Deps, role_key: &str, generation: u64, healthy: bool) -> Res<Lease> {
    let old = d.leases.begin_rotation(role_key, generation)?;
    let note = if healthy {
        d.notes.note(role_key, old.generation)
    } else {
        None
    };
    let labels = vec![
        format!("role={role_key}"),
        format!(
            "spawned_by_role={}",
            old.spawned_by_role.clone().unwrap_or_default()
        ),
        format!("scope={}", old.scope),
    ];
    let session = match d.runner.spawn(&labels) {
        Ok(s) => s,
        Err(e) => {
            d.leases.abort_rotation(role_key);
            return Err(e);
        }
    };
    let new = d.leases.finish_rotation(role_key, &session)?;
    let open = d.msgs.open_for(role_key);
    d.runner.send(
        &session,
        &brief(
            &new,
            d.state.read(role_key).as_deref(),
            &open,
            note.as_deref(),
        ),
    )?;
    for m in &open {
        d.runner.send(
            &session,
            &format!("ROW {} {} from {}", m.id, m.kind, m.from_role),
        )?;
        d.msgs.mark_delivered(m.id);
    }
    // The old session is archived, never sent to. A failed archive does not undo the rotation.
    let _ = d.runner.archive(&old.holder_session_id);
    Ok(new)
}

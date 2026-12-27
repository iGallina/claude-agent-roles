//! Cold rotation: the new holder starts from the ledger, the role state file and the origin.
//! No call reaches the old holder (`LIF-2`). A note is read, never awaited (`LIF-3`).
use super::model::*;
use super::observe::{DoneWhen, NoteSource, Observer, RoleState};
use crate::error::Res;
use crate::runner::Runner;
use crate::runner::still_live;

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

/// MSG-6: the open rows of the lease's own scope; a row of another scope stays with its queue.
fn open_rows(d: &Deps, lease: &Lease) -> Vec<Message> {
    d.msgs
        .open_for(&lease.role_key)
        .into_iter()
        .filter(|m| m.scope == lease.scope && !d.msgs.of_the_digest(m))
        .collect()
}

/// The text of `rolekit deliver` for one row: `ledger::deliver::text`, the one copy.
pub fn deliver_text(m: &Message, generation: u64) -> String {
    crate::ledger::deliver::text(
        m.id as i64,
        &m.kind,
        &m.from_role,
        (!m.payload_path.is_empty()).then_some(m.payload_path.as_str()),
        generation as i64,
    )
}

fn delivery_id(m: &Message, generation: u64) -> String {
    crate::ledger::deliver::delivery_id(m.id as i64, generation as i64)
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
    // A label with no value is not set: `spawned_by_role=` would read as a parent named "".
    let mut labels = vec![format!("role={role_key}")];
    if let Some(p) = old.spawned_by_role.as_deref().filter(|p| !p.is_empty()) {
        labels.push(format!("spawned_by_role={p}"));
    }
    labels.push(format!("scope={}", old.scope));
    labels.extend(d.state.pool_labels(role_key));
    // F-63a: the new holder starts with the spec of its role and the cold-start text as prompt.
    let next = Lease {
        generation: old.generation + 1,
        ..old.clone()
    };
    let open = open_rows(d, &next);
    let prompt = brief(
        &next,
        d.state.read(role_key).as_deref(),
        &open,
        note.as_deref(),
    );
    let spec = crate::adapters::SpawnSpec {
        role: role_key.to_string(),
        labels,
        prompt_path: d.state.write_prompt(role_key, next.generation, &prompt),
        ..d.state.spawn_spec(role_key)
    };
    let session = match d.runner.spawn_spec(&spec) {
        Ok(s) => s,
        Err(e) => {
            d.leases.abort_rotation(role_key);
            return Err(e);
        }
    };
    complete(d, &old, &session, note.as_deref())
}

/// The line for an old holder that could not be archived. No force: its turn is not ours to cut.
pub(crate) fn archive_old(runner: &dyn Runner, session: &str) -> Option<String> {
    still_live(session, runner.archive(session))
}

fn report(line: Option<String>) {
    if let Some(line) = line {
        eprintln!("rolekit: rotate: {line}");
    }
}

/// The part of a rotation after the new session exists: bind it, brief it, deliver the open
/// rows of the same scope, archive the old holder. A failure after `finish_rotation` does not
/// undo the new lease: the old holder is still archived, a failed send leaves the row open for
/// `deliver`, and a failed brief archives the new session so the next `tick` raises the alarm.
fn complete(d: &Deps, old: &Lease, session: &str, note: Option<&str>) -> Res<Lease> {
    let role_key = old.role_key.as_str();
    // Claimed before the new lease is active, so that no `deliver` sends these rows meanwhile.
    let generation = old.generation + 1;
    let next = Lease {
        generation,
        ..old.clone()
    };
    let ids: Vec<u64> = open_rows(d, &next).iter().map(|m| m.id).collect();
    let _held = d.msgs.hold_rows(role_key, generation, &ids)?;
    let new = match d.leases.finish_rotation(role_key, session) {
        Ok(n) => n,
        Err(e) => {
            report(still_live(session, d.runner.discard(session)));
            d.leases.abort_rotation(role_key);
            return Err(e);
        }
    };
    let open = open_rows(d, &new);
    let sent = d.runner.send(
        session,
        &brief(&new, d.state.read(role_key).as_deref(), &open, note),
    );
    if let Err(e) = sent {
        report(still_live(session, d.runner.discard(session)));
        report(archive_old(d.runner, &old.holder_session_id));
        return Err(e);
    }
    for m in &open {
        // MSG-2: the text and the delivery id of `deliver`, so a later `deliver` repeats nothing.
        let (text, id) = (
            deliver_text(m, new.generation),
            delivery_id(m, new.generation),
        );
        match d.runner.send_with_id(session, &text, &id) {
            Ok(()) => d.msgs.mark_delivered(m, &new),
            Err(e) => eprintln!("rolekit: rotate: row {} not delivered: {e}", m.id),
        }
    }
    // The old session is archived, never sent to. A failed archive does not undo the rotation.
    report(archive_old(d.runner, &old.holder_session_id));
    Ok(new)
}

/// A rotation that a crash left in `rotating` (`LIF-4`). A live session that carries the role
/// label and is not the old holder becomes the new holder; with none, the old holder stays.
/// Returns the line for stdout.
pub fn recover(d: &Deps, old: &Lease) -> Res<String> {
    let key = old.role_key.as_str();
    let found = d
        .runner
        .list(&[format!("role={key}")])?
        .into_iter()
        .find(|s| *s != old.holder_session_id);
    match found {
        Some(session) => {
            let new = complete(d, old, &session, None)?;
            Ok(format!(
                "RECOVERED {key} generation {} (rotation finished)",
                new.generation
            ))
        }
        None => {
            d.leases.abort_rotation(key);
            Ok(format!(
                "RECOVERED {key} generation {} (rotation aborted)",
                old.generation
            ))
        }
    }
}

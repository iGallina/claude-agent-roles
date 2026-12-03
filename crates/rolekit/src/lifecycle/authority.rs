//! Who may rotate, archive and acknowledge (`LIF-1`, `LSE-3`).
use super::archive::archive_role;
use super::model::*;
use super::rotate::{Deps, rotate_cold};
use crate::error::Res;

pub const SESSION_VAR: &str = "ROLEKIT_SESSION";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Operator,
    Session(String),
}

impl Caller {
    /// `ROLEKIT_SESSION` set and non-empty is a session; anything else is the operator (`GEN-6`).
    pub fn from_env() -> Caller {
        match std::env::var(SESSION_VAR) {
            Ok(s) if !s.is_empty() => Caller::Session(s),
            _ => Caller::Operator,
        }
    }
}

/// SPEC grammar: `role-type *("+" segment)`, lowercase `a-z0-9-` labels, no `--`, 1 to 32 bytes each, 128 in all.
pub fn valid_role_key(s: &str) -> bool {
    let label = |l: &str| {
        (1..=32).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
            && !l.contains("--")
    };
    s.len() <= 128 && s.split('+').all(label)
}

fn operator_only(caller: &Caller, verb: &str, role_key: &str) -> Res<()> {
    if !valid_role_key(role_key) {
        return refuse(
            "KEY-1",
            &format!("{role_key:?} is not a role key"),
            "lowercase labels joined by +",
        );
    }
    match caller {
        Caller::Operator => Ok(()),
        Caller::Session(_) => refuse(
            "LIF-1",
            &format!("{verb} with {SESSION_VAR} set"),
            &format!("unset {SESSION_VAR}, run rolekit {verb} --role {role_key} as operator"),
        ),
    }
}

/// Operator `rotate --role <key>`: cold rotation of the holder as it is now.
pub fn rotate_cmd(d: &Deps, caller: &Caller, role_key: &str) -> Res<Lease> {
    operator_only(caller, "rotate", role_key)?;
    let Some(cur) = d
        .leases
        .current(role_key)
        .filter(|l| l.state == LeaseState::Active)
    else {
        return refuse(
            "LSE-3",
            &format!("{role_key} has no active lease"),
            "rolekit status",
        );
    };
    let healthy = d
        .obs
        .observe(&cur.holder_session_id)
        .map(|o| o.can_take_turn)
        .unwrap_or(false);
    rotate_cold(d, role_key, cur.generation, healthy)
}

/// Operator `archive --role <key>`.
pub fn archive_cmd(
    d: &Deps,
    caller: &Caller,
    role_key: &str,
    out: &mut dyn FnMut(&str),
) -> Res<Lease> {
    operator_only(caller, "archive", role_key)?;
    archive_role(d, role_key, out)
}

/// Session `ack --id <ID>`. A caller whose lease is not the current `active` generation is refused (`LSE-3`).
pub fn ack_cmd(d: &Deps, caller: &Caller, id: u64) -> Res<Message> {
    let Caller::Session(sid) = caller else {
        return refuse(
            "VRB-4",
            "ack needs a session caller",
            "rolekit ack --id <ID> with ROLEKIT_SESSION set",
        );
    };
    let Some(mine) = d.leases.find_by_session(sid) else {
        return refuse("LSE-3", "the caller holds no lease", "rolekit pending");
    };
    let current = d.leases.current(&mine.role_key);
    if mine.state != LeaseState::Active || current.map(|c| c.generation) != Some(mine.generation) {
        return refuse(
            "LSE-3",
            &format!(
                "generation {} of {} is stale",
                mine.generation, mine.role_key
            ),
            "rolekit pending",
        );
    }
    match d.msgs.get(id) {
        Some(m) if m.to_role == mine.role_key => {
            d.msgs.ack(id);
            Ok(d.msgs.get(id).expect("row exists"))
        }
        _ => refuse(
            "LSE-3",
            &format!("row {id} is not addressed to {}", mine.role_key),
            "rolekit pending",
        ),
    }
}

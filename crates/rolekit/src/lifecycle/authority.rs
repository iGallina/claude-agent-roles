//! Who may rotate, archive and acknowledge (`LIF-1`, `LSE-3`).
use super::archive::archive_role;
use super::model::*;
use super::rotate::{Deps, rotate_cold};
use crate::error::{Fail, Res};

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

/// The one key grammar (`KEY-1` to `KEY-3`, F-07).
pub fn valid_role_key(s: &str) -> bool {
    crate::key::is_role_key(s)
}

fn operator_only(caller: &Caller, verb: &str, role_key: &str) -> Res<()> {
    // KEY-1 to KEY-3 with the requirement the key breaks, from the one parser.
    if let Err(why) = crate::key::parse(role_key) {
        return Err(Fail {
            code: REFUSED,
            msg: why,
        });
    }
    match caller {
        Caller::Operator => Ok(()),
        Caller::Session(_) => refuse(
            "LIF-1",
            &format!("a session cannot {verb}: {verb} is an operator verb"),
            &format!("rolekit {verb} --role {role_key}, run by the operator"),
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

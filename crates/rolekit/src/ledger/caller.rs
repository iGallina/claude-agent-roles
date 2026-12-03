//! GEN-6: the caller lease comes from `ROLEKIT_SESSION`. No variable means an operator call.
use super::refuse;
use crate::error::Res;
use crate::leases::{self, Lease};
use rusqlite::Connection;

pub const SESSION_VAR: &str = "ROLEKIT_SESSION";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Operator,
    Session(Lease),
}

/// Resolves the caller. A session id with no lease, or with only a `retired` or `vacant` lease,
/// is refused (LSE-3): a stale session changes no state.
pub fn resolve(conn: &Connection, session: Option<&str>) -> Res<Caller> {
    let Some(id) = session.filter(|s| !s.is_empty()) else {
        return Ok(Caller::Operator);
    };
    match leases::by_session(conn, id)? {
        Some(l) if l.state == "active" => Ok(Caller::Session(l)),
        Some(l) => Err(refuse(
            "LSE-3",
            format!(
                "the lease of {} is {}; a retired session changes no state",
                l.role_key, l.state
            ),
        )),
        None => Err(refuse("GEN-6", "ROLEKIT_SESSION names no lease")),
    }
}

pub fn from_env(conn: &Connection) -> Res<Caller> {
    resolve(conn, std::env::var(SESSION_VAR).ok().as_deref())
}

impl Caller {
    pub fn lease(&self, verb: &str) -> Res<&Lease> {
        match self {
            Caller::Session(l) => Ok(l),
            Caller::Operator => Err(refuse(
                "GEN-6",
                format!("`{verb}` is a session verb: set {SESSION_VAR}"),
            )),
        }
    }
}

//! Role key grammar of SPEC Section 3 (KEY-1 to KEY-3). A session id is never a role key.
//! Delegates grammar checks to `crate::key` (F-07: one canonical parser).
use super::refuse;
use crate::error::{Fail, NONE, Res};

/// `role-type *( "+" segment )`, at most 128 bytes.
pub fn is_role_key(s: &str) -> bool {
    crate::key::is_role_key(s)
}

/// The role type: the text before the first `+`.
pub fn role_type(key: &str) -> &str {
    crate::key::role_type(key)
}

/// Checks the grammar. A UUID-shaped string gets the VRB-3 message; all other KEY-1..3 checks
/// come from `crate::key::parse`.
pub fn parse(s: &str) -> Res<&str> {
    if crate::key::is_agent_id(s) {
        return Err(refuse(
            "VRB-3",
            format!(
                "{s:?} is a session id; address a role key (rolekit send --to-role <ROLE_KEY>)"
            ),
        ));
    }
    if s.split('+').any(crate::key::is_agent_id) {
        return Err(refuse(
            "KEY-3",
            format!(
                "{s:?} contains a UUID-shaped segment; address a role key. valid: rolekit send --to-role <ROLE_KEY> --payload <PATH>"
            ),
        ));
    }
    crate::key::parse(s)
        .map(|_| s)
        .map_err(|msg| Fail { code: NONE, msg })
}

//! Role key grammar of SPEC Section 3 (KEY-1 to KEY-3). A session id is never a role key.
use super::refuse;
use crate::error::Res;

fn label_ok(s: &str) -> bool {
    let b = s.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    !b.is_empty()
        && b.len() <= 32
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && b.iter().all(|&c| alnum(c) || c == b'-')
        && !s.contains("--")
}

/// `role-type *( "+" segment )`, at most 128 bytes.
pub fn is_role_key(s: &str) -> bool {
    s.len() <= 128 && s.split('+').all(label_ok)
}

/// The role type: the text before the first `+`.
pub fn role_type(key: &str) -> &str {
    key.split('+').next().unwrap_or(key)
}

/// Checks the grammar. A UUID-shaped string gets the VRB-3 message.
pub fn parse(s: &str) -> Res<&str> {
    if crate::key::is_agent_id(s) {
        return Err(refuse(
            "VRB-3",
            format!(
                "{s:?} is a session id; address a role key (rolekit send --to-role <ROLE_KEY>)"
            ),
        ));
    }
    if s.bytes().any(|c| c.is_ascii_uppercase()) {
        return Err(refuse(
            "KEY-3",
            format!(
                "{s:?} has an uppercase letter; a role key is lowercase (see SPEC Section 3). valid: rolekit send --to-role <ROLE_KEY> --payload <PATH>"
            ),
        ));
    }
    if !is_role_key(s) {
        return Err(refuse(
            "KEY-1",
            format!(
                "{s:?} is not a role key (lowercase a-z, 0-9, '-', '+'; see SPEC Section 3). valid: rolekit send --to-role <ROLE_KEY> --payload <PATH>"
            ),
        ));
    }
    Ok(s)
}

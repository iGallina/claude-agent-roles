//! Key grammar: `<role>`, `<role>+<area>`, ephemeral `<role>/<task name>`.
//! Full match (no trimming), lowercase, no spaces, `+` allowed inside the area (`client-a+team-x`).
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub role: String,
    /// Everything after the first `+`, segments joined by `+`.
    pub area: Option<String>,
}

/// SPEC Section 3: `label = alnum *( alnum / "-" )`, 1 to 32 bytes, no `--`.
fn label_ok(s: &str) -> bool {
    let b = s.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=32).contains(&b.len())
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && !s.contains("--")
        && b.iter().all(|&c| alnum(c) || c == b'-')
}

/// Parses a role key by SPEC `KEY-1` to `KEY-3`. An error names the requirement.
pub fn parse(s: &str) -> Result<Key, String> {
    let refuse = |req: &str, why: &str| {
        Err(format!(
            "refused {req}: invalid key {s:?}: {why}. Valid: <role-type>[+<segment>...], labels of [a-z0-9-]"
        ))
    };
    // KEY-3: the shapes of a session id and the characters a key never holds.
    if is_agent_id(s) {
        return refuse(
            "KEY-3",
            "a UUID-shaped string is a session id, not a role key",
        );
    }
    if let Some(c) = s
        .chars()
        .find(|c| c.is_uppercase() || c.is_whitespace() || matches!(c, ':' | '/' | '_'))
    {
        return refuse("KEY-3", &format!("{c:?} is not allowed"));
    }
    if s.len() > 128 {
        return refuse("KEY-2", "a role key is at most 128 bytes");
    }
    if let Some(l) = s.split('+').find(|l| !label_ok(l)) {
        return refuse(
            "KEY-1",
            &format!(
                "label {l:?} must be 1 to 32 bytes of [a-z0-9-], start and end with a letter or digit, no \"--\""
            ),
        );
    }
    let (role, area) = match s.split_once('+') {
        Some((r, a)) => (r, Some(a.to_string())),
        None => (s, None),
    };
    Ok(Key {
        role: role.into(),
        area,
    })
}

impl Key {
    /// The runner labels that identify a holder of this key.
    pub fn labels(&self) -> Vec<String> {
        let mut v = vec![format!("role={}", self.role)];
        if let Some(a) = &self.area {
            v.push(format!("area={a}"));
        }
        v
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.role)?;
        if let Some(a) = &self.area {
            write!(f, "+{a}")?;
        }
        Ok(())
    }
}

/// `8-4-4-4-12` lowercase hex, the shape of a session id.
pub fn is_agent_id(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(&parts)
            .all(|(n, p)| p.len() == *n && p.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
}

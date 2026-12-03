//! Key grammar: `<role>`, `<role>+<area>`, ephemeral `<role>/<task name>`.
//! Full match (no trimming), lowercase, no spaces, `+` allowed inside the area (`client-a+team-x`).
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub role: String,
    pub area: Option<String>,
    pub task: Option<String>,
}

/// Role: `[a-z0-9][a-z0-9-]*`.
fn role_ok(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z' | '0'..='9'))
        && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-'))
}

/// One segment: `[a-z0-9][a-z0-9._-]*`.
fn segment_ok(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z' | '0'..='9'))
        && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-' | '.' | '_'))
}

/// Area: segments joined by `+` (label `area=client-a+team-x`).
fn area_ok(s: &str) -> bool {
    s.split('+').all(segment_ok)
}

fn task_ok(s: &str) -> bool {
    segment_ok(s)
}

pub fn parse(s: &str) -> Result<Key, String> {
    let bad = |why: &str| Err(format!("invalid key {s:?}: {why}"));
    if let Some((role, task)) = s.split_once('/') {
        if !role_ok(role) {
            return bad("role must match [a-z0-9][a-z0-9-]*");
        }
        if !task_ok(task) {
            return bad("task name must match [a-z0-9][a-z0-9._-]*");
        }
        return Ok(Key {
            role: role.into(),
            area: None,
            task: Some(task.into()),
        });
    }
    if let Some((role, area)) = s.split_once('+') {
        if !role_ok(role) {
            return bad("role must match [a-z0-9][a-z0-9-]*");
        }
        if !area_ok(area) {
            return bad("area must be segments [a-z0-9][a-z0-9._-]* joined by +");
        }
        return Ok(Key {
            role: role.into(),
            area: Some(area.into()),
            task: None,
        });
    }
    if !role_ok(s) {
        return bad("role must match [a-z0-9][a-z0-9-]*");
    }
    Ok(Key {
        role: s.into(),
        area: None,
        task: None,
    })
}

impl Key {
    /// The runner labels that identify a holder of this key.
    pub fn labels(&self) -> Vec<String> {
        let mut v = vec![format!("role={}", self.role)];
        if let Some(a) = &self.area {
            v.push(format!("area={a}"));
        }
        if let Some(t) = &self.task {
            v.push(format!("task={t}"));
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
        if let Some(t) = &self.task {
            write!(f, "/{t}")?;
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

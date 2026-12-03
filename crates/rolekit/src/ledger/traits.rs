//! Interfaces that other lanes own, with in-memory fakes for tests. Wire the real ones at rebase.
use super::refuse;
use crate::error::Res;
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// The roster as the ledger needs it: which role types exist (KEY-4) and who is a parent.
pub trait RosterView {
    fn has_type(&self, role_type: &str) -> bool;
    /// Parent role key of a role key (the target of `escalate`), or `None` at the top.
    fn parent(&self, role_key: &str) -> Option<String>;
}

/// One option of an ask: `{label, effect, undo}`. `effect` is an effector id, or null for a
/// question with no effector (read as the empty string). `undo` is a required key (DOOR-1).
#[derive(Debug, Clone, Deserialize)]
pub struct AskOption {
    pub label: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub effect: String,
    #[serde(deserialize_with = "present_option")]
    pub undo: Option<String>,
    /// A door that the asker claims. Code only honours a raise (DOOR-7).
    #[serde(default)]
    pub door: Option<String>,
}

fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

/// Like `Option<T>`, but the key must be present: serde fills a missing `Option` field with `None`
/// unless a `deserialize_with` function is set.
fn present_option<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}

/// The parsed options file of `ask --options`.
#[derive(Debug, Clone, Deserialize)]
pub struct AskSpec {
    pub options: Vec<AskOption>,
    pub recommended: usize,
    #[serde(default)]
    pub raise: bool,
}

impl AskSpec {
    /// Parses an options file. A missing `label`, `effect` or `undo`, a missing `recommended`, or an
    /// index outside the options is a refusal (DOOR-1, exit `2`).
    pub fn parse(text: &str) -> Res<AskSpec> {
        let spec: AskSpec = serde_json::from_str(text).map_err(|e| {
            refuse(
                "DOOR-1",
                format!("an option needs label, effect and undo, and one recommended index: {e}"),
            )
        })?;
        if spec.options.is_empty() || spec.recommended >= spec.options.len() {
            return Err(refuse(
                "DOOR-1",
                "recommended must index one of the options (and there must be one)",
            ));
        }
        Ok(spec)
    }
}

/// What the door classifier decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// `two-way` or `one-way`.
    pub door: String,
    /// Id of the door-table row that decided.
    pub rule: String,
    /// Undo command of the recommended option.
    pub undo: Option<String>,
}

/// The door classifier (lane door-origin). `Err` is a refusal (exit 2).
pub trait DoorCheck {
    fn classify(&self, spec: &AskSpec) -> Res<Verdict>;
}

/// Spawn admission for `delegate` (Phase 4).
pub trait Admission {
    fn admit(&self, parent_role: &str, child_role: &str) -> Res<()>;
}

/// Append-only audit sink (the `events` table of Phase 1).
pub trait EventSink {
    fn record(&self, kind: &str, scope: &str, detail: &str);
}

// ---- fakes ----

#[derive(Default)]
pub struct TestRoster {
    pub types: Vec<String>,
    pub parents: BTreeMap<String, String>,
}

impl TestRoster {
    pub fn standard() -> TestRoster {
        let types = ["cos", "am", "pm", "worker", "researcher"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let parents = [
            ("worker", "pm"),
            ("researcher", "pm"),
            ("pm", "am"),
            ("am", "cos"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        TestRoster { types, parents }
    }
}

impl RosterView for TestRoster {
    fn has_type(&self, t: &str) -> bool {
        self.types.iter().any(|x| x == t)
    }
    fn parent(&self, key: &str) -> Option<String> {
        let t = super::addr::role_type(key);
        let rest = key.strip_prefix(t).unwrap_or("");
        self.parents.get(t).map(|p| format!("{p}{rest}"))
    }
}

/// The door classifier with every sandbox present: the real door table, for tests and drills.
pub struct TestDoor;

impl DoorCheck for TestDoor {
    fn classify(&self, spec: &AskSpec) -> Res<Verdict> {
        crate::door::RealDoor::all().classify(spec)
    }
}

pub struct AllowAll;
impl Admission for AllowAll {
    fn admit(&self, _: &str, _: &str) -> Res<()> {
        Ok(())
    }
}

#[derive(Default)]
pub struct MemEvents(pub RefCell<Vec<(String, String, String)>>);
impl EventSink for MemEvents {
    fn record(&self, kind: &str, scope: &str, detail: &str) {
        self.0
            .borrow_mut()
            .push((kind.into(), scope.into(), detail.into()));
    }
}

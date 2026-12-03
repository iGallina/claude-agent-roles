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

/// One option of an ask: `{label, effect, undo}`.
#[derive(Debug, Clone, Deserialize)]
pub struct AskOption {
    pub label: String,
    pub effect: String,
    #[serde(default)]
    pub undo: Option<String>,
}

/// The parsed options file of `ask --options`.
#[derive(Debug, Clone, Deserialize)]
pub struct AskSpec {
    pub options: Vec<AskOption>,
    #[serde(default)]
    pub recommended: usize,
    #[serde(default)]
    pub raise: bool,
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

/// Two-way effects of SPEC Section 4: everything else is one-way. A `deploy` option marked `two-way`
/// is not expressible here; `raise` forces one-way.
pub struct TestDoor;

const ONE_WAY: [&str; 10] = [
    "outward-send",
    "protected-merge",
    "deploy",
    "destructive-delete",
    "spend",
    "credentials",
    "client-write",
    "scope-cross",
    "strategy-change",
    "owner-fact",
];

const TWO_WAY: [&str; 12] = [
    "read",
    "spawn-researcher",
    "spawn-worker",
    "worktree-write",
    "push-unprotected",
    "draft-pr",
    "sandbox-test",
    "internal-choice",
    "job-pause",
    "archive-ephemeral",
    "docs-write",
    "report",
];

impl DoorCheck for TestDoor {
    fn classify(&self, spec: &AskSpec) -> Res<Verdict> {
        let Some(rec) = spec.options.get(spec.recommended) else {
            return Err(refuse("DOOR-2", "recommended index is outside the options"));
        };
        let two = !spec.raise && TWO_WAY.contains(&rec.effect.as_str());
        let rule =
            if TWO_WAY.contains(&rec.effect.as_str()) || ONE_WAY.contains(&rec.effect.as_str()) {
                rec.effect.clone()
            } else {
                "unknown".to_string()
            };
        Ok(Verdict {
            door: if two { "two-way" } else { "one-way" }.into(),
            rule,
            undo: rec.undo.clone(),
        })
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

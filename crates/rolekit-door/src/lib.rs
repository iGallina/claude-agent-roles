mod check;
mod origin;
mod time;

pub use crate::origin::{
    approval_check, approval_exit_code, delegate_row, deliver_approval, record_approval,
    reject_origin_fields, spawn_brief, Approval, Ask, Brief, Delivery, Origin, OriginError,
    OriginSlot, Payload, Row, MAX_APPROVAL_HOPS,
};

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::sync::OnceLock;

pub use crate::check::{check, check_with_table, is_bare_create_command, map_command_to_effector};

/// Raw JSON contents of the closed door table embedded at compile time.
pub const DEFAULT_DOOR_TABLE_JSON: &str = include_str!("../data/door-table.json");

/// The closed owner-topic registry (DOOR-10): a question with no effector names one of these.
pub const OWNER_TOPICS: &[&str] = &[
    "priorities",
    "pricing",
    "roster",
    "authority",
    "taste",
    "client-relationship",
    "budget",
];

/// True when `topic` is in the closed owner-topic registry.
pub fn is_owner_topic(topic: &str) -> bool {
    OWNER_TOPICS.contains(&topic)
}

/// True when `branch` is a protected branch name (`main`, `master`, `prod`, `production`,
/// `release`, `release/*`) or empty.
pub fn is_protected_branch(branch: &str) -> bool {
    crate::check::is_protected_ref(branch)
}

static DEFAULT_TABLE: OnceLock<DoorTable> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Door {
    OneWay,
    TwoWay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Outcome {
    Proceed,
    Wait,
}

impl Door {
    /// Map a computed door class to its normative CLI outcome (`PROCEED` vs. `WAIT`).
    pub fn outcome(self) -> Outcome {
        match self {
            Door::TwoWay => Outcome::Proceed,
            Door::OneWay => Outcome::Wait,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sandbox {
    /// Inside the scope of the caller: a read or a report needs no further sandbox.
    Scope,
    Worktree,
    Branch,
    Draft,
    Staging,
    SoftDelete,
    PausedSchedule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoorRow {
    pub kind: String,
    pub effector: String,
    pub door: Door,
    pub sandbox: Option<Sandbox>,
    pub undo: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoorContext {
    pub sandbox: Option<Sandbox>,
    pub hint: Option<Door>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckResult {
    Allow,
    Deny { command: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decided {
    pub rule: String,
    pub undo: String,
    pub override_until: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoorError {
    ParseTable(String),
    NotTwoWay { kind: String },
    InvalidTimestamp(String),
}

impl fmt::Display for DoorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DoorError::ParseTable(msg) => write!(f, "failed to parse door table: {msg}"),
            DoorError::NotTwoWay { kind } => {
                write!(f, "cannot build decided record for one-way kind: {kind}")
            }
            DoorError::InvalidTimestamp(ts) => write!(f, "invalid UTC timestamp: {ts}"),
        }
    }
}

impl std::error::Error for DoorError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorTable {
    rows: Vec<DoorRow>,
}

impl DoorTable {
    /// Parse a closed door table from JSON, rejecting duplicate action kinds.
    pub fn from_json(json: &str) -> Result<Self, DoorError> {
        let rows: Vec<DoorRow> =
            serde_json::from_str(json).map_err(|err| DoorError::ParseTable(err.to_string()))?;

        let mut seen = HashSet::with_capacity(rows.len());
        for row in &rows {
            if !seen.insert(row.kind.as_str()) {
                return Err(DoorError::ParseTable(format!(
                    "duplicate action kind: {}",
                    row.kind
                )));
            }
        }

        Ok(Self { rows })
    }

    /// Return the embedded closed door table parsed once at runtime.
    pub fn default_table() -> &'static Self {
        DEFAULT_TABLE.get_or_init(|| {
            Self::from_json(DEFAULT_DOOR_TABLE_JSON)
                .expect("embedded data/door-table.json must be valid")
        })
    }

    pub fn rows(&self) -> &[DoorRow] {
        &self.rows
    }

    pub fn get(&self, kind: &str) -> Option<&DoorRow> {
        self.rows.iter().find(|row| row.kind == kind)
    }

    /// Pure door classifier (R2, R3):
    /// - Unknown `kind` -> `OneWay` (fail closed).
    /// - `TwoWay` only when the row is `TwoWay`, declares a sandbox AND non-empty undo,
    ///   and `ctx.sandbox` matches the row's required sandbox.
    /// - A caller hint may raise `TwoWay` to `OneWay` and never lower `OneWay`.
    pub fn door(&self, kind: &str, ctx: &DoorContext) -> Door {
        let Some(row) = self.get(kind) else {
            return Door::OneWay;
        };

        if row.door != Door::TwoWay {
            return Door::OneWay;
        }

        let Some(required_sandbox) = row.sandbox else {
            return Door::OneWay;
        };

        if row.undo.trim().is_empty() || ctx.sandbox != Some(required_sandbox) {
            return Door::OneWay;
        }

        if ctx.hint == Some(Door::OneWay) {
            return Door::OneWay;
        }

        Door::TwoWay
    }

    /// Build a `decided` record `{ rule, undo, override_until = at + 24h }` strictly from the
    /// table row, never from asker-supplied strings. Refuses any action that classifies as one-way.
    pub fn build_decided(
        &self,
        kind: &str,
        ctx: &DoorContext,
        at: &str,
    ) -> Result<Decided, DoorError> {
        if self.door(kind, ctx) != Door::TwoWay {
            return Err(DoorError::NotTwoWay {
                kind: kind.to_string(),
            });
        }

        let row = self
            .get(kind)
            .expect("TwoWay classification guarantees row exists");
        let override_until = time::add_24h_utc(at)?;

        Ok(Decided {
            rule: row.kind.clone(),
            undo: row.undo.clone(),
            override_until,
        })
    }
}

/// Pure door classification using the embedded closed door table.
pub fn door(kind: &str, ctx: &DoorContext) -> Door {
    DoorTable::default_table().door(kind, ctx)
}

/// Pure builder for a two-way `decided` record using the embedded closed door table.
pub fn build_decided(kind: &str, ctx: &DoorContext, at: &str) -> Result<Decided, DoorError> {
    DoorTable::default_table().build_decided(kind, ctx, at)
}

//! Desk item and request types, named as in the SPEC "Field names" table (DSK-34, Section 12.6).
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Decision,
    Hands,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Admitted,
    AdvisorReview,
    OwnerQueue,
    Decided,
    AwaitingReceipt,
    Closed,
    Withdrawn,
    Superseded,
    Expired,
}

impl State {
    /// A desk item in a closed state holds no cap slot and no dedupe key.
    pub fn is_open(self) -> bool {
        !matches!(
            self,
            State::Closed | State::Withdrawn | State::Superseded | State::Expired
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Door {
    TwoWay,
    OneWay,
}

impl fmt::Display for Door {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Door::TwoWay => "two-way",
            Door::OneWay => "one-way",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Evidence {
    Hands,
    OwnerOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    pub label: String,
    /// One effector id of the door table.
    pub effect: String,
    pub undo: Option<String>,
}

/// One row of `desk_items`. Times are seconds since the epoch (UTC); `*_at` text is derived at the edge.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeskItem {
    pub key: String,
    pub scope: String,
    pub project: String,
    pub kind: Kind,
    pub state: State,
    pub title: String,
    pub description: String,
    pub options: Vec<AskOption>,
    /// Index of the default option.
    pub recommended: usize,
    pub door: Door,
    /// Position in the owner view (DSK-35); set by the view lane.
    pub priority: Option<u32>,
    pub due_at: Option<i64>,
    pub latest_safe_answer_at: Option<i64>,
    pub assignee: String,
    pub reporter: String,
    pub labels: Vec<String>,
    pub notes: String,
    pub est_minutes: Option<u32>,
    pub links: Vec<String>,
    pub dedupe_key: String,
    pub origin_order_id: Option<String>,
    pub filter_evidence: Option<Evidence>,
    /// Registry record that backs `filter_evidence`: a hands step, a door row or an owner topic.
    pub filter_ref: Option<String>,
    pub created_at: i64,
    /// When the item left the queue (F-97): the burst and inflow counts read it; `created_at` stays.
    #[serde(default)]
    pub arrived_at: Option<i64>,
    pub updated_at: i64,
    /// Every role that this desk item blocks (DSK-3).
    pub waiters: Vec<String>,
    /// Held above a cap (DSK-7). A queued desk item is valid and is never dropped.
    pub queued: bool,
    pub source_revision: String,
    pub reached_owner_at: Option<i64>,
    pub closed_at: Option<i64>,
    pub closed_by_owner: bool,
    pub outcome: Option<String>,
    pub owner_override: bool,
    /// Own expiry time (DSK-39); `None` uses the default time to live.
    pub expires_at: Option<i64>,
    /// The item carries money (DSK-39), besides a `spend` option.
    pub money: bool,
    /// The `owner-fact` lookup ran (DSK-13).
    pub lookup_ran: bool,
}

impl DeskItem {
    /// The arrival time that the burst and inflow caps count: the promotion, else the creation.
    pub fn arrival(&self) -> i64 {
        self.arrived_at.unwrap_or(self.created_at)
    }

    /// An item that holds a cap slot: open and not queued.
    pub fn holds_slot(&self) -> bool {
        self.state.is_open() && !self.queued
    }

    /// Money: any option whose effector is `spend` (DSK-39).
    pub fn has_money(&self) -> bool {
        self.money || self.options.iter().any(|o| o.effect == "spend")
    }
}

/// A trigger that code recorded (DSK-2). The create passes with a recorded trigger and a live waiter.
#[derive(Clone, Debug)]
pub struct Trigger {
    pub id: String,
    pub recorded: bool,
    pub live_waiter: bool,
}

/// What a caller sends. The model drafts the first group (DSK-34); the second group exists only so
/// that code can see and refuse a caller that tries to fill a code field.
#[derive(Clone, Debug, Default)]
pub struct CreateRequest {
    pub caller_role: String,
    pub scope: String,
    /// Free-text project choice; must belong to the closed set (DSK-8).
    pub project: String,
    pub kind: Option<Kind>,
    /// Controlled decision kind, stable subject and decision epoch (DSK-3).
    pub decision_kind: String,
    pub subject: String,
    pub epoch: String,
    pub source_revision: String,
    pub origin_order_id: Option<String>,
    pub trigger: Option<Trigger>,
    /// External key when one exists (for example `EXT-101`).
    pub external_key: Option<String>,
    pub due_at: Option<i64>,
    pub execution_lead_secs: i64,
    pub title: String,
    pub description: String,
    pub options: Vec<AskOption>,
    pub recommended: usize,
    pub labels: Vec<String>,
    pub notes: String,
    pub links: Vec<String>,
    pub est_minutes: Option<u32>,
    pub door: Option<Door>,
    /// Names of code-filled fields that the caller supplied (flags such as `--priority`).
    pub supplied_code_fields: Vec<String>,
    /// The claim to check against the registry (DSK-11 to DSK-13): kind, record and lookup proof.
    pub evidence: Option<Evidence>,
    pub evidence_ref: Option<String>,
    pub lookup_ran: bool,
    pub expires_at: Option<i64>,
    pub money: bool,
    /// The waiter to record; the caller role when empty.
    pub waiter: Option<String>,
}

/// Fields that only code fills (Section 12.6).
pub const CODE_FIELDS: &[&str] = &[
    "key",
    "scope",
    "project",
    "dedupe_key",
    "origin_order_id",
    "kind",
    "door",
    "filter_evidence",
    "priority",
    "due_at",
    "latest_safe_answer_at",
    "assignee",
    "reporter",
    "state",
    "created_at",
    "updated_at",
    "lead_secs",
    "has_money",
    "expires_at",
];

/// A refusal by a requirement: exit `2`, prints the requirement ID and a valid command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub req: &'static str,
    pub msg: String,
}

impl Refusal {
    pub fn new(req: &'static str, msg: impl Into<String>) -> Refusal {
        Refusal {
            req,
            msg: msg.into(),
        }
    }
    pub const EXIT: i32 = 2;
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.req, self.msg)
    }
}

/// DSK-3: `scope` + `project` + decision kind + subject + epoch, as a JSON array so that no
/// separator inside a part can make two keys equal (F-100).
pub fn dedupe_key(r: &CreateRequest) -> String {
    serde_json::json!([r.scope, r.project, r.decision_kind, r.subject, r.epoch]).to_string()
}

/// A key of the `DESK-<n>` form, which only code may allocate (F-85).
pub fn is_desk_key(key: &str) -> bool {
    key.strip_prefix("DESK-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Payload keys that a caller may never supply: code computes each one (DSK-34).
pub const CALLER_REFUSED: &[&str] = &[
    "key",
    "dedupe_key",
    "door",
    "priority",
    "state",
    "created_at",
    "updated_at",
    "latest_safe_answer_at",
    "assignee",
    "reporter",
    // D5 (F-89c): the rank and the expiry of an item are code fields, never the creator's.
    "lead_secs",
    "has_money",
    "expires_at",
];

//! What the rules keep: rows and items, as ids, times and flags.
use super::PrState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a row keeps: ids, times and the envelope. Never the text.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub id: String,
    pub at: f64,
    pub from: String,
    pub scope: String,
    pub task: Option<String>,
    pub kind: Option<String>,
    pub path: String,
    pub delivered: bool,
    /// A digest printed this row and left: the lease generation that got it. `delivered` with no
    /// generation is a row closed before its send.
    pub printed: Option<i64>,
}

/// One group of rows: same scope, task and kind. A row with no task is its own item.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub scope: String,
    /// The task key; empty when the sender gave none.
    pub task: String,
    pub messages: Vec<String>,
    /// The asks from this index on were not in a digest yet.
    pub asks_from: usize,
    /// What the holder was told: the count of messages and whether the item was closed.
    pub told: Option<(usize, bool)>,
    pub closed: bool,
    /// Closed by an `answer` row: the item still shows once, as closed.
    pub by_answer: bool,
    /// It answered an open ask: fast for one send.
    pub reply: bool,
    pub waiting: bool,
    pub review: bool,
    pub held_alerted: bool,
    pub pr_seen_open: bool,
    pub updated: f64,
}

impl Item {
    pub(crate) fn sig(&self) -> (usize, bool) {
        (self.messages.len(), self.closed)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub rows: Vec<Meta>,
    /// In creation order, which is the order of the lines.
    pub items: Vec<Item>,
    /// Item id and the time its wait counts from, in the order it became pending.
    pub pending: Vec<(String, f64)>,
    /// Item id and the delivery time of its open ask.
    pub asked: BTreeMap<String, f64>,
    pub second: Vec<String>,
    pub reviewed: Vec<String>,
    pub send_alarm: bool,
    /// The last digest send failed: no model call, and no try before `send_retry_at`.
    pub send_failed: bool,
    pub send_retry_at: f64,
    /// A digest that was reserved and not yet settled.
    pub flight: Option<Flight>,
    /// Good ticks so far: the heartbeat of the stale-tick fallback.
    pub beat: u64,
    pub prs: BTreeMap<String, PrState>,
    /// When a pull request was last looked at, also with no answer.
    pub pr_tried: BTreeMap<String, f64>,
}

/// One reserved digest: what it prints, as it stood when its text was rendered.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Flight {
    /// The delivery id.
    pub id: String,
    pub at: f64,
    /// The lease generation it goes to; 0 with no role.
    pub generation: i64,
    pub second: Vec<String>,
    pub printed: Vec<Printed>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Printed {
    pub item: String,
    pub review: bool,
    pub closed: bool,
    pub messages: Vec<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Body {
    pub text: String,
    pub result: Option<String>,
}

//! The digest rules (R3): group what arrives for one coordinator and wake it only when a timing
//! rule says so. One row per message; rows are grouped when the text is rendered. Code decides
//! grouping, timing and closing. A model is an optional function code calls before any lock.
//!
//! This is the one place that reads payload text: to render a line and to find a link. Text never
//! changes a receiver or a door, and no store row holds it (STO-4). One effect goes further, as in
//! the reference rules: a pull request link found in text names the merge that closes an item, and
//! a closed item leaves the digest. GEN-7 covers ledger transitions; this state is apart from it.
pub mod answer;
pub mod cli;
pub mod close;
pub mod engine;
mod feed;
mod flight;
mod held;
pub mod item;
pub mod live;
pub mod model;
mod prompts;
pub mod render;
pub mod replay;
mod stops;
pub mod store;
pub mod text;
mod view;
pub mod watch;
pub mod wire;

pub use engine::{Engine, State};
pub use model::{Answer, AnswerItem, BatchRow, Model, Pre};

use crate::ledger::wake::{Timing, TimingTable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The migration fragment of `digest_state`.
pub const MIGRATION: &str = include_str!("state.sql");
/// The timing table that ships: reports, notifications and answers ride for 30 minutes; every
/// other kind wakes at once. An unknown kind reads as `report`.
pub const TABLE: &str = include_str!("table.json");
/// Kinds that are an ask: they get a second call, and an answer to them is fast.
pub const ASKS: [&str; 3] = ["blocked", "decision", "ask"];

/// One message as it arrives.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Msg {
    pub id: String,
    /// Arrival time, seconds.
    pub at: f64,
    pub from: String,
    pub scope: String,
    pub task: Option<String>,
    pub kind: Option<String>,
    /// The sender's one-line result.
    pub result: Option<String>,
    pub text: String,
    /// The payload file: the link of a message that names none.
    pub path: String,
}

/// The hours in which digests go out, in one fixed offset from UTC.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Hours {
    pub start_min: i64,
    pub end_min: i64,
    #[serde(default)]
    pub utc_offset_min: i64,
}

impl Hours {
    /// The start of the window that `now` is in, or was in last; `None`: always open.
    pub(crate) fn window_start(&self, now: f64) -> Option<f64> {
        if self.start_min == self.end_min {
            return None;
        }
        let cur = (now / 60.0).floor() as i64 + self.utc_offset_min;
        let back = (cur - self.start_min).rem_euclid(1440);
        Some(((now / 60.0).floor() - back as f64) * 60.0)
    }

    pub fn contains(&self, now: f64) -> bool {
        if self.start_min == self.end_min {
            return true;
        }
        let cur = ((now / 60.0).floor() as i64 + self.utc_offset_min).rem_euclid(1440);
        if self.start_min < self.end_min {
            (self.start_min..self.end_min).contains(&cur)
        } else {
            cur >= self.start_min || cur < self.end_min
        }
    }
}

/// Every time and name of the rules: one place to change a timing.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The role key whose ledger rows go through the digest; `None`: no ledger rows.
    pub role: Option<String>,
    /// The first word of a digest.
    pub name: String,
    /// Where the full list is, as the digest names it.
    pub list_path: String,
    /// `{"timing": {kind: "now"|"ride"|{"max_wait": "30m"}}}`; `None` reads [`TABLE`].
    pub timing: Option<serde_json::Value>,
    pub second_call_min: i64,
    pub held_min: i64,
    pub stale_days: i64,
    /// Minutes between tries after a failed send.
    pub retry_minutes: i64,
    pub hours: Option<Hours>,
    /// Task reference name (`widgets` in `widgets#7`) to `owner/repo`.
    pub repos: BTreeMap<String, String>,
    /// How long a turn of the digest role keeps digests back: a duration as `"2h"`, or `"none"`
    /// for no ceiling. Unset: the `hold_max` of the home wake table. No other role reads it.
    pub hold_max: Option<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            role: None,
            name: "Digest".into(),
            list_path: "digest/current.md".into(),
            timing: None,
            second_call_min: 60,
            held_min: 60,
            stale_days: 7,
            retry_minutes: 10,
            hours: None,
            repos: BTreeMap::new(),
            hold_max: None,
        }
    }
}

impl Config {
    /// The hold ceiling of the digest role in seconds, when `hold_max` sets one.
    pub(crate) fn ceiling(&self) -> crate::error::Res<Option<i64>> {
        match self.hold_max.as_deref() {
            None => Ok(None),
            Some("none") => Ok(Some(i64::MAX)),
            Some(s) => crate::ledger::parse_duration(s).map(Some),
        }
    }

    pub(crate) fn table(&self) -> TimingTable {
        let text = self.timing.as_ref().map(|v| v.to_string());
        TimingTable::parse(text.as_deref().unwrap_or(TABLE))
            .unwrap_or_else(|_| TimingTable::parse(TABLE).expect("the shipped table parses"))
    }

    pub(crate) fn wakes(&self, kind: &str) -> bool {
        self.table().timing(kind) == Timing::Now
    }

    /// Seconds after which a pending item of `kind` goes out alone; `None`: it only rides.
    pub(crate) fn wait(&self, kind: &str) -> Option<f64> {
        let table = self.table();
        match table.timing(kind) {
            Timing::MaxWait(w) => Some(w as f64),
            Timing::Ride => None,
            // A kind that wakes at once and is still pending after the digest wait (a review).
            Timing::Now => match table.timing("report") {
                Timing::MaxWait(w) => Some(w as f64),
                _ => None,
            },
        }
    }
}

/// Why a digest send did not succeed.
#[derive(Clone, Debug)]
pub enum SendError {
    /// It did not go out: a new digest is drafted at the next try.
    Failed(String),
    /// It may have gone out (a time limit): the next try repeats it under the same id.
    Unknown(String),
}

/// How a send must reach the holder.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Route {
    /// The whole text in the message itself.
    Inline,
    /// A short alarm line.
    Plain,
}

/// A card for the owner: never a message into a running turn.
#[derive(Clone, Debug, Serialize)]
pub struct Alert {
    pub key: String,
    pub title: String,
    pub context: String,
}

/// What the rules need from outside, read at the moment of use.
pub trait Host {
    /// The holder is not in a turn. A failed lookup is not free.
    fn free(&mut self) -> bool;
    /// One holder can receive. `false`: the fallback raises an owner card instead.
    fn has_holder(&mut self) -> bool {
        true
    }
    fn send(&mut self, text: &str, route: Route) -> Result<(), String>;
    /// A digest, under an id that stays the same when the same digest is sent again (after a
    /// crash between send and commit): a live host drops the repeat by it.
    fn send_digest(&mut self, _id: &str, text: &str, route: Route) -> Result<(), SendError> {
        self.send(text, route).map_err(SendError::Failed)
    }
    /// `false`: not raised, so it is tried again.
    fn alert(&mut self, alert: &Alert) -> bool;
    fn log(&mut self, line: &str);
}

/// What an outside job last saw of a pull request.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrState {
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    pub checked: f64,
}

impl PrState {
    pub fn new(state: &str, checked: f64) -> PrState {
        PrState {
            state: state.into(),
            checked,
        }
    }
}

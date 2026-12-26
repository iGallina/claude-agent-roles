//! What the digest tick cannot see of itself: a silent tick, a stuck coordinator and (in
//! `prompts`) a human prompt that got no answer. Each is a rule over what the caller read.
use super::engine::Engine;
use super::text::{cut, flat};
use super::{Alert, Host, Route};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Silence after which the items go out ungrouped.
pub const STALE_TICK: f64 = 900.0;
/// A permission prompt open this long is stuck.
pub const STUCK_PERMISSION: f64 = 300.0;
/// A tool call open this long is stuck.
pub const STUCK_TOOL: f64 = 900.0;
/// A longer pause between two looks is a host that slept, not silence.
pub const TICK_GAP: f64 = 180.0;
/// A long subagent wait is normal.
pub const SUBAGENT_TOOLS: [&str; 3] = ["Agent", "Task", "TaskOutput"];
/// Waiting on the owner is not stuck.
pub const QUESTION_TOOLS: [&str; 5] = [
    "AskUserQuestion",
    "ExitPlanMode",
    "ask_question",
    "request_user_input_async",
    "request_user_input",
];

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Health {
    beat: u64,
    good_at: Option<f64>,
    seen_at: Option<f64>,
    alarmed: bool,
    sent: Vec<String>,
    /// The fallback raised the alarm of the current corrupt-state episode.
    pub(super) corrupt: bool,
}

/// Run from another job than the digest tick. No good tick for 15 minutes and rows waiting: they
/// go out ungrouped, with one alarm for each silence. Writes only `health`.
pub fn fallback(engine: &mut Engine, health: &mut Health, now: f64, host: &mut dyn Host) {
    if engine.state.beat > 0 && engine.state.beat != health.beat {
        health.beat = engine.state.beat;
        health.good_at = Some(now);
        health.alarmed = false;
    }
    if now - health.seen_at.unwrap_or(now) > TICK_GAP || health.good_at.is_none() {
        health.good_at = Some(now);
    }
    health.seen_at = Some(now);
    let silent = now - health.good_at.unwrap_or(now);
    if silent < STALE_TICK {
        return;
    }
    let skip: Vec<&String> = engine
        .state
        .items
        .iter()
        .filter(|i| {
            i.closed || (i.told.is_some() && !engine.state.pending.iter().any(|p| p.0 == i.id))
        })
        .flat_map(|i| &i.messages)
        .collect();
    let rows: Vec<_> = engine
        .state
        .rows
        .iter()
        .filter(|r| !r.delivered && !skip.contains(&&r.id) && !health.sent.contains(&r.id))
        .collect();
    if rows.is_empty() {
        return;
    }
    if !host.has_holder() {
        if !health.alarmed {
            health.alarmed = host.alert(&Alert {
                key: "digest-silent".into(),
                title: format!("{} stopped", engine.config.name),
                context: format!(
                    "No good tick for {} min, and no single coordinator to receive the items.",
                    silent as i64 / 60
                ),
            });
        }
        return;
    }
    // A busy coordinator is mid-turn: the next look tries again.
    if !host.free() {
        return;
    }
    let batch = &rows[..rows.len().min(30)];
    let mut lines = Vec::new();
    if !health.alarmed {
        lines.push(format!(
            "ALARM: {} had no good tick for {} min.",
            engine.config.name,
            silent as i64 / 60
        ));
    }
    lines.push(format!(
        "{} fallback: {} of {} waiting item(s), ungrouped:",
        engine.config.name,
        batch.len(),
        rows.len()
    ));
    for r in batch {
        let text = engine.bodies.get(&r.id).map_or("", |b| b.text.as_str());
        let excerpt: String = flat(text).chars().take(200).collect();
        let link = match r.path.is_empty() {
            true => String::new(),
            false => format!(" [{}]", r.path),
        };
        lines.push(format!("- {}: {excerpt}{link}", r.from));
    }
    let ids: Vec<String> = batch.iter().map(|r| r.id.clone()).collect();
    if host.send(&(lines.join("\n") + "\n"), Route::Inline).is_ok() {
        health.alarmed = true;
        health.sent.extend(ids);
        let extra = health.sent.len().saturating_sub(500);
        health.sent.drain(..extra);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Permission {
    pub id: String,
    pub tool: String,
    pub since: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenCall {
    pub id: String,
    pub since: f64,
    pub tool: String,
    pub detail: String,
}

/// A session as its adapter reads it, for the stuck rule and the unanswered rule. A `None` is
/// "could not be read", never "none".
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionView {
    pub title: Option<String>,
    pub running: bool,
    /// When an idle session went idle.
    pub idle_since: Option<f64>,
    pub last_activity: Option<f64>,
    pub permissions: Option<Vec<Permission>>,
    pub open_calls: Option<Vec<OpenCall>>,
    pub records: Option<Vec<Record>>,
    /// The newest answering turn.
    pub turn: Option<Turn>,
    /// Pieces of background work still running.
    pub background: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Turn {
    pub id: String,
    /// When the prompt that began it arrived.
    pub started: f64,
    /// The last words of the turn.
    pub said: String,
}

/// A coordinator as its adapter sees it.
#[derive(Clone, Debug)]
pub struct Coordinator {
    pub id: String,
    pub title: String,
    pub running: bool,
    /// `None`: the adapter could not say; never read as "none pending".
    pub permissions: Option<Vec<Permission>>,
    /// The unanswered tool calls of the current turn; `None`: the timeline was unreadable.
    pub open_calls: Option<Vec<OpenCall>>,
    /// `None`: there is nobody above it, so the owner gets a card.
    pub supervisor: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Episode {
    first_seen: f64,
    last_seen: f64,
    seen_ticks: u32,
    alerted_at: Option<f64>,
    /// The awake time of a tool call, as far as it was watched.
    #[serde(default)]
    elapsed: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Stuck {
    episodes: BTreeMap<String, Episode>,
}

#[derive(Debug)]
pub struct StuckAlert {
    pub key: String,
    pub to: Option<String>,
    /// A `blocked` line.
    pub text: String,
}

impl Health {
    /// The ids of the rows the fallback sent.
    pub(super) fn sent(&self) -> &[String] {
        &self.sent
    }
}

impl Stuck {
    /// The alert of `key` left: its episode says nothing more.
    pub fn sent(&mut self, key: &str, now: f64) {
        if let Some(e) = self.episodes.get_mut(key) {
            e.alerted_at = Some(now);
        }
    }
}

/// A permission prompt for 5 minutes or a tool call for 15: one alert for each episode. The
/// caller calls [`Stuck::sent`] for what left; the rest comes back on the next look.
pub fn stuck(state: &mut Stuck, coordinators: &[Coordinator], now: f64) -> Vec<StuckAlert> {
    let mut old = std::mem::take(&mut state.episodes);
    let mut out = Vec::new();
    for c in coordinators {
        // (key, start, limit, what, may alert)
        let mut found: Vec<(String, Option<f64>, f64, String, bool)> = Vec::new();
        // What could not be read keeps its episodes, and so their clocks.
        let (perm, tool) = (format!("perm:{}:", c.id), format!("tool:{}:", c.id));
        let mut keep = |prefix: &str| {
            let keys: Vec<String> = old
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect();
            for k in keys {
                if let Some(e) = old.remove(&k) {
                    state.episodes.insert(k, e);
                }
            }
        };
        let Some(permissions) = &c.permissions else {
            keep(&perm);
            keep(&tool);
            continue;
        };
        if permissions.is_empty() && c.running && c.open_calls.is_none() {
            keep(&tool);
        }
        for p in permissions {
            if !QUESTION_TOOLS.contains(&p.tool.as_str()) {
                let key = format!("perm:{}:{}", c.id, p.id);
                found.push((key, p.since, STUCK_PERMISSION, p.tool.clone(), true));
            }
        }
        if permissions.is_empty() && c.running {
            let mut calls: Vec<_> = c
                .open_calls
                .iter()
                .flatten()
                .filter(|o| {
                    !SUBAGENT_TOOLS.contains(&o.tool.as_str())
                        && !QUESTION_TOOLS.contains(&o.tool.as_str())
                })
                .collect();
            calls.sort_by(|a, b| a.since.total_cmp(&b.since));
            // Every open call has its clock; only the oldest one alerts.
            for (i, o) in calls.into_iter().enumerate() {
                let what = format!("{}: {}", o.tool, cut(&o.detail, 120));
                found.push((
                    format!("tool:{}:{}", c.id, o.id),
                    Some(o.since),
                    STUCK_TOOL,
                    what,
                    i == 0,
                ));
            }
        }
        for (key, start, limit, what, alertable) in found {
            let mut e = old.remove(&key).unwrap_or(Episode {
                first_seen: now,
                last_seen: now,
                ..Episode::default()
            });
            let since = (now - e.last_seen).max(0.0);
            let gap = since > TICK_GAP;
            e.seen_ticks = if gap { 1 } else { e.seen_ticks + 1 };
            e.last_seen = now;
            let tool = key.starts_with("tool:");
            // A tool call counts awake time: not the approval wait, not a host sleep.
            if tool && !gap {
                e.elapsed += since;
            }
            let age = if tool {
                e.elapsed
            } else {
                now - start.unwrap_or(e.first_seen).min(e.first_seen)
            };
            let due = alertable && age >= limit && e.seen_ticks >= 2 && e.alerted_at.is_none();
            if due {
                let who = format!("{} ({})", c.title, c.id.chars().take(8).collect::<String>());
                let minutes = age as i64 / 60;
                let text = if tool {
                    format!(
                        "[blocked] {who} has an open tool call for {minutes}m ({what}). Check if it hangs."
                    )
                } else {
                    format!(
                        "[blocked] {who} waits on a permission prompt for {minutes}m ({what}). Only the owner can answer this prompt."
                    )
                };
                out.push(StuckAlert {
                    key: key.clone(),
                    to: c.supervisor.clone(),
                    text,
                });
            }
            state.episodes.insert(key, e);
        }
    }
    out
}

pub use super::prompts::{PromptAlert, PromptAlerts, Record, Session, unanswered};

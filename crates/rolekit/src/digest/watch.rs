//! What the digest tick cannot see of itself: a silent tick, a stuck coordinator and a human
//! prompt that got no answer. Each is a rule over what the caller read.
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
/// A prompt with no answer in an idle session alerts after this.
pub const PROMPT_WAIT: f64 = 180.0;
/// A long subagent wait is normal.
pub const SUBAGENT_TOOLS: [&str; 3] = ["Agent", "Task", "TaskOutput"];
/// Waiting on the owner is not stuck.
pub const QUESTION_TOOLS: [&str; 4] = [
    "AskUserQuestion",
    "ExitPlanMode",
    "ask_question",
    "request_user_input_async",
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

#[derive(Clone, Debug)]
pub struct Permission {
    pub id: String,
    pub tool: String,
    pub since: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct OpenCall {
    pub id: String,
    pub since: f64,
    pub tool: String,
    pub detail: String,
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
        // (key, start, limit, what)
        let mut found: Vec<(String, Option<f64>, f64, String)> = Vec::new();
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
                found.push((key, p.since, STUCK_PERMISSION, p.tool.clone()));
            }
        }
        if permissions.is_empty() && c.running {
            let call = c
                .open_calls
                .iter()
                .flatten()
                .filter(|o| {
                    !SUBAGENT_TOOLS.contains(&o.tool.as_str())
                        && !QUESTION_TOOLS.contains(&o.tool.as_str())
                })
                .min_by(|a, b| a.since.total_cmp(&b.since));
            if let Some(o) = call {
                let what = format!("{}: {}", o.tool, cut(&o.detail, 120));
                found.push((
                    format!("tool:{}:{}", c.id, o.id),
                    Some(o.since),
                    STUCK_TOOL,
                    what,
                ));
            }
        }
        for (key, start, limit, what) in found {
            let mut e = old.remove(&key).unwrap_or(Episode {
                first_seen: now,
                last_seen: now,
                ..Episode::default()
            });
            let gap = now - e.last_seen > TICK_GAP;
            e.seen_ticks = if gap { 1 } else { e.seen_ticks + 1 };
            e.last_seen = now;
            let tool = key.starts_with("tool:");
            // A tool call keeps its own clock: not the approval wait, not a host sleep.
            if tool && gap {
                e.first_seen = now;
            }
            let age = if tool {
                now - e.first_seen
            } else {
                now - start.unwrap_or(e.first_seen).min(e.first_seen)
            };
            let due = age >= limit && e.seen_ticks >= 2 && e.alerted_at.is_none();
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

/// One entry of a session timeline, as its adapter reads it. A decision press that lands in a
/// session is a `Prompt`.
#[derive(Clone, Debug)]
pub enum Record {
    Prompt {
        id: String,
        at: f64,
        text: String,
    },
    Answer {
        at: f64,
    },
    Blocked {
        id: String,
        at: f64,
        text: String,
        reason: String,
    },
}

impl Record {
    pub fn prompt(id: &str, at: f64, text: &str) -> Record {
        Record::Prompt {
            id: id.into(),
            at,
            text: text.into(),
        }
    }
    pub fn answer(at: f64) -> Record {
        Record::Answer { at }
    }
    pub fn blocked(id: &str, at: f64, text: &str, reason: &str) -> Record {
        Record::Blocked {
            id: id.into(),
            at,
            text: text.into(),
            reason: reason.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub running: bool,
    /// When the session last went idle, when the adapter knows it.
    pub idle_since: Option<f64>,
    /// In time order.
    pub records: Vec<Record>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PromptAlerts {
    sent: Vec<String>,
}

impl PromptAlerts {
    pub fn sent(&mut self, key: &str) {
        self.sent.push(key.to_string());
    }
}

#[derive(Debug)]
pub struct PromptAlert {
    pub key: String,
    /// An `urgent` line.
    pub text: String,
}

/// One `urgent` for each prompt that got no answer: a prompt a hook blocked at once; the newest
/// prompt of a session once it has been idle for 3 minutes with no assistant turn after it.
pub fn unanswered(seen: &mut PromptAlerts, sessions: &[Session], now: f64) -> Vec<PromptAlert> {
    let mut out = Vec::new();
    for s in sessions {
        let mut due: Vec<(&str, &str, &str)> = Vec::new();
        let mut newest: Option<(&str, f64, &str)> = None;
        for r in &s.records {
            match r {
                Record::Prompt { id, at, text } => newest = Some((id, *at, text)),
                // A turn with no prompt before it answers a worker message, not the human.
                Record::Answer { .. } => {
                    if newest.take().is_some() {
                        due.clear();
                    }
                }
                // The newest attempt, and it alerts now: the prompt record beside it, which can
                // carry another id, must not alert again.
                Record::Blocked {
                    id, text, reason, ..
                } => {
                    newest = None;
                    due.push((id, text, reason));
                }
            }
        }
        if let Some((id, at, text)) = newest
            && !s.running
            && now - s.idle_since.map_or(at, |i| i.max(at)) >= PROMPT_WAIT
        {
            due.push((
                id,
                text,
                "no assistant turn after it and the session is idle",
            ));
        }
        for (id, text, reason) in due {
            let key = format!("{}:{id}", s.id);
            if seen.sent.contains(&key) || out.iter().any(|a: &PromptAlert| a.key == key) {
                continue;
            }
            let line = text.lines().map(str::trim).find(|l| !l.is_empty());
            let first = cut(line.unwrap_or(""), 120);
            out.push(PromptAlert {
                text: format!("[urgent] {}: \"{first}\" has no answer: {reason}", s.title),
                key,
            });
        }
    }
    out
}

//! A human prompt that got no answer: a rule over the timeline the caller read. Only the human
//! counts: a message from another session or from a machine is nobody waiting, unless a hook
//! blocked it.
use super::text::cut;
use serde::{Deserialize, Serialize};

/// A prompt with no answer in an idle session alerts after this.
pub const PROMPT_WAIT: f64 = 180.0;
/// A prompt that starts with one of these came from a machine.
const MACHINE: [&str; 10] = [
    "<paseo-system",
    "<paseo-message",
    "<system-reminder",
    "<task-notification",
    "<local-command",
    "Stop hook feedback",
    "Resume: the session limit has reset",
    "Inbox (",
    "rolekit row ",
    "ALARM:",
];
/// The first line of a digest or of its fallback, under whatever name the digest has.
const DIGEST: [&str; 2] = [" item(s). Full list: ", " waiting item(s), ungrouped:"];
/// `[tag …]` openings of a machine line.
const TAGS: [&str; 16] = [
    "cos", "report", "am", "pm", "pa", "worker", "proxy", "orphans", "inbox", "watch", "night",
    "blocked", "status", "decision", "urgent", "digest",
];
/// A choice the human made in a decision list is the human.
const DECIDED: [&str; 2] = ["Approved in Decisions:", "Answered in Decisions:"];
const SUMMARY: &str = "<chat-history-summary>";
const SUMMARY_END: &str = "</chat-history-summary>";

#[derive(Clone, Copy, PartialEq)]
enum From {
    Human,
    Agent,
    Machine,
}

/// The prompt without its leading chat summaries, whose body quotes machine tags. A summary alone,
/// or one cut before its end, stays: that is the human's carried-over prompt.
fn own_words(text: &str) -> &str {
    let mut s = text.trim();
    while s.starts_with(SUMMARY) {
        let Some(end) = s.find(SUMMARY_END) else {
            break;
        };
        s = s[end + SUMMARY_END.len()..].trim_start();
    }
    if s.is_empty() { text.trim() } else { s }
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

fn from(text: &str) -> From {
    let s = own_words(text);
    if s.starts_with(SUMMARY) || DECIDED.iter().any(|p| s.starts_with(p)) {
        return From::Human;
    }
    if s.contains("<paseo-message kind=\"agent-message\"") {
        return From::Agent;
    }
    let tagged = s.strip_prefix('[').is_some_and(|r| {
        let tag: String = r
            .chars()
            .take_while(|c| !matches!(c, ' ' | ']'))
            .collect::<String>()
            .to_lowercase();
        TAGS.contains(&tag.as_str())
    });
    let digest = DIGEST.iter().any(|d| first_line(s).contains(d));
    match s.is_empty() || tagged || digest || MACHINE.iter().any(|p| s.starts_with(p)) {
        true => From::Machine,
        false => From::Human,
    }
}

/// One entry of a session timeline, as its adapter reads it. A decision press that lands in a
/// session is a `Prompt`.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// The turn ended on a usage limit, which has its own card and resume.
    LimitStop,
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
/// human prompt of a session once it has been idle for 3 minutes with no assistant turn after it.
/// The blocked messages of other sessions alert once for an episode.
pub fn unanswered(seen: &mut PromptAlerts, sessions: &[Session], now: f64) -> Vec<PromptAlert> {
    let mut out: Vec<PromptAlert> = Vec::new();
    for s in sessions {
        // (id, text, reason, from another session)
        let mut due: Vec<(&str, &str, &str, bool)> = Vec::new();
        let mut newest: Option<(&str, f64, &str)> = None;
        for r in &s.records {
            match r {
                // Cancelled by the human: nothing waits for an answer.
                Record::Prompt { text, .. } if text.trim().starts_with("[Request interrupted") => {
                    newest = None;
                }
                Record::Prompt { id, at, text } => {
                    if from(text) == From::Human {
                        newest = Some((id, *at, text));
                    }
                }
                Record::LimitStop => newest = None,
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
                    let who = from(text);
                    if who == From::Machine || (who == From::Agent && due.iter().any(|d| d.3)) {
                        continue;
                    }
                    let beside = |n: &(&str, f64, &str)| {
                        first_line(own_words(n.2)) == first_line(own_words(text))
                    };
                    if newest.as_ref().is_some_and(beside) {
                        newest = None;
                    }
                    due.push((id, text, reason, who == From::Agent));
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
                false,
            ));
        }
        for (id, text, reason, agent) in due {
            let key = format!("{}:{id}", s.id);
            if seen.sent.contains(&key) || out.iter().any(|a| a.key == key) {
                continue;
            }
            let first = cut(first_line(own_words(text)), 120);
            let text = match agent {
                true => format!(
                    "[urgent] {}: messages to this session are blocked by a hook: {reason}",
                    s.title
                ),
                false => format!("[urgent] {}: \"{first}\" has no answer: {reason}", s.title),
            };
            out.push(PromptAlert { key, text });
        }
    }
    out
}

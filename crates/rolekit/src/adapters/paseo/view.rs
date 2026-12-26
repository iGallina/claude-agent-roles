//! A session as the watch rules need it, read from the agent record of `paseo` and from the
//! transcript of its provider. Only a Claude transcript is read; a session with none has no open
//! call and no prompt.
use crate::clock;
use crate::digest::watch::{
    OpenCall, Permission, QUESTION_TOOLS, Record, SUBAGENT_TOOLS, SessionView, Turn,
};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The tail of a transcript that is read.
const TAIL: u64 = 1_000_000;
/// A user turn that starts with one of these was written by the harness.
const HARNESS: [&str; 5] = [
    "<",
    "[Request interrupted",
    "Another Claude session sent a message",
    "This session is being continued",
    "Goal check-in:",
];

fn text_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn seconds(stamp: Option<&str>) -> Option<f64> {
    let s = stamp?;
    // Fractions of a second are dropped.
    let whole = match s.split_once('.') {
        Some((head, tail)) => format!(
            "{head}{}",
            tail.trim_start_matches(|c: char| c.is_ascii_digit())
        ),
        None => s.to_string(),
    };
    clock::parse_rfc3339(&whole).map(|t| t as f64)
}

fn blocks(entry: &Value) -> &[Value] {
    entry
        .pointer("/message/content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The words of a user turn; `None` for a tool result.
fn prompt_text(entry: &Value) -> Option<String> {
    let content = entry.pointer("/message/content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    let blocks = content.as_array()?;
    if blocks
        .iter()
        .any(|b| text_of(b, "type") == Some("tool_result"))
    {
        return None;
    }
    let words: Vec<&str> = blocks
        .iter()
        .filter(|b| text_of(b, "type") == Some("text"))
        .filter_map(|b| text_of(b, "text"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

fn flag(entry: &Value, key: &str) -> bool {
    entry.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The unanswered tool calls of the current turn, oldest first. A new prompt ends the older ones.
fn open_calls(entries: &[Value]) -> Vec<OpenCall> {
    let mut calls: Vec<OpenCall> = Vec::new();
    for e in entries {
        if flag(e, "isSidechain") || flag(e, "isMeta") {
            continue;
        }
        if text_of(e, "type") == Some("user") && prompt_text(e).is_some() {
            calls.clear();
        }
        for x in blocks(e) {
            match text_of(x, "type") {
                Some("tool_result") => {
                    let id = text_of(x, "tool_use_id").unwrap_or_default();
                    calls.retain(|c| c.id != id);
                }
                Some("tool_use") => {
                    let tool = text_of(x, "name").unwrap_or_default();
                    if SUBAGENT_TOOLS.contains(&tool) || QUESTION_TOOLS.contains(&tool) {
                        continue;
                    }
                    let Some(since) = seconds(text_of(e, "timestamp")) else {
                        continue;
                    };
                    let input =
                        |key: &str| x.pointer(&format!("/input/{key}")).and_then(Value::as_str);
                    calls.push(OpenCall {
                        id: text_of(x, "id").unwrap_or_default().to_string(),
                        since,
                        tool: tool.to_string(),
                        detail: input("command")
                            .or_else(|| input("file_path"))
                            .unwrap_or_default()
                            .to_string(),
                    });
                }
                _ => {}
            }
        }
    }
    calls.sort_by(|a, b| a.since.total_cmp(&b.since));
    calls
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// A prompt that a hook refused: its words and the reason.
fn blocked(e: &Value) -> Option<Record> {
    let content = text_of(e, "content").unwrap_or_default();
    let ending = e.pointer("/promptSubmitEnding/ending");
    let by_hook = ending.and_then(|v| text_of(v, "kind")) == Some("blocked_by_hook");
    if !by_hook && !content.to_lowercase().contains("operation blocked by hook") {
        return None;
    }
    let (head, prompt) = content
        .split_once("Original prompt:")
        .unwrap_or((content, ""));
    let prompt = match prompt.trim() {
        "" => "(no prompt text)",
        p => p,
    };
    let mut reason = first_line(
        ending
            .and_then(|v| text_of(v, "reason"))
            .unwrap_or_default(),
    );
    if reason.is_empty() {
        let lines = head.lines().map(str::trim).filter(|l| !l.is_empty());
        reason = lines
            .clone()
            .find(|l| !l.to_lowercase().contains("operation blocked by hook"))
            .or_else(|| lines.clone().next())
            .unwrap_or("operation blocked by hook");
    }
    let at = seconds(text_of(e, "timestamp")).unwrap_or_default();
    let id = text_of(e, "uuid")
        .map(String::from)
        .unwrap_or_else(|| format!("blocked:{}", at as i64));
    Some(Record::blocked(&id, at, prompt, reason))
}

/// Whether the transcript still sits on a usage-limit stop.
fn limit_stop(entries: &[Value]) -> bool {
    let mut stopped = false;
    for e in entries {
        if text_of(e, "error") == Some("rate_limit") {
            stopped = true;
            continue;
        }
        let answered = text_of(e, "type") == Some("assistant") && !flag(e, "isApiErrorMessage");
        let human = text_of(e, "type") == Some("user")
            && prompt_text(e)
                .is_some_and(|t| !HARNESS.iter().any(|p| t.trim_start().starts_with(p)));
        if answered || human {
            stopped = false;
        }
    }
    stopped
}

/// The prompt timeline: prompts, answering turns, refused prompts and a standing limit stop.
fn records(entries: &[Value]) -> Vec<Record> {
    let mut out = Vec::new();
    for e in entries {
        if [
            "isSidechain",
            "isMeta",
            "isCompactSummary",
            "isVisibleInTranscriptOnly",
        ]
        .iter()
        .any(|k| flag(e, k))
        {
            continue;
        }
        let at = seconds(text_of(e, "timestamp")).unwrap_or_default();
        match text_of(e, "type") {
            Some("assistant") => {
                let synthetic =
                    e.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>");
                if !synthetic && !flag(e, "isApiErrorMessage") {
                    out.push(Record::answer(at));
                }
            }
            Some("system") => out.extend(blocked(e)),
            Some("user") => {
                let human = match e.get("origin") {
                    None | Some(Value::Null) => true,
                    Some(o) => o.is_object() && matches!(text_of(o, "kind"), None | Some("human")),
                };
                let Some(text) = prompt_text(e) else {
                    continue;
                };
                // An interrupt cancels the prompt before it, whoever wrote the entry.
                if !human && !text.trim_start().starts_with("[Request interrupted") {
                    continue;
                }
                let id = text_of(e, "uuid").map(String::from).unwrap_or_else(|| {
                    let head: String = first_line(&text).chars().take(40).collect();
                    format!("human:{}:{head}", at as i64)
                });
                out.push(Record::prompt(&id, at, &text));
            }
            _ => {}
        }
    }
    if limit_stop(entries) {
        out.push(Record::LimitStop);
    }
    out
}

/// The newest answering turn: its last entry, its last words and when its prompt arrived; and
/// whether `entries` hold that prompt. Without it the turn starts at the first entry: a later start
/// than the true one can tell a stop twice, and never loses it.
fn last_turn(entries: &[Value]) -> (Option<Turn>, bool) {
    let mut started = entries
        .iter()
        .find_map(|e| seconds(text_of(e, "timestamp")))
        .unwrap_or_default();
    let mut asked = false;
    let mut turn: Option<Turn> = None;
    for e in entries {
        if flag(e, "isSidechain") || flag(e, "isMeta") {
            continue;
        }
        let at = seconds(text_of(e, "timestamp")).unwrap_or_default();
        let synthetic = e.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>");
        match text_of(e, "type") {
            Some("user") if prompt_text(e).is_some() => (started, asked) = (at, true),
            Some("assistant") if !synthetic && !flag(e, "isApiErrorMessage") => {
                let said: Vec<&str> = blocks(e)
                    .iter()
                    .filter_map(|b| text_of(b, "text"))
                    .collect();
                let before = turn.take().filter(|t| t.started == started);
                turn = Some(Turn {
                    id: text_of(e, "uuid")
                        .map(String::from)
                        .unwrap_or_else(|| format!("turn:{at}")),
                    started,
                    said: match said.is_empty() {
                        true => before.map(|t| t.said).unwrap_or_default(),
                        false => said.join(" "),
                    },
                });
            }
            _ => {}
        }
    }
    (turn, asked)
}

/// The newest answering turn of a transcript. A turn that is longer than the tail is read further
/// back, until its prompt is found.
fn newest_turn(at: &Path) -> Option<Turn> {
    let size = std::fs::metadata(at).ok()?.len();
    let mut span = TAIL;
    loop {
        let (turn, asked) = last_turn(&tail(at, span)?);
        if asked || span >= size || turn.is_none() {
            return turn;
        }
        span = span.saturating_mul(4);
    }
}

/// The entries in the last `span` bytes of a transcript; `None` when it cannot be read.
fn tail(at: &Path, span: u64) -> Option<Vec<Value>> {
    let mut file = std::fs::File::open(at).ok()?;
    let from = file.metadata().ok()?.len().saturating_sub(span);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).ok()?;
    let text = String::from_utf8_lossy(&raw);
    // A tail that starts inside a line drops that line.
    let lines = text.lines().skip(usize::from(from > 0));
    Some(lines.filter_map(|l| serde_json::from_str(l).ok()).collect())
}

fn dirs(at: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(at) else {
        return Vec::new();
    };
    read.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect()
}

/// The record that `paseo` keeps of an agent, under `<user home>/.paseo/agents/<project>/`.
fn record(user_home: &Path, agent: &str) -> Option<Value> {
    let name = format!("{agent}.json");
    dirs(&user_home.join(".paseo/agents"))
        .into_iter()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
}

/// The transcript of the record, under any `<user home>/.claude*/projects/`.
fn transcript(user_home: &Path, record: &Value) -> Option<PathBuf> {
    let session = record.pointer("/persistence/sessionId")?.as_str()?;
    let slug: String = text_of(record, "cwd")?
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    dirs(user_home)
        .into_iter()
        .filter(|d| {
            d.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(".claude"))
        })
        .map(|d| {
            d.join("projects")
                .join(&slug)
                .join(format!("{session}.jsonl"))
        })
        .find(|p| p.is_file())
}

/// The words that reached a session in one entry: a prompt, or a message held for its turn end.
/// A tool result and the session's own words are not arrivals.
fn arrival(e: &Value) -> Option<String> {
    match text_of(e, "type")? {
        "user" => prompt_text(e),
        "queue-operation" => text_of(e, "content").map(String::from),
        "attachment" => {
            let prompt = e.pointer("/attachment/prompt")?;
            match prompt.as_str() {
                Some(s) => Some(s.to_string()),
                None => Some(
                    prompt
                        .as_array()?
                        .iter()
                        .filter_map(|b| text_of(b, "text"))
                        .collect(),
                ),
            }
        }
        _ => None,
    }
}

/// `None`: the session has no transcript that can be read.
pub(super) fn landed(user_home: &Path, agent: &str, text: &str, since: f64) -> Option<bool> {
    let entries = tail(&transcript(user_home, &record(user_home, agent)?)?, TAIL)?;
    Some(entries.iter().any(|e| {
        seconds(text_of(e, "timestamp")).is_some_and(|at| at >= since)
            && arrival(e).is_some_and(|said| said.contains(text.trim()))
    }))
}

/// `permits`: the output of `paseo permit ls --json`; `None` when it could not be read. `None` as
/// a result: `paseo` keeps no record of the agent.
pub(super) fn view(
    user_home: &Path,
    agent: &str,
    permits: Option<&str>,
    background: u64,
) -> Option<SessionView> {
    let record = record(user_home, agent)?;
    let running = matches!(
        text_of(&record, "lastStatus"),
        Some("running" | "initializing")
    );
    let last_activity = seconds(text_of(&record, "lastActivityAt"));
    let since = (text_of(&record, "attentionReason") == Some("permission"))
        .then(|| seconds(text_of(&record, "attentionTimestamp")))
        .flatten();
    let permissions = permits
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| v.as_array().cloned())
        .map(|rows| {
            rows.iter()
                .filter(|r| text_of(r, "agentId") == Some(agent))
                .map(|r| Permission {
                    id: text_of(r, "id").unwrap_or_default().to_string(),
                    tool: text_of(r, "name").unwrap_or("tool").to_string(),
                    since,
                })
                .collect()
        });
    let path = transcript(user_home, &record);
    let entries = match &path {
        Some(path) => tail(path, TAIL),
        None => Some(Vec::new()),
    };
    Some(SessionView {
        title: text_of(&record, "title").map(String::from),
        running,
        idle_since: last_activity.filter(|_| !running),
        last_activity,
        permissions,
        open_calls: entries.as_deref().map(open_calls),
        records: entries.as_deref().map(records),
        turn: path.as_deref().and_then(newest_turn),
        background,
    })
}

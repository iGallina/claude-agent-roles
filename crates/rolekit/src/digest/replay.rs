//! Replay a recorded or invented timeline through the rules: no store, no sends. The same file can
//! drive another implementation, so two can be compared delivery by delivery.
use super::{Answer, AnswerItem, BatchRow, Config, Engine, Host, Msg, PrState, Pre, Route, render};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub struct Row {
    #[serde(flatten)]
    pub msg: Msg,
    /// The count of ticks done before this row arrived.
    #[serde(default)]
    pub from_tick: usize,
}

/// Something done just before tick `tick`.
#[derive(Deserialize)]
pub struct Action {
    pub tick: usize,
    /// `close`, `waiting` or `pr`.
    pub act: String,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub state: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Timeline {
    pub config: Config,
    pub rows: Vec<Row>,
    pub ticks: Vec<f64>,
    /// `[start, end)` times in which the holder is in a turn.
    pub busy: Vec<(f64, f64)>,
    /// `join_by_task` or absent.
    pub model: Option<String>,
    pub actions: Vec<Action>,
}

#[derive(Serialize)]
pub struct Sent {
    pub at: f64,
    pub text: String,
}

#[derive(Serialize)]
pub struct Outcome {
    pub rows: usize,
    pub delivered: usize,
    pub undelivered: usize,
    pub sends: Vec<Sent>,
    /// The full list after the last tick.
    pub current: String,
}

struct Recorder<'a> {
    now: f64,
    busy: &'a [(f64, f64)],
    sends: Vec<Sent>,
}

impl Host for Recorder<'_> {
    fn free(&mut self) -> bool {
        !self
            .busy
            .iter()
            .any(|(a, b)| *a <= self.now && self.now < *b)
    }
    fn send(&mut self, text: &str, _route: Route) -> Result<(), String> {
        self.sends.push(Sent {
            at: self.now,
            text: text.to_string(),
        });
        Ok(())
    }
    fn alert(&mut self, _alert: &super::Alert) -> bool {
        true
    }
    fn log(&mut self, _line: &str) {}
}

/// A model that answers validly: items of one project and one task join.
fn join_by_task(batch: &[BatchRow]) -> Answer {
    let mut order: Vec<(String, String)> = Vec::new();
    let mut groups: BTreeMap<(String, String), Vec<&BatchRow>> = BTreeMap::new();
    for b in batch {
        let subject = if b.task.is_empty() { &b.id } else { &b.task };
        let key = (b.project.clone(), subject.clone());
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(b);
    }
    let items = order
        .iter()
        .map(|k| AnswerItem {
            message_ids: groups[k]
                .iter()
                .flat_map(|b| b.message_ids.clone())
                .collect(),
            title: groups[k][0].title.clone(),
            ask: groups[k][0].ask.clone(),
        })
        .collect();
    Answer {
        items,
        input_tokens: 0,
    }
}

fn act(engine: &mut Engine, a: &Action, now: f64) {
    if a.act == "pr" {
        engine.set_pr(&a.reference, PrState::new(&a.state, now));
        return;
    }
    let ids: Vec<String> = engine
        .state
        .items
        .iter()
        .filter(|i| !i.closed && i.task == a.task && i.kind == a.kind)
        .map(|i| i.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let done = match a.act.as_str() {
        "close" => engine.close(&ids).map(|_| ()),
        _ => engine.mark_waiting(&ids),
    };
    done.expect("the ids come from the items");
}

pub fn run(mut timeline: Timeline) -> Outcome {
    let mut engine = Engine::new(timeline.config.clone());
    let rows = timeline.rows.len();
    let mut waiting = std::mem::take(&mut timeline.rows).into_iter().peekable();
    let mut host = Recorder {
        now: 0.0,
        busy: &timeline.busy,
        sends: Vec::new(),
    };
    for (i, &now) in timeline.ticks.iter().enumerate() {
        while let Some(row) = waiting.next_if(|r| r.from_tick <= i) {
            engine.add(row.msg);
        }
        for a in timeline.actions.iter().filter(|a| a.tick == i) {
            act(&mut engine, a, now);
        }
        host.now = now;
        let pre = timeline
            .model
            .as_deref()
            .filter(|_| host.free())
            .and_then(|_| engine.plan(now))
            .map(|batch| Pre::ok(join_by_task(&batch)));
        engine.tick(now, pre, &mut host);
    }
    let undelivered = engine.undelivered().len();
    Outcome {
        rows,
        delivered: rows - undelivered,
        undelivered,
        current: render::current(&engine),
        sends: host.sends,
    }
}

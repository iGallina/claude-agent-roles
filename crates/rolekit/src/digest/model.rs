//! The model as one optional function: it joins items on one subject and writes a title and an
//! ask. Code checks the answer and groups by itself when the answer does not check out.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One item as the model sees it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchRow {
    pub id: String,
    pub message_ids: Vec<String>,
    pub project: String,
    pub kind: String,
    pub task: String,
    pub title: String,
    pub ask: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnswerItem {
    pub message_ids: Vec<String>,
    pub title: String,
    pub ask: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Answer {
    pub items: Vec<AnswerItem>,
    #[serde(default)]
    pub input_tokens: u64,
}

pub trait Model {
    fn join(&mut self, batch: &[BatchRow]) -> Result<Answer, String>;
}

/// What the model call gave before the lock.
pub struct Pre {
    pub answer: Result<Answer, String>,
}

impl Pre {
    pub fn ok(answer: Answer) -> Pre {
        Pre { answer: Ok(answer) }
    }
    pub fn failed(why: impl Into<String>) -> Pre {
        Pre {
            answer: Err(why.into()),
        }
    }
}

/// Usable when every message id of the batch sits in exactly one answer item, no id is unknown, no
/// item of the batch is split, and each title and ask has text.
pub fn validate(batch: &[BatchRow], answer: &Answer) -> Result<(), String> {
    if answer.items.is_empty() {
        return Err("no items list".into());
    }
    let known: BTreeSet<&str> = batch
        .iter()
        .flat_map(|b| b.message_ids.iter().map(String::as_str))
        .collect();
    let mut place: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, item) in answer.items.iter().enumerate() {
        if item.message_ids.is_empty() {
            return Err("an item has no message_ids".into());
        }
        if item.title.trim().is_empty() || item.ask.trim().is_empty() {
            return Err("an item has no title or ask".into());
        }
        for m in &item.message_ids {
            if !known.contains(m.as_str()) {
                return Err(format!("unknown message id {m}"));
            }
            if place.insert(m, i).is_some() {
                return Err(format!("message id {m} is in two items"));
            }
        }
    }
    if let Some(miss) = known.iter().find(|m| !place.contains_key(*m)) {
        return Err(format!("message id {miss} is in no item"));
    }
    for b in batch {
        let places: BTreeSet<usize> = b.message_ids.iter().map(|m| place[m.as_str()]).collect();
        if places.len() > 1 {
            return Err(format!("item {} is split", b.id));
        }
    }
    Ok(())
}

//! Still valid at delivery: an item closes by id or by key, an ask can wait for the owner, and a
//! closed item is not rendered.
use super::ASKS;
use super::engine::Engine;
use super::text::flat;
use crate::error::{Fail, NONE, Res};

/// What a close by key did: closed item ids, and `(id, ask)` it left open because no digest has
/// printed that ask.
#[derive(Debug, Default)]
pub struct ByKey {
    pub closed: Vec<String>,
    pub left_open: Vec<(String, String)>,
}

fn task_key(task: Option<&str>) -> String {
    let mut t = flat(task.unwrap_or("")).to_lowercase();
    for tail in [" (derived)", " (untagged)"] {
        if let Some(head) = t.strip_suffix(tail) {
            t = head.trim().to_string();
        }
    }
    t
}

impl Engine {
    /// `(id, title)` of the open items.
    pub fn open_items(&self) -> Vec<(String, String)> {
        self.state
            .items
            .iter()
            .filter(|i| !i.closed)
            .map(|i| (i.id.clone(), self.view(i).title))
            .collect()
    }

    fn known(&self, ids: &[String]) -> Res<()> {
        let unknown: Vec<&str> = ids
            .iter()
            .filter(|id| self.item(id).is_none())
            .map(String::as_str)
            .collect();
        if ids.is_empty() || !unknown.is_empty() {
            return Err(Fail {
                code: NONE,
                msg: format!("unknown item id(s): {}", unknown.join(", ")),
            });
        }
        Ok(())
    }

    /// Closes the items. One unknown id refuses the whole call. Returns the `(id, ask)` pairs that
    /// no digest had printed.
    pub fn close(&mut self, ids: &[String]) -> Res<Vec<(String, String)>> {
        self.known(ids)?;
        let mut unseen = Vec::new();
        for item in self.state.items.iter().filter(|i| ids.contains(&i.id)) {
            unseen.extend(
                self.view(item)
                    .asks
                    .into_iter()
                    .map(|a| (item.id.clone(), a.0)),
            );
        }
        for item in &mut self.state.items {
            item.closed |= ids.contains(&item.id);
        }
        Ok(unseen)
    }

    /// Closes the item of an answered row, for an ask that names no task. An item with an ask of
    /// another row not printed yet stays open. A closed item stays as it is. Rows no tick has
    /// grouped yet are grouped first, so an answer before the tick counts.
    pub fn close_by_row(&mut self, row: &str, now: f64) -> Res<ByKey> {
        self.prepare(now, None);
        let item = self
            .state
            .items
            .iter()
            .find(|i| i.messages.iter().any(|m| m == row))
            .ok_or_else(|| Fail {
                code: NONE,
                msg: format!("no item holds row {row}"),
            })?;
        let mut out = ByKey::default();
        if item.closed {
            return Ok(out);
        }
        let unprinted = item.messages.iter().skip(item.asks_from);
        if unprinted.clone().any(|m| m != row) {
            let asks = self.view(item).asks;
            out.left_open
                .extend(asks.into_iter().map(|a| (item.id.clone(), a.0)));
            return Ok(out);
        }
        out.closed.push(item.id.clone());
        for item in &mut self.state.items {
            item.closed |= out.closed.contains(&item.id);
        }
        Ok(out)
    }

    /// Marks asks as waiting for the owner: they get no second call.
    pub fn mark_waiting(&mut self, ids: &[String]) -> Res<()> {
        self.known(ids)?;
        for item in &mut self.state.items {
            item.waiting |= ids.contains(&item.id);
        }
        Ok(())
    }

    /// An `answer` or `decision` from the coordinator to `target` closes the target's open ask
    /// items (`ASKS`) of the same task. An item with an ask not printed yet stays open.
    pub fn close_by_key(
        &mut self,
        target: &str,
        kind: &str,
        task: Option<&str>,
        keep_open: bool,
    ) -> ByKey {
        let mut out = ByKey::default();
        let want = task_key(task);
        if keep_open || !matches!(kind, "answer" | "decision") || want.is_empty() {
            return out;
        }
        for item in &self.state.items {
            let from_target = item
                .messages
                .iter()
                .any(|m| self.row(m).is_some_and(|r| r.from == target));
            if item.closed
                || !ASKS.contains(&item.kind.as_str())
                || task_key(Some(&item.task)) != want
                || !from_target
            {
                continue;
            }
            let asks = self.view(item).asks;
            match asks.is_empty() {
                true => out.closed.push(item.id.clone()),
                false => out
                    .left_open
                    .extend(asks.into_iter().map(|a| (item.id.clone(), a.0))),
            }
        }
        for item in &mut self.state.items {
            item.closed |= out.closed.contains(&item.id);
        }
        out
    }
}

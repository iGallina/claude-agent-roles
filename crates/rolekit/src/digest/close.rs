//! Still valid at delivery: an item closes by id or by key, an ask can wait for the owner, and a
//! closed item is not rendered.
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

    /// Marks asks as waiting for the owner: they get no second call.
    pub fn mark_waiting(&mut self, ids: &[String]) -> Res<()> {
        self.known(ids)?;
        for item in &mut self.state.items {
            item.waiting |= ids.contains(&item.id);
        }
        Ok(())
    }

    /// An `answer` or `decision` from the coordinator to `target` closes the target's open blocked
    /// and decision items of the same task. An item with an ask not printed yet stays open.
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
                || !matches!(item.kind.as_str(), "blocked" | "decision")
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

//! What an item says, derived from its rows and their payload text each time it is needed.
use super::engine::{Engine, Item, Meta};
use super::model::BatchRow;
use super::render::View;
use super::text::{find_link, title_and_ask};
use std::collections::BTreeMap;

impl Engine {
    /// The text of an item, derived from its rows.
    pub(crate) fn view(&self, item: &Item) -> View {
        let rows: BTreeMap<&str, &Meta> = item
            .messages
            .iter()
            .filter_map(|m| self.row(m).map(|r| (m.as_str(), r)))
            .collect();
        let mut view = View {
            id: item.id.clone(),
            kind: item.kind.clone(),
            project: item.scope.clone(),
            message_ids: item.messages.clone(),
            closed: item.closed,
            ..View::default()
        };
        let mut link_is_path = true;
        let mut asks = Vec::new();
        for (i, id) in item.messages.iter().enumerate() {
            let Some(row) = rows.get(id.as_str()) else {
                continue;
            };
            let body = self.bodies.get(id).cloned().unwrap_or_default();
            let task = row.task.as_deref();
            let (title, ask) = title_and_ask(&body.text, task, body.result.as_deref());
            let (link, pr) = find_link(&body.text, task, &row.path, &self.config.repos);
            let is_path = link == row.path;
            if i == 0 {
                view.title = title;
            }
            // A pull request or issue link is kept over a payload path.
            if i == 0 || !is_path || link_is_path {
                view.link = link.clone();
                view.pr = pr;
                link_is_path = is_path;
            }
            view.action = ask.clone();
            if i >= item.asks_from {
                asks.push((ask, link));
            }
        }
        view.asks = asks;
        view
    }

    pub(crate) fn batch(&self, ids: &[String]) -> Vec<BatchRow> {
        ids.iter()
            .filter_map(|id| self.item(id))
            .map(|i| {
                let v = self.view(i);
                let mut asks: Vec<String> = Vec::new();
                for (a, _) in v.told_asks() {
                    if !asks.contains(&a) {
                        asks.push(a);
                    }
                }
                BatchRow {
                    id: v.id,
                    message_ids: v.message_ids,
                    project: v.project,
                    kind: v.kind,
                    task: i.task.clone(),
                    title: v.title,
                    ask: asks.join("; "),
                }
            })
            .collect()
    }
}

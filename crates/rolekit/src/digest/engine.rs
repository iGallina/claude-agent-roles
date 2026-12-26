//! The tick: group the new rows into items, decide whether a digest is due, render it and mark as
//! delivered the rows it printed. What is pending is derived from the items on each tick.
use super::item::Body;
pub use super::item::{Flight, Item, Meta, Printed, State};
use super::model::{BatchRow, Pre, validate};
use super::render::{self, View};
use super::text::{ASK_MAX, TITLE_MAX, cut, norm_task};
use super::{ASKS, Config, Host, Msg, PrState, Route};
use crate::ledger::wake::KINDS;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub struct Engine {
    pub config: Config,
    pub state: State,
    pub(crate) bodies: BTreeMap<String, Body>,
}

fn norm_kind(kind: Option<&str>) -> &str {
    kind.filter(|k| KINDS.contains(k)).unwrap_or("report")
}

fn item_id(scope: &str, task: Option<&str>, kind: &str, message: &str) -> String {
    let key = task.map_or_else(
        || format!("msg:{message}"),
        |t| format!("{scope}|{t}|{kind}"),
    );
    let hash = Sha256::digest(key.as_bytes());
    let hex: String = hash.iter().take(5).map(|b| format!("{b:02x}")).collect();
    format!("c-{hex}")
}

struct Selected {
    news: Vec<String>,
    review: Vec<String>,
    second: Vec<String>,
    due: bool,
}

impl Engine {
    pub fn new(config: Config) -> Engine {
        Engine {
            config,
            state: State::default(),
            bodies: BTreeMap::new(),
        }
    }

    /// Stores one row. The next tick groups it. A repeated id is the same row.
    pub fn add(&mut self, m: Msg) {
        if self.state.rows.iter().any(|r| r.id == m.id) {
            return;
        }
        self.bodies.insert(
            m.id.clone(),
            Body {
                text: m.text,
                result: m.result,
            },
        );
        self.state.rows.push(Meta {
            id: m.id,
            at: m.at,
            from: m.from,
            scope: m.scope,
            task: m.task,
            kind: m.kind,
            path: m.path,
            delivered: false,
        });
    }

    pub fn set_pr(&mut self, reference: &str, state: PrState) {
        self.state.prs.insert(reference.to_lowercase(), state);
    }

    /// Drops the pending list: the next tick derives it from the items again.
    pub fn forget_pending(&mut self) {
        self.state.pending.clear();
    }

    pub fn beat(&mut self) {
        self.state.beat += 1;
    }

    /// Ids of the rows no digest has printed and no close has settled.
    pub fn undelivered(&self) -> Vec<String> {
        self.state
            .rows
            .iter()
            .filter(|r| !r.delivered)
            .map(|r| r.id.clone())
            .collect()
    }

    pub(crate) fn row(&self, id: &str) -> Option<&Meta> {
        self.state.rows.iter().find(|r| r.id == id)
    }

    pub(crate) fn item(&self, id: &str) -> Option<&Item> {
        self.state.items.iter().find(|i| i.id == id)
    }

    pub(crate) fn item_mut(&mut self, id: &str) -> Option<&mut Item> {
        self.state.items.iter_mut().find(|i| i.id == id)
    }

    fn pend(&mut self, id: &str, since: f64) {
        if !self.state.pending.iter().any(|p| p.0 == id) {
            self.state.pending.push((id.to_string(), since));
        }
    }

    pub(crate) fn pending_since(&self, id: &str) -> Option<f64> {
        self.state.pending.iter().find(|p| p.0 == id).map(|p| p.1)
    }

    /// Puts one row into its item (create or join).
    fn group(&mut self, row: &Meta, now: f64) {
        let kind = norm_kind(row.kind.as_deref()).to_string();
        let task = norm_task(row.task.as_deref());
        let id = item_id(&row.scope, task.as_deref(), &kind, &row.id);
        let at = match self.state.items.iter().position(|i| i.id == id) {
            Some(at) => {
                let item = &mut self.state.items[at];
                if item.closed {
                    item.closed = false;
                    item.by_answer = false;
                    item.held_alerted = false;
                }
                item.updated = now;
                item.review = false;
                item.pr_seen_open = false;
                at
            }
            None => {
                self.state.items.push(Item {
                    id: id.clone(),
                    kind: kind.clone(),
                    scope: row.scope.clone(),
                    task: task.clone().unwrap_or_default(),
                    updated: now,
                    ..Item::default()
                });
                self.state.items.len() - 1
            }
        };
        let item = &mut self.state.items[at];
        item.messages.push(row.id.clone());
        item.waiting = false;
        let Some(task) = task.filter(|_| row.kind.as_deref() == Some("answer")) else {
            self.pend(&id, row.at.min(now));
            return;
        };
        let mut reply = false;
        for other in &mut self.state.items {
            if other.id != id
                && !other.closed
                && other.scope == row.scope
                && other.task == task
                && other.kind != "answer"
            {
                other.closed = true;
                other.updated = now;
                other.by_answer = true;
                reply |= ASKS.contains(&other.kind.as_str());
            }
        }
        if reply && let Some(item) = self.item_mut(&id) {
            item.reply = true;
        }
        self.pend(&id, row.at.min(now));
    }

    /// A code item closes by its pull request only on a transition: seen open after its last
    /// message, then merged or closed.
    fn close_merged(&mut self, host: &mut dyn Host) {
        if self.state.prs.is_empty() {
            return;
        }
        for at in 0..self.state.items.len() {
            let item = &self.state.items[at];
            if item.closed {
                continue;
            }
            let Some((slug, number)) = self.view(item).pr else {
                continue;
            };
            let Some(pr) = self
                .state
                .prs
                .get(&format!("{}#{number}", slug.to_lowercase()))
            else {
                continue;
            };
            let (state, checked) = (pr.state.clone(), pr.checked);
            let item = &mut self.state.items[at];
            if state == "OPEN" && checked > item.updated && !item.pr_seen_open {
                item.pr_seen_open = true;
            } else if item.pr_seen_open && (state == "MERGED" || state == "CLOSED") {
                item.closed = true;
                host.log(&format!(
                    "digest: pr-closed {slug}#{number} ({state}): {}",
                    item.id
                ));
            }
        }
    }

    /// Groups the new rows, applies the closes and derives what the holder still has to be told.
    /// `host` is `None` for a dry run, which skips the closes by pull request.
    pub(crate) fn prepare(&mut self, now: f64, host: Option<&mut dyn Host>) {
        let grouped: BTreeSet<&str> = self
            .state
            .items
            .iter()
            .flat_map(|i| i.messages.iter().map(String::as_str))
            .collect();
        let mut new: Vec<Meta> = self
            .state
            .rows
            .iter()
            .filter(|r| !r.delivered && !grouped.contains(r.id.as_str()))
            .cloned()
            .collect();
        new.sort_by(|a, b| a.at.total_cmp(&b.at));
        for row in &new {
            self.group(row, now);
            let grouped_id = self
                .state
                .items
                .iter()
                .find(|i| i.messages.contains(&row.id))
                .map(|i| i.id.clone());
            if let Some(id) = grouped_id {
                self.state.reviewed.retain(|r| *r != id); // a change starts the days again
            }
        }
        if let Some(host) = host {
            self.close_merged(host);
        }
        let stale = (self.config.stale_days * 86400) as f64;
        for at in 0..self.state.items.len() {
            let item = &self.state.items[at];
            let (id, sig) = (item.id.clone(), item.sig());
            if item.closed && item.told.is_some() && self.pending_since(&id).is_none() {
                self.state.items[at].told = Some(sig); // closed after it was told: no wake
            }
            let item = &self.state.items[at];
            if item.told != Some(sig) || (item.review && !self.state.reviewed.contains(&id)) {
                self.pend(&id, now);
            }
            let item = &self.state.items[at];
            if !item.closed
                && !item.review
                && now - item.updated > stale
                && item.told.is_some()
                && self.pending_since(&id).is_none()
            {
                self.state.items[at].review = true;
                self.pend(&id, now);
            }
        }
    }

    /// Items closed before the holder was ever told: out of the digest. One closed by an `answer`
    /// row has no such evidence and keeps its closed line.
    fn gone(&self) -> Vec<String> {
        self.state
            .pending
            .iter()
            .filter_map(|p| self.item(&p.0))
            .filter(|i| i.closed && i.told.is_none() && !i.by_answer)
            .map(|i| i.id.clone())
            .collect()
    }

    pub(crate) fn fast(&self, item: &Item) -> bool {
        self.config.wakes(&item.kind) || item.reply
    }

    fn select(&self, now: f64) -> Selected {
        let gone = self.gone();
        let pending: Vec<(&Item, f64)> = self
            .state
            .pending
            .iter()
            .filter_map(|(id, since)| self.item(id).map(|i| (i, *since)))
            .filter(|(i, _)| {
                i.told != Some(i.sig()) || (i.review && !self.state.reviewed.contains(&i.id))
            })
            .filter(|(i, _)| !gone.contains(&i.id))
            .collect();
        let hour = (self.config.second_call_min * 60) as f64;
        let second: Vec<String> = self
            .state
            .items
            .iter()
            .filter(|i| {
                !i.closed
                    && ASKS.contains(&i.kind.as_str())
                    && !i.waiting
                    && self
                        .state
                        .asked
                        .get(&i.id)
                        .is_some_and(|at| now - at >= hour)
                    && !self.state.second.contains(&i.id)
                    && self.pending_since(&i.id).is_none()
            })
            .map(|i| i.id.clone())
            .collect();
        let (mut news, mut review) = (Vec::new(), Vec::new());
        for (i, _) in &pending {
            if i.review && !self.state.reviewed.contains(&i.id) {
                review.push(i.id.clone());
            } else {
                news.push(i.id.clone());
            }
        }
        let due = !second.is_empty()
            || news
                .iter()
                .filter_map(|id| self.item(id))
                .any(|i| self.fast(i))
            || pending
                .iter()
                .any(|(i, since)| self.config.wait(&i.kind).is_some_and(|w| now - since >= w));
        Selected {
            news,
            review,
            second,
            due,
        }
    }

    /// The batch a model call is due for, worked out on a copy: nothing changes.
    pub fn plan(&self, now: f64) -> Option<Vec<BatchRow>> {
        if self.state.send_alarm || self.state.send_failed || self.config.hours.is_some_and(|h| !h.contains(now)) {
            return None;
        }
        let mut copy = self.clone();
        copy.prepare(now, None);
        let s = copy.select(now);
        (s.due && s.news.len() >= 2).then(|| copy.batch(&s.news))
    }

    fn mark_rows(&mut self, ids: &BTreeSet<String>) {
        for row in &mut self.state.rows {
            row.delivered |= ids.contains(&row.id);
        }
    }

    /// One tick at `now`: draft, send, settle. `pre` is the model answer fetched before the lock.
    /// A caller with a store runs the three steps apart, so no lock is held during the send.
    pub fn tick(&mut self, now: f64, pre: Option<Pre>, host: &mut dyn Host) {
        let Some((flight, text)) = self.draft(now, pre, host) else {
            return;
        };
        let sent = host.send_digest(&flight.id, &text, Route::Inline);
        if let Some(alarm) = self.settle(&flight, sent, host) {
            self.state.send_alarm = host.send(&alarm, Route::Plain).is_ok();
        }
    }

    /// Everything a tick does before the send: the digest that is due now, if any.
    pub(crate) fn draft(
        &mut self,
        now: f64,
        pre: Option<Pre>,
        host: &mut dyn Host,
    ) -> Option<(Flight, String)> {
        self.prepare(now, Some(host));
        if self.config.hours.is_some_and(|h| !h.contains(now)) {
            return None;
        }
        let gone = self.gone();
        if !gone.is_empty() {
            let mut printed = BTreeSet::new();
            for id in &gone {
                if let Some(i) = self.item_mut(id) {
                    i.told = Some(i.sig());
                    printed.extend(i.messages.iter().cloned());
                }
                self.state.pending.retain(|p| p.0 != *id);
            }
            host.log(&format!(
                "digest: {} item(s) closed before the send, not in the digest",
                gone.len()
            ));
            self.mark_rows(&printed);
        }
        let s = self.select(now);
        if !s.due {
            return None;
        }
        if !host.free() {
            self.held_alert(now, &s.news, host);
            return None;
        }
        if now < self.state.send_retry_at {
            return None;
        }
        let text = self.render(&s.news, &s.review, &s.second, pre, host);
        Some((self.flight(now, s), text))
    }

    /// The reservation of the digest `s`: what it prints, under an id made of exactly that.
    fn flight(&self, now: f64, s: Selected) -> Flight {
        let printed: Vec<Printed> = s
            .news
            .iter()
            .map(|i| (false, i))
            .chain(s.review.iter().map(|i| (true, i)))
            .filter_map(|(review, id)| {
                self.item(id).map(|i| Printed {
                    item: i.id.clone(),
                    review,
                    closed: i.closed,
                    messages: i.messages.clone(),
                })
            })
            .collect();
        let hash = Sha256::digest(format!("{now}|{:?}|{printed:?}", s.second).as_bytes());
        let hex: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
        Flight {
            id: format!("d-{hex}"),
            at: now,
            second: s.second,
            printed,
        }
    }

    /// What a send's result does. `Some`: an alarm line that the caller still has to send.
    pub(crate) fn settle(
        &mut self,
        flight: &Flight,
        sent: Result<(), String>,
        host: &mut dyn Host,
    ) -> Option<String> {
        let Err(e) = sent else {
            self.state.send_alarm = false;
            self.state.send_failed = false;
            self.state.send_retry_at = 0.0;
            self.commit(flight);
            return None;
        };
        // The last line of the error is the error; the lines before it are usage text.
        let why = e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
        if !self.state.send_failed {
            host.log(&format!("digest: send failed: {why}"));
            self.state.send_failed = true;
        }
        self.state.send_retry_at = flight.at + (self.config.retry_minutes * 60) as f64;
        (!self.state.send_alarm).then(|| {
            format!(
                "ALARM: {} could not deliver the digest on route inline: {why}. Items stay queued and are retried every {} min.\n",
                self.config.name, self.config.retry_minutes
            )
        })
    }

    fn render(
        &self,
        news: &[String],
        review: &[String],
        second: &[String],
        pre: Option<Pre>,
        host: &mut dyn Host,
    ) -> String {
        let views = |ids: &[String]| -> Vec<View> {
            ids.iter()
                .filter_map(|id| self.item(id))
                .map(|i| self.view(i))
                .collect()
        };
        let fast = |id: &str| self.item(id).is_some_and(|i| self.fast(i));
        let batch = self.batch(news);
        let mut answer = None;
        if batch.len() >= 2
            && let Some(pre) = pre
        {
            match pre.answer.and_then(|a| validate(&batch, &a).map(|()| a)) {
                Ok(a) => {
                    host.log(&format!(
                        "digest: model ok, {} item(s), input_tokens={}",
                        batch.len(),
                        a.input_tokens
                    ));
                    answer = Some(a);
                }
                Err(why) => host.log(&format!("digest: model fallback to code grouping ({why})")),
            }
        }
        let news = views(news);
        let mut lines: Vec<(bool, String)> = Vec::new();
        match answer {
            Some(a) => {
                for it in a.items {
                    let members: Vec<&View> = news
                        .iter()
                        .filter(|v| v.message_ids.iter().all(|m| it.message_ids.contains(m)))
                        .collect();
                    let ask = cut(&it.ask, ASK_MAX);
                    lines.push((
                        members.iter().any(|v| fast(&v.id)),
                        render::line(&members, &cut(&it.title, TITLE_MAX), Some(&ask)),
                    ));
                }
            }
            None => {
                for v in &news {
                    lines.push((fast(&v.id), render::line(&[v], &v.title, None)));
                }
            }
        }
        let second: Vec<String> = views(second)
            .iter()
            .map(|v| render::line(&[v], &v.title, Some(&v.action)))
            .collect();
        let review: Vec<String> = views(review).iter().map(render::review_line).collect();
        let count = news.len() + review.len() + second.len();
        render::digest(&self.config, count, &second, &lines, &review)
    }

    /// The digest left: remember what was told and mark the printed rows. A row that joined an
    /// item during the send stays news.
    fn commit(&mut self, flight: &Flight) {
        self.state.second.extend(flight.second.iter().cloned());
        let mut printed = BTreeSet::new();
        for p in &flight.printed {
            let id = &p.item;
            self.state.pending.retain(|x| x.0 != *id);
            let Some(item) = self.item_mut(id) else {
                continue;
            };
            item.told = Some((p.messages.len(), p.closed));
            item.asks_from = p.messages.len();
            if item.messages.len() == p.messages.len() {
                item.reply = false;
                item.held_alerted = false;
            }
            let open_ask = !p.review && !item.closed && ASKS.contains(&item.kind.as_str());
            printed.extend(p.messages.iter().cloned());
            if open_ask {
                self.state.asked.insert(id.clone(), flight.at); // the hour starts at its delivery
                self.state.second.retain(|x| x != id);
            }
            if p.review {
                self.state.reviewed.push(id.clone());
            }
        }
        self.mark_rows(&printed);
    }
}

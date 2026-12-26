//! The three steps of a send: draft the digest that is due, send it, settle what the send did.
use super::engine::{Engine, Selected};
use super::item::{Flight, Printed};
use super::model::Pre;
use super::{ASKS, Host, Route, SendError};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

impl Engine {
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
                    i.asks_from = i.messages.len(); // a reopen must not bring an old ask back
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
            generation: 0,
            second: s.second,
            printed,
        }
    }

    /// What a send's result does. `Some`: an alarm line that the caller still has to send.
    pub(crate) fn settle(
        &mut self,
        flight: &Flight,
        sent: Result<(), SendError>,
        host: &mut dyn Host,
    ) -> Option<String> {
        let Err(SendError::Failed(e) | SendError::Unknown(e)) = sent else {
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
        for row in &mut self.state.rows {
            if printed.contains(&row.id) {
                row.printed = Some(flight.generation);
            }
        }
    }
}

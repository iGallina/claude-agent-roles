//! The one alert to the owner when a busy holder keeps a fast item waiting too long.
use super::engine::Engine;
use super::{Alert, Host};

impl Engine {
    /// One alert to the owner for each episode in which the busy holder holds a fast item too long.
    pub(crate) fn held_alert(&mut self, now: f64, news: &[String], host: &mut dyn Host) {
        let limit = (self.config.held_min * 60) as f64;
        let opened = self.config.hours.and_then(|h| h.window_start(now));
        let held: Vec<(String, f64, bool)> = news
            .iter()
            .filter_map(|id| self.item(id))
            .filter(|i| self.fast(i))
            .map(|i| {
                let since = self.pending_since(&i.id).unwrap_or(now);
                // Outside the window nothing is sent, so those hours are not held.
                let since = opened.map_or(since, |o| since.max(o));
                (i.id.clone(), since, i.held_alerted)
            })
            .collect();
        if held.is_empty() {
            return;
        }
        if !held.iter().any(|h| h.2) {
            let old: Vec<&(String, f64, bool)> =
                held.iter().filter(|h| now - h.1 >= limit).collect();
            if old.is_empty() {
                return;
            }
            let since = old.iter().map(|h| h.1).fold(f64::INFINITY, f64::min);
            let ids: Vec<&str> = old.iter().map(|h| h.0.as_str()).collect();
            let raised = host.alert(&Alert {
                key: format!("digest-held-{}", since as i64),
                title: "The coordinator is busy: a blocker or ask waits too long".into(),
                context: format!(
                    "{} fast item(s) not delivered (ids {}). A long turn or an open question holds them.",
                    old.len(),
                    ids.join(", ")
                ),
            });
            if !raised {
                return;
            }
            host.log(&format!("digest: held alert, {} item(s)", old.len()));
        }
        for (id, ..) in held {
            if let Some(i) = self.item_mut(&id) {
                i.held_alerted = true;
            }
        }
    }
}

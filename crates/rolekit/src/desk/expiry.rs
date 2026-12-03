//! Expiry (DSK-39): an open desk item expires after `ttl`, except one with money or an external due date.
use super::admission::DeskStore;
use super::fields::{DeskItem, State};

/// Money (an option with the `spend` effector) or an external due date (`due_at`) never expires.
pub fn exempt(i: &DeskItem) -> bool {
    i.has_money() || i.due_at.is_some()
}

/// Expire each open, non-exempt desk item past its `expires_at`, or `ttl_secs` old when it has none. Returns the expired keys.
pub fn expire(store: &mut DeskStore, now: i64, ttl_secs: i64) -> Vec<String> {
    let mut out = Vec::new();
    for n in 0..store.items.len() {
        let i = &store.items[n];
        if !i.state.is_open() || exempt(i) || now < i.expires_at.unwrap_or(i.created_at + ttl_secs)
        {
            continue;
        }
        let (key, scope) = (i.key.clone(), i.scope.clone());
        let i = &mut store.items[n];
        i.state = State::Expired;
        i.closed_at = Some(now);
        i.updated_at = now;
        i.outcome = Some("expired".into());
        store.log("desk_expired", &scope, &key, now);
        out.push(key);
    }
    out
}

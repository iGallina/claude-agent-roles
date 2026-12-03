//! Caps, inflow ceiling and the spawn gate (DSK-6, DSK-7, DSK-9, DSK-10). Cap values are roster data.
use super::admission::DeskStore;
use super::fields::Refusal;

pub const DAY_SECS: i64 = 86_400;
/// Recheck delay for a cap that frees only when an owner answers.
pub const RECHECK_SECS: i64 = 3_600;

#[derive(Clone, Debug)]
pub struct Caps {
    pub per_role: usize,
    pub per_project: usize,
    /// Creates for each role inside one window.
    pub burst: usize,
    pub burst_window_secs: i64,
    /// Measured owner throughput, desk items for each day.
    pub owner_throughput_per_day: f64,
    /// Owner share of the inflow, 0 < share <= 1.
    pub owner_share: f64,
}

impl Default for Caps {
    /// Start values: throughput 3 for each day, share 0.30, so the ceiling is 10 for each day.
    fn default() -> Caps {
        Caps {
            per_role: 5,
            per_project: 8,
            burst: 3,
            burst_window_secs: 600,
            owner_throughput_per_day: 3.0,
            owner_share: 0.30,
        }
    }
}

impl Caps {
    /// `inflow_ceiling` = measured owner throughput / owner share, for each day (DSK-9).
    pub fn inflow_ceiling(&self) -> u32 {
        (self.owner_throughput_per_day / self.owner_share).round() as u32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapHit {
    pub cap: &'static str,
    pub next_check: i64,
}

/// First cap that a new desk item from `role` in `project` would break, or `None`.
pub fn check(store: &DeskStore, role: &str, project: &str, now: i64) -> Option<CapHit> {
    let c = &store.caps;
    let open = |f: &dyn Fn(&super::fields::DeskItem) -> bool| {
        store
            .items
            .iter()
            .filter(|i| i.holds_slot() && f(i))
            .count()
    };
    if open(&|i| i.reporter == role) >= c.per_role {
        return Some(CapHit {
            cap: "role",
            next_check: now + RECHECK_SECS,
        });
    }
    if open(&|i| i.project == project) >= c.per_project {
        return Some(CapHit {
            cap: "project",
            next_check: now + RECHECK_SECS,
        });
    }
    let burst: Vec<i64> = store
        .slots
        .iter()
        .filter(|s| s.role == role && s.at > now - c.burst_window_secs)
        .map(|s| s.at)
        .collect();
    if burst.len() >= c.burst {
        let oldest = burst.iter().copied().min().unwrap_or(now);
        return Some(CapHit {
            cap: "burst",
            next_check: oldest + c.burst_window_secs,
        });
    }
    let day: Vec<i64> = store
        .slots
        .iter()
        .filter(|s| s.at > now - DAY_SECS)
        .map(|s| s.at)
        .collect();
    if day.len() as u32 >= c.inflow_ceiling() {
        let oldest = day.iter().copied().min().unwrap_or(now);
        return Some(CapHit {
            cap: "inflow_ceiling",
            next_check: oldest + DAY_SECS,
        });
    }
    None
}

/// A spawn that adds work exits `2` with the reason and the next check time while any cap is hit
/// or any valid desk item waits in the queue (DSK-7, DSK-10).
pub fn spawn_gate(store: &DeskStore, role: &str, project: &str, now: i64) -> Result<(), Refusal> {
    let hit = check(store, role, project, now).or_else(|| {
        store
            .items
            .iter()
            .any(|i| i.state.is_open() && i.queued)
            .then(|| CapHit {
                cap: "queue",
                next_check: now + RECHECK_SECS,
            })
    });
    match hit {
        None => Ok(()),
        Some(h) => Err(Refusal::new(
            if h.cap == "inflow_ceiling" {
                "DSK-10"
            } else {
                "DSK-7"
            },
            format!(
                "a spawn that adds work is refused: cap `{}` is reached; next check at {}; valid command: rolekit desk list",
                h.cap,
                crate::clock::rfc3339(h.next_check)
            ),
        )),
    }
}

/// Move queued desk items into open slots, oldest first, while no cap blocks. Returns promoted keys.
pub fn promote_queued(store: &mut DeskStore, now: i64) -> Vec<String> {
    let mut queued: Vec<(i64, usize)> = store
        .items
        .iter()
        .enumerate()
        .filter(|(_, i)| i.state.is_open() && i.queued)
        .map(|(n, i)| (i.created_at, n))
        .collect();
    queued.sort();
    let mut out = Vec::new();
    for (_, n) in queued {
        let (role, project) = (
            store.items[n].reporter.clone(),
            store.items[n].project.clone(),
        );
        if check(store, &role, &project, now).is_some() {
            continue;
        }
        store.items[n].queued = false;
        store.items[n].updated_at = now;
        store.slots.push(super::admission::Slot {
            role: role.clone(),
            at: now,
        });
        let key = store.items[n].key.clone();
        store.log(
            "cap_released",
            &store.items[n].scope.clone(),
            &format!("{key} promoted from the queue"),
            now,
        );
        out.push(key);
    }
    out
}

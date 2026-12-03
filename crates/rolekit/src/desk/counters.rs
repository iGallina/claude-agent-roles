//! Desk counters for `rolekit status` (DSK-9, DSK-14).
use super::admission::DeskStore;
use super::caps::DAY_SECS;
use super::fields::Door;
use super::filter::{self, Registry};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counters {
    pub reached_owner_7d: usize,
    pub closed_by_owner_7d: usize,
    /// Reached the owner and failed the filter.
    pub defects: usize,
    /// Closed without the owner, then the owner overrode.
    pub misses: usize,
    pub two_way_reached_owner: usize,
}

impl Counters {
    pub fn compute(store: &DeskStore, reg: &Registry, now: i64) -> Counters {
        let week = now - 7 * DAY_SECS;
        let reached: Vec<_> = store
            .items
            .iter()
            .filter(|i| i.reached_owner_at.is_some())
            .collect();
        Counters {
            reached_owner_7d: reached
                .iter()
                .filter(|i| i.reached_owner_at.is_some_and(|t| t > week))
                .count(),
            closed_by_owner_7d: store
                .items
                .iter()
                .filter(|i| i.closed_by_owner && i.closed_at.is_some_and(|t| t > week))
                .count(),
            defects: reached
                .iter()
                .filter(|i| filter::check(i, reg).is_err())
                .count(),
            misses: store
                .items
                .iter()
                .filter(|i| i.closed_at.is_some() && !i.closed_by_owner && i.owner_override)
                .count(),
            two_way_reached_owner: reached.iter().filter(|i| i.door == Door::TwoWay).count(),
        }
    }

    /// The `status` lines, one `name value` pair for each counter.
    pub fn lines(&self) -> String {
        format!(
            "reached_owner_7d {}\nclosed_by_owner_7d {}\ndefects {}\nmisses {}\ntwo_way_reached_owner {}\n",
            self.reached_owner_7d,
            self.closed_by_owner_7d,
            self.defects,
            self.misses,
            self.two_way_reached_owner
        )
    }
}

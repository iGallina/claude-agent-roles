use super::{decode_state, encode_state, sql, transaction};
use crate::error::Res;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

const WINDOW: usize = 20;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Slice {
    promoted: bool,
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    owner_required: bool,
    observations: VecDeque<bool>,
}

impl Slice {
    pub fn promoted(&self) -> bool {
        self.promoted
    }

    /// Record one distinct desk item in this scope, project and decision class.
    pub fn record(&mut self, agrees: bool) {
        let consecutive = !agrees && self.observations.back() == Some(&false);
        self.observations.push_back(agrees);
        if self.observations.len() > WINDOW {
            self.observations.pop_front();
        }
        let enough = self.observations.len() == WINDOW;
        let overrides = self.observations.iter().filter(|&&agrees| !agrees).count();
        if self.promoted && (consecutive || (enough && overrides > 1)) {
            self.promoted = false;
            self.approved = false;
            self.observations.clear();
        } else if enough && overrides <= 1 {
            self.promoted = true;
        }
    }
}

pub struct Policy<K> {
    owner_required: BTreeSet<K>,
}

impl<K> Default for Policy<K> {
    fn default() -> Self {
        Self {
            owner_required: BTreeSet::new(),
        }
    }
}

impl<K: Ord> Policy<K> {
    pub fn requires_owner(&self, class: &K) -> bool {
        self.owner_required.contains(class)
    }

    /// Apply all added requirements. Return false if any removal still needs approval.
    pub fn update(&mut self, desired: impl IntoIterator<Item = K>, owner_approved: bool) -> bool {
        let desired = desired.into_iter().collect::<BTreeSet<_>>();
        let allowed = owner_approved || self.owner_required.is_subset(&desired);
        if allowed {
            self.owner_required = desired;
        } else {
            self.owner_required.extend(desired);
        }
        allowed
    }
}
/// A distinct owner-verified outcome counts once, even when a turn or receipt is replayed.
pub fn record_item(
    db: &mut Connection,
    scope: &str,
    project: &str,
    decision_class: &str,
    item_key: &str,
    agrees: bool,
) -> Res<bool> {
    let tx = transaction(db)?;
    let promoted = record_on(&tx, scope, project, decision_class, item_key, agrees)?;
    sql(tx.commit())?;
    Ok(promoted)
}

/// `record_item` inside the caller's transaction.
pub fn record_on(
    tx: &Connection,
    scope: &str,
    project: &str,
    decision_class: &str,
    item_key: &str,
    agrees: bool,
) -> Res<bool> {
    let mut slice = load(tx, scope, project, decision_class)?;
    if sql(tx.execute(
        "INSERT OR IGNORE INTO desk_advisor_observation VALUES (?1, ?2, ?3, ?4)",
        params![scope, project, decision_class, item_key],
    ))? == 1
    {
        slice.record(agrees);
        save(tx, scope, project, decision_class, &slice)?;
    }
    Ok(slice.promoted())
}

pub fn status(db: &Connection, scope: &str, project: &str, class: &str) -> Res<&'static str> {
    let slice = load(db, scope, project, class)?;
    Ok(
        match (slice.promoted, slice.approved, slice.owner_required) {
            (true, true, false) => "active",
            (true, false, false) => "eligible",
            _ => "shadow",
        },
    )
}

fn load(db: &Connection, scope: &str, project: &str, class: &str) -> Res<Slice> {
    let saved: Option<String> = sql(db.query_row(
        "SELECT state FROM desk_advisor_slice WHERE scope=?1 AND project=?2 AND decision_class=?3",
        params![scope, project, class], |row| row.get(0),
    ).optional())?;
    Ok(saved
        .as_deref()
        .map(decode_state)
        .transpose()?
        .unwrap_or_default())
}

fn save(db: &Connection, scope: &str, project: &str, class: &str, slice: &Slice) -> Res<()> {
    sql(db.execute(
        "INSERT INTO desk_advisor_slice VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (scope, project, decision_class) DO UPDATE SET state=excluded.state",
        params![scope, project, class, encode_state(slice)?],
    ))?;
    Ok(())
}

pub fn approve(db: &mut Connection, scope: &str, project: &str, class: &str) -> Res<()> {
    let tx = transaction(db)?;
    let mut slice = load(&tx, scope, project, class)?;
    if !slice.promoted || slice.owner_required {
        return Err(super::refused(
            "DSK-15",
            "advisor slice is still in shadow",
            "rolekit desk advisor status --slice <project>:<class>",
        ));
    }
    slice.approved = true;
    save(&tx, scope, project, class, &slice)?;
    sql(tx.commit())
}

pub fn set_owner_required(
    db: &mut Connection,
    scope: &str,
    project: &str,
    class: &str,
    required: bool,
) -> Res<()> {
    let tx = transaction(db)?;
    let mut slice = load(&tx, scope, project, class)?;
    slice.owner_required = required;
    if required {
        slice.approved = false;
    }
    save(&tx, scope, project, class, &slice)?;
    sql(tx.commit())
}

// F-08: the module name is part of the plan test name `advisor::<name>`.
#[cfg(test)]
#[allow(clippy::module_inception)]
mod advisor {
    use super::*;

    #[test]
    fn twenty_answers_and_override_windows() {
        let mut slice = Slice::default();
        for _ in 0..19 {
            slice.record(true);
        }
        assert!(!slice.promoted());
        slice.record(false);
        assert!(slice.promoted());
        slice.record(false);
        assert!(!slice.promoted());

        let mut slice = Slice::default();
        for _ in 0..20 {
            slice.record(true);
        }
        assert!(slice.promoted());
        slice.record(false);
        slice.record(true);
        assert!(slice.promoted());
        slice.record(false);
        assert!(!slice.promoted());

        for _ in 0..19 {
            slice.record(true);
        }
        assert!(!slice.promoted());
        slice.record(true);
        assert!(slice.promoted());
    }

    #[test]
    fn tighten_now_widen_waits() {
        let mut policy = Policy::<&str>::default();
        assert!(policy.update(["restricted"], false));
        assert!(!policy.update(["different"], false));
        assert!(policy.requires_owner(&"restricted"));
        assert!(policy.requires_owner(&"different"));
        assert!(policy.update(["different"], true));
        assert!(!policy.requires_owner(&"restricted"));
    }

    #[test]
    fn model_confidence_ignored() {
        let mut slice = Slice::default();
        for _ in 0..20 {
            slice.record(false);
        }
        assert!(!slice.promoted());
    }
}

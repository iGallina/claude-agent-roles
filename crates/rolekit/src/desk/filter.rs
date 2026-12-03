//! Owner filter (DSK-11 to DSK-13): a desk item reaches the owner only with registry-backed evidence.
use super::admission::DeskStore;
use super::fields::{DeskItem, Evidence, Refusal, State};
use std::collections::HashSet;

/// Hands registry (DSK-12): the steps that only a person at the device can do.
pub const HANDS_STEPS: &[&str] = &[
    "device pairing",
    "keychain",
    "hardware token",
    "firewall prompt",
    "payment confirmation",
];

#[derive(Clone, Debug)]
pub struct Registry {
    pub hands_steps: HashSet<String>,
    /// `one-way` rows of the door table (Section 7.2), by effector id.
    pub one_way_rows: HashSet<String>,
    /// Owner-topic registry (`DOOR-10`).
    pub owner_topics: HashSet<String>,
    /// Keys of desk items whose `owner-fact` lookup ran (DSK-13).
    pub lookups: HashSet<String>,
}

impl Default for Registry {
    /// `one_way_rows` come from the door table (Section 7.2) without `unknown`: an unknown
    /// effector is no evidence (F-99). `owner_topics` is the closed registry of `DOOR-10`.
    fn default() -> Registry {
        let set = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
        Registry {
            hands_steps: set(HANDS_STEPS),
            one_way_rows: rolekit_door::DoorTable::default_table()
                .rows()
                .iter()
                .filter(|r| r.door == rolekit_door::Door::OneWay && r.effector != "unknown")
                .map(|r| r.effector.clone())
                .collect(),
            owner_topics: set(rolekit_door::OWNER_TOPICS),
            lookups: HashSet::new(),
        }
    }
}

impl Registry {
    /// The evidence kind that a registry record backs, or `None` for no record (DSK-11 to DSK-13).
    pub fn evidence_of(&self, record: &str) -> Option<Evidence> {
        if self.hands_steps.contains(record) {
            Some(Evidence::Hands)
        } else if self.one_way_rows.contains(record) || self.owner_topics.contains(record) {
            Some(Evidence::OwnerOnly)
        } else {
            None
        }
    }
}

/// `door` of an ask (DOOR-1, DOOR-2, DOOR-6): the door-table row of the recommended option's
/// effector; an effector that is not in the table is `unknown`, which is `one-way`.
pub fn door_of(effect: &str) -> super::fields::Door {
    match rolekit_door::DoorTable::default_table().get(effect) {
        Some(r) if r.door == rolekit_door::Door::TwoWay => super::fields::Door::TwoWay,
        _ => super::fields::Door::OneWay,
    }
}

/// `unknown` for an effect that is not an effector id of the door table (DOOR-1).
pub fn effector_id(effect: &str) -> String {
    match rolekit_door::DoorTable::default_table().get(effect) {
        Some(_) => effect.into(),
        None => "unknown".into(),
    }
}

/// A claim of evidence: the kind, the registry record and whether the lookup ran.
pub struct Claim<'a> {
    pub evidence: Option<Evidence>,
    pub record: Option<&'a str>,
    pub lookup_ran: bool,
}

/// `Ok` when the claim has evidence with a registry record. `who` names the subject in a refusal.
pub fn check_claim(c: &Claim, who: &str, reg: &Registry) -> Result<(), Refusal> {
    let (Some(ev), Some(rf)) = (c.evidence, c.record) else {
        return Err(Refusal::new(
            "DSK-11",
            format!("{who} has no `filter_evidence` with a registry record"),
        ));
    };
    match ev {
        Evidence::Hands if reg.hands_steps.contains(rf) => Ok(()),
        Evidence::Hands => Err(Refusal::new(
            "DSK-12",
            format!("{who}: `{rf}` is not a step of the hands registry"),
        )),
        Evidence::OwnerOnly if rf == "owner-fact" && !c.lookup_ran => Err(Refusal::new(
            "DSK-13",
            format!("{who}: `owner-fact` has no record that the lookup ran"),
        )),
        Evidence::OwnerOnly if reg.one_way_rows.contains(rf) || reg.owner_topics.contains(rf) => {
            Ok(())
        }
        Evidence::OwnerOnly => Err(Refusal::new(
            "DSK-13",
            format!("{who}: `{rf}` is no `one-way` door row and no owner topic"),
        )),
    }
}

/// `Ok` when the desk item has evidence with a registry record.
pub fn check(item: &DeskItem, reg: &Registry) -> Result<(), Refusal> {
    let claim = Claim {
        evidence: item.filter_evidence,
        record: item.filter_ref.as_deref(),
        lookup_ran: item.lookup_ran || reg.lookups.contains(&item.key),
    };
    check_claim(&claim, &item.key, reg)
}

impl DeskStore {
    /// Code records the evidence (never the caller).
    pub fn set_evidence(&mut self, key: &str, ev: Evidence, record: &str) -> bool {
        match self.items.iter_mut().find(|i| i.key == key) {
            Some(i) => {
                i.filter_evidence = Some(ev);
                i.filter_ref = Some(record.into());
                true
            }
            None => false,
        }
    }

    /// Move a desk item to the owner queue when it passes the filter; otherwise refuse and log.
    pub fn send_to_owner(&mut self, key: &str, reg: &Registry, now: i64) -> Result<(), Refusal> {
        let Some(n) = self
            .items
            .iter()
            .position(|i| i.key == key && i.state.is_open())
        else {
            return Err(Refusal::new("DSK-11", format!("no open desk item {key}")));
        };
        if let Err(r) = check(&self.items[n], reg) {
            let scope = self.items[n].scope.clone();
            self.log("refused", &scope, &r.to_string(), now);
            return Err(r);
        }
        let i = &mut self.items[n];
        i.state = State::OwnerQueue;
        i.reached_owner_at = Some(now);
        i.updated_at = now;
        Ok(())
    }

    /// Desk items that the owner may see: queued for the owner, not held above a cap, filter passed.
    pub fn owner_items(&self, reg: &Registry) -> Vec<&DeskItem> {
        self.items
            .iter()
            .filter(|i| i.state == State::OwnerQueue && !i.queued && check(i, reg).is_ok())
            .collect()
    }

    /// Test and recovery hook: the item reached the owner outside the filter. `status` counts it as a defect.
    pub fn force_reach(&mut self, key: &str, now: i64) -> bool {
        match self.items.iter_mut().find(|i| i.key == key) {
            Some(i) => {
                i.state = State::OwnerQueue;
                i.reached_owner_at = Some(now);
                true
            }
            None => false,
        }
    }

    /// The owner overrode an item. Counted as a miss when the item closed without the owner.
    pub fn owner_override(&mut self, key: &str, now: i64) -> bool {
        match self
            .items
            .iter_mut()
            .find(|i| i.key == key && !i.state.is_open())
        {
            Some(i) => {
                i.owner_override = true;
                i.updated_at = now;
                true
            }
            None => false,
        }
    }
}

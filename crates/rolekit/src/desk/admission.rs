//! Admission and the dedupe key (DSK-1 to DSK-8, DSK-34). `DeskStore` is an in-memory stand-in for
//! `desk_items` + `events` until `src/db.rs` lands; the unique constraint on open `dedupe_key`s is
//! enforced here under one `&mut` borrow (callers share it behind a `Mutex`).
use super::caps::{self, Caps};
use super::fields::{CODE_FIELDS, CreateRequest, DeskItem, Door, Kind, Refusal, State, dedupe_key};
use std::collections::HashSet;

/// Roster data the desk reads.
#[derive(Clone, Debug, Default)]
pub struct DeskRoster {
    /// The owner-facing role; it may create and it is the `assignee`.
    pub owner_role: String,
    /// Roles with `desk_creator` in the roster, and code guards.
    pub desk_creators: HashSet<String>,
    /// Closed project set (DSK-8).
    pub projects: HashSet<String>,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub kind: String,
    pub scope: String,
    pub detail: String,
    pub at: i64,
}

#[derive(Clone, Debug)]
pub struct Slot {
    pub role: String,
    pub at: i64,
}

#[derive(Debug)]
pub struct DeskStore {
    pub roster: DeskRoster,
    pub caps: Caps,
    pub items: Vec<DeskItem>,
    pub events: Vec<Event>,
    pub(crate) slots: Vec<Slot>,
    next_n: u32,
}

/// Days a closed `dedupe_key` stays closed (DSK-5).
pub const CLOSED_KEY_SECS: i64 = 7 * 86_400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub key: String,
    /// The create attached to an existing open desk item.
    pub attached: bool,
    /// The desk item waits above a cap.
    pub queued: bool,
}

impl DeskStore {
    pub fn new(roster: DeskRoster, caps: Caps) -> DeskStore {
        DeskStore {
            roster,
            caps,
            items: Vec::new(),
            events: Vec::new(),
            slots: Vec::new(),
            next_n: 1,
        }
    }

    pub fn log(&mut self, kind: &str, scope: &str, detail: &str, at: i64) {
        self.events.push(Event {
            kind: kind.into(),
            scope: scope.into(),
            detail: detail.into(),
            at,
        });
    }

    pub fn count_events(&self, kind: &str) -> usize {
        self.events.iter().filter(|e| e.kind == kind).count()
    }

    pub fn get(&self, key: &str) -> Option<&DeskItem> {
        self.items.iter().find(|i| i.key == key)
    }

    fn refuse(&mut self, r: &CreateRequest, req: &'static str, msg: String, now: i64) -> Refusal {
        let refusal = Refusal::new(req, msg);
        self.log(
            "refused",
            &r.scope,
            &format!("{refusal} (caller {})", r.caller_role),
            now,
        );
        refusal
    }

    /// `rolekit desk create`. `Err` is exit `2` and writes one `events` row.
    pub fn create(&mut self, r: &CreateRequest, now: i64) -> Result<Created, Refusal> {
        if r.scope.is_empty() {
            return Err(self.refuse(
                r,
                "STO-2",
                "scope is empty; valid command: rolekit desk create --scope <scope> ...".into(),
                now,
            ));
        }
        if let Some(f) = r
            .supplied_code_fields
            .iter()
            .find(|f| CODE_FIELDS.contains(&f.as_str()))
        {
            return Err(self.refuse(
                r,
                "DSK-34",
                format!("`{f}` is filled by code; drop the flag and retry"),
                now,
            ));
        }
        let allowed = r.caller_role == self.roster.owner_role
            || self.roster.desk_creators.contains(&r.caller_role);
        if !allowed {
            return Err(self.refuse(
                r,
                "DSK-1",
                format!(
                    "role `{}` has no `desk_creator`; valid command: rolekit ask",
                    r.caller_role
                ),
                now,
            ));
        }
        if !self.roster.projects.contains(&r.project) {
            return Err(self.refuse(
                r,
                "DSK-8",
                format!(
                    "unknown project `{}`; valid command: rolekit desk projects",
                    r.project
                ),
                now,
            ));
        }
        let ordered = r.origin_order_id.as_ref().is_some_and(|o| !o.is_empty());
        let triggered = r
            .trigger
            .as_ref()
            .is_some_and(|t| t.recorded && t.live_waiter);
        if !ordered && !triggered {
            return Err(self.refuse(
                r,
                "DSK-2",
                "no `origin_order_id` and no recorded trigger with a live waiter".into(),
                now,
            ));
        }
        let dk = dedupe_key(r);
        if let Some(open) = self
            .items
            .iter_mut()
            .find(|i| i.dedupe_key == dk && i.state.is_open())
        {
            if !open.waiters.contains(&r.caller_role) {
                open.waiters.push(r.caller_role.clone());
            }
            open.updated_at = now;
            let (key, queued) = (open.key.clone(), open.queued);
            self.log(
                "desk_attached",
                &r.scope,
                &format!("{} joined {key}", r.caller_role),
                now,
            );
            return Ok(Created {
                key,
                attached: true,
                queued,
            });
        }
        let closed = self
            .items
            .iter()
            .filter(|i| i.dedupe_key == dk && !i.state.is_open())
            .max_by_key(|i| i.closed_at.unwrap_or(0));
        if let Some(c) = closed {
            let fresh_close = c.closed_at.is_some_and(|t| now - t < CLOSED_KEY_SECS);
            if fresh_close && c.source_revision == r.source_revision {
                let msg = format!(
                    "key closed less than 7 days ago; recorded outcome: {}",
                    c.outcome.clone().unwrap_or_default()
                );
                return Err(self.refuse(r, "DSK-5", msg, now));
            }
        }
        let hit = caps::check(self, &r.caller_role, &r.project, now);
        let key = r.external_key.clone().unwrap_or_else(|| {
            let k = format!("DESK-{}", self.next_n);
            self.next_n += 1;
            k
        });
        let queued = hit.is_some();
        let item = DeskItem {
            key: key.clone(),
            scope: r.scope.clone(),
            project: r.project.clone(),
            kind: r.kind.unwrap_or(Kind::Decision),
            state: State::Admitted,
            title: r.title.clone(),
            description: r.description.clone(),
            options: r.options.clone(),
            recommended: r.recommended,
            door: r.door.unwrap_or(Door::TwoWay),
            priority: None,
            due_at: r.due_at,
            latest_safe_answer_at: r.due_at.map(|d| d - r.execution_lead_secs),
            assignee: self.roster.owner_role.clone(),
            reporter: r.caller_role.clone(),
            labels: r.labels.clone(),
            notes: r.notes.clone(),
            est_minutes: r.est_minutes,
            links: r.links.clone(),
            dedupe_key: dk,
            origin_order_id: r.origin_order_id.clone(),
            filter_evidence: None,
            filter_ref: None,
            created_at: now,
            updated_at: now,
            waiters: vec![r.caller_role.clone()],
            queued,
            source_revision: r.source_revision.clone(),
            reached_owner_at: None,
            closed_at: None,
            closed_by_owner: false,
            outcome: None,
            owner_override: false,
        };
        self.items.push(item);
        match hit {
            Some(h) => self.log(
                "cap_hit",
                &r.scope,
                &format!(
                    "{key} queued above cap `{}`; next check {}",
                    h.cap, h.next_check
                ),
                now,
            ),
            None => self.slots.push(Slot {
                role: r.caller_role.clone(),
                at: now,
            }),
        }
        self.log("desk_created", &r.scope, &key, now);
        Ok(Created {
            key,
            attached: false,
            queued,
        })
    }

    /// Close a desk item and record its outcome. `by_owner` is false for a close without the owner.
    pub fn close(&mut self, key: &str, by_owner: bool, outcome: &str, now: i64) -> bool {
        let Some(i) = self
            .items
            .iter_mut()
            .find(|i| i.key == key && i.state.is_open())
        else {
            return false;
        };
        i.state = State::Closed;
        i.closed_at = Some(now);
        i.updated_at = now;
        i.closed_by_owner = by_owner;
        i.outcome = Some(outcome.into());
        let scope = i.scope.clone();
        self.log(
            "desk_closed",
            &scope,
            &format!("{key} by_owner={by_owner}"),
            now,
        );
        true
    }
}

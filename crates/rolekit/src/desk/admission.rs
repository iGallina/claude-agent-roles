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
    /// `events.subject`: the desk item key, or the caller role of a refusal or cap hit (DSK-28).
    pub subject: String,
    pub detail: String,
    pub at: i64,
}

#[derive(Debug)]
pub struct DeskStore {
    pub roster: DeskRoster,
    pub caps: Caps,
    pub items: Vec<DeskItem>,
    pub events: Vec<Event>,
    /// Next number for a `DESK-<n>` key.
    pub next_n: u32,
    pub reg: super::filter::Registry,
    /// Check `filter_evidence` at create (the CLI sets this; DSK-11 to DSK-13).
    pub strict_filter: bool,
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
            next_n: 1,
            reg: super::filter::Registry::default(),
            strict_filter: false,
        }
    }

    pub fn log(&mut self, kind: &str, scope: &str, detail: &str, at: i64) {
        self.log_on(kind, scope, "desk", detail, at);
    }

    /// One `events` row with its subject: an item key or a role key (STO-3, DSK-28).
    pub fn log_on(&mut self, kind: &str, scope: &str, subject: &str, detail: &str, at: i64) {
        self.events.push(Event {
            kind: kind.into(),
            scope: scope.into(),
            subject: subject.into(),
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
        let scope = if r.scope.is_empty() {
            "default"
        } else {
            &r.scope
        };
        self.log_on(
            "refused",
            scope,
            &r.caller_role,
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
        let base = r.caller_role.split(['+', '/']).next().unwrap_or("");
        let allowed = base == self.roster.owner_role || self.roster.desk_creators.contains(base);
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
                    "unknown project `{}`; valid command: rolekit desk create with `project` from the roster `desk.projects`",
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
                "no `origin_order_id` and no recorded trigger with a live waiter; valid command: rolekit desk create with `origin_order_id`".into(),
                now,
            ));
        }
        if self.strict_filter {
            let record = super::filter::Claim {
                evidence: r.evidence,
                record: r.evidence_ref.as_deref(),
                lookup_ran: r.lookup_ran,
            };
            if let Err(e) = super::filter::check_claim(&record, "the create", &self.reg) {
                return Err(self.refuse(r, e.req, e.msg, now));
            }
        }
        let waiter = r.waiter.clone().unwrap_or_else(|| r.caller_role.clone());
        let dk = dedupe_key(r);
        if let Some(open) = self
            .items
            .iter_mut()
            .find(|i| i.dedupe_key == dk && i.state.is_open())
        {
            if !open.waiters.contains(&waiter) {
                open.waiters.push(waiter.clone());
            }
            open.updated_at = now;
            let (key, queued) = (open.key.clone(), open.queued);
            self.log_on(
                "desk_attached",
                &r.scope,
                &key,
                &format!("{waiter} joined {key}"),
                now,
            );
            return Ok(Created {
                key,
                attached: true,
                queued,
            });
        }
        // DSK-5: each close of the key in the last 7 days counts, not only the latest (F-106).
        let closed = self
            .items
            .iter()
            .filter(|i| i.dedupe_key == dk && !i.state.is_open())
            .filter(|i| i.closed_at.is_some_and(|t| now - t < CLOSED_KEY_SECS))
            .filter(|i| i.source_revision == r.source_revision)
            .max_by_key(|i| i.closed_at.unwrap_or(0));
        if let Some(c) = closed {
            let msg = format!(
                "key closed less than 7 days ago; recorded outcome: {}; valid command: change `source_rev` or wait",
                c.outcome.clone().unwrap_or_default()
            );
            return Err(self.refuse(r, "DSK-5", msg, now));
        }
        if let Some(ext) = &r.external_key {
            // F-85: an external key never takes a code key or the key of another item.
            if super::fields::is_desk_key(ext) || self.items.iter().any(|i| &i.key == ext) {
                let msg = format!(
                    "external key `{ext}` is a `DESK-<n>` key or names another desk item; valid command: rolekit desk list --all"
                );
                return Err(self.refuse(r, "DSK-3", msg, now));
            }
        }
        let hit = caps::check(self, &r.scope, &r.caller_role, &r.project, None, now);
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
            filter_evidence: r.evidence,
            filter_ref: r.evidence_ref.clone(),
            created_at: now,
            arrived_at: None,
            updated_at: now,
            waiters: vec![waiter],
            queued,
            source_revision: r.source_revision.clone(),
            reached_owner_at: None,
            closed_at: None,
            closed_by_owner: false,
            outcome: None,
            owner_override: false,
            expires_at: r.expires_at,
            money: r.money,
            lookup_ran: r.lookup_ran,
        };
        self.items.push(item);
        if let Some(h) = hit {
            self.log_on(
                "cap_hit",
                &r.scope,
                &r.caller_role,
                &format!(
                    "DSK-6: {key} queued above cap `{}`; next check {}",
                    h.cap,
                    crate::clock::rfc3339(h.next_check)
                ),
                now,
            );
        }
        self.log_on("desk_created", &r.scope, &key, &key, now);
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
        self.log_on(
            "desk_closed",
            &scope,
            key,
            &format!("{key} by_owner={by_owner}"),
            now,
        );
        true
    }
}

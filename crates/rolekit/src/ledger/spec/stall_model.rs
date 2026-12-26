//! The events of the stall property test (`stall_property`) and its oracle, which keeps its own
//! account of orders, reports and waits and never asks the rule under test.
use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::deliver::deliver;
use crate::ledger::tick::tick_with;
use crate::ledger::verbs::{self, NewMsg};
use crate::ledger::wake::{self, Busy, TimingTable};
use crate::lifecycle::model::LeaseStore;
use std::collections::{BTreeMap, BTreeSet};

const PM: &str = "pm+x";
const WORKER: &str = "worker+a";
const AT: &str = "2026-01-31T12:00:00Z";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Ev {
    /// `pm+x` gives its worker a new order.
    Delegate,
    /// `am+x` gives the pm a new order.
    DelegatePm,
    /// The worker sends a one-way ask to the pm.
    Ask,
    /// The pm escalates, about the worker's open ask when there is one.
    Escalate,
    /// The ask has rested: it is routed past the pm as an `escalate` in the pm's name.
    Route,
    /// The owner approves the worker's open ask.
    Approve,
    Done,
    Partial,
    /// The pm reports DONE to the am.
    PmReport,
    /// Every delivered row is acked.
    Ack,
    Rotate,
    RotatePm,
    /// `vacate` and bind a new session.
    Rebind,
    RebindPm,
    /// Both children end their turn.
    Idle,
    /// The worker starts a turn.
    Busy,
}

pub(super) const ALL: [Ev; 16] = [
    Ev::Delegate,
    Ev::DelegatePm,
    Ev::Ask,
    Ev::Escalate,
    Ev::Route,
    Ev::Approve,
    Ev::Done,
    Ev::Partial,
    Ev::PmReport,
    Ev::Ack,
    Ev::Rotate,
    Ev::RotatePm,
    Ev::Rebind,
    Ev::RebindPm,
    Ev::Idle,
    Ev::Busy,
];

pub(super) struct Run {
    w: World,
    empty: Vec<String>,
    now: i64,
    /// Rows from or to a role that a `vacate` ended: the new holder inherits none of them.
    lost: BTreeMap<&'static str, BTreeSet<i64>>,
    /// A manual `escalate` and the ask it is about.
    about: BTreeMap<i64, i64>,
    worker_busy: bool,
}

/// A world ready for one replay, and the tables that the migrations left empty. Creating a store
/// is most of the cost of a replay, so each thread clears one and uses it again.
pub(super) struct Store {
    w: World,
    empty: Vec<String>,
}

impl Store {
    pub(super) fn new() -> Store {
        let w = World::new();
        let names: Vec<String> = {
            let mut st = w
                .conn
                .prepare("SELECT name FROM sqlite_master WHERE type='table'")
                .unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let empty = names
            .into_iter()
            .filter(|t| w.n(&format!("SELECT COUNT(*) FROM \"{t}\"")) == 0)
            .collect();
        // Append-only tables refuse a delete; this store is thrown away, so the guards go.
        let guards: Vec<String> = {
            let mut st = w
                .conn
                .prepare("SELECT name FROM sqlite_master WHERE type='trigger' AND sql LIKE '%DELETE ON%'")
                .unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        for g in guards {
            w.conn
                .execute_batch(&format!("DROP TRIGGER \"{g}\""))
                .unwrap();
        }
        Store { w, empty }
    }

    fn cleared(mut self) -> Store {
        let sql: String = self
            .empty
            .iter()
            .map(|t| format!("DELETE FROM \"{t}\";"))
            .collect();
        self.w
            .conn
            .execute_batch(&format!(
                "PRAGMA foreign_keys=OFF; {sql} DELETE FROM sqlite_sequence; PRAGMA foreign_keys=ON;"
            ))
            .unwrap();
        self.w.fake = Fake::in_memory();
        self
    }
}

impl Run {
    pub(super) fn new(store: Store) -> Run {
        let Store { w, empty } = store.cleared();
        w.bind("am+x", None, None, SCOPE);
        w.bind(PM, Some("am+x"), Some("am+x"), SCOPE);
        w.bind(WORKER, Some(PM), Some(PM), SCOPE);
        let r = Run {
            w,
            empty,
            now: T0,
            lost: BTreeMap::new(),
            about: BTreeMap::new(),
            worker_busy: false,
        };
        for (from, to) in [("am+x", PM), (PM, WORKER)] {
            r.put("delegate", from, to);
        }
        r.deliver();
        r.ack();
        r
    }

    pub(super) fn store(self) -> Store {
        Store {
            w: self.w,
            empty: self.empty,
        }
    }

    fn file(&self, name: &str, text: &str) -> String {
        let path = self.w.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into()
    }

    fn lease(&self, role: &str) -> Lease {
        leases::active(&self.w.conn, role).unwrap().unwrap()
    }

    fn put(&self, kind: &str, from: &str, to: &str) -> i64 {
        verbs::enqueue(
            &self.w.at(self.now),
            NewMsg {
                kind,
                from_role: from,
                to_role: Some(to),
                scope: SCOPE,
                generation: leases::active(&self.w.conn, from)
                    .unwrap()
                    .map_or(1, |l| l.generation),
                status: "queued",
                door: (kind == "ask").then_some("one-way"),
                ..NewMsg::default()
            },
        )
        .unwrap()
        .id
    }

    fn deliver(&self) {
        deliver(&self.w.at(self.now)).unwrap();
    }

    fn ack(&self) {
        self.w
            .conn
            .execute_batch("UPDATE messages SET status='acked' WHERE status='delivered'")
            .unwrap();
    }

    fn tick(&self) {
        tick_with(&self.w.at(self.now), &TimingTable::neutral()).unwrap();
    }

    fn idle(&self, role: &str) {
        wake::set_state(&self.w.at(self.now), role, Busy::Idle).unwrap();
    }

    /// The worker's ask that has no answer yet.
    fn open_ask(&self) -> Option<i64> {
        self.ids(
            "SELECT id FROM messages a WHERE kind='ask' AND status <> 'closed'
             AND NOT EXISTS (SELECT 1 FROM messages n WHERE n.kind='answer' AND n.parent_id=a.id)",
        )
        .into_iter()
        .next_back()
    }

    fn ids(&self, sql: &str) -> Vec<i64> {
        let mut st = self.w.conn.prepare(sql).unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// False: the event cannot happen here.
    pub(super) fn apply(&mut self, ev: Ev) -> bool {
        self.now += 60;
        match ev {
            Ev::Delegate => {
                self.put("delegate", PM, WORKER);
            }
            Ev::DelegatePm => {
                self.put("delegate", "am+x", PM);
            }
            Ev::Ask => {
                if self.open_ask().is_some() {
                    return false;
                }
                let id = self.put("ask", WORKER, PM);
                let m = verbs::get(&self.w.l(), id).unwrap().unwrap();
                let options = self.file("options.json", "{}");
                crate::origin::after_ask(&self.w.conn, self.w.dir.path(), &m, "r", None, &options)
                    .unwrap();
            }
            Ev::Escalate => {
                let ask = self.open_ask();
                let id = self.put("escalate", PM, "am+x");
                if let Some(ask) = ask {
                    self.about.insert(id, ask);
                }
            }
            Ev::Route => {
                if self.open_ask().is_none() {
                    return false;
                }
                self.now += 16 * 60;
                let before = self.ids("SELECT COUNT(*) FROM messages WHERE kind='escalate'");
                crate::origin::route_stale_waits(&self.w.at(self.now)).unwrap();
                if before == self.ids("SELECT COUNT(*) FROM messages WHERE kind='escalate'") {
                    return false;
                }
            }
            Ev::Approve => {
                let Some(ask) = self.open_ask() else {
                    return false;
                };
                let origin = self.file(
                    "origin.json",
                    &format!(r#"{{"who":"owner","at":"{AT}","verbatim":"v","source":"s"}}"#),
                );
                crate::origin::approval_record(
                    &self.w.at(self.now),
                    &Caller::Operator,
                    &format!("ASK-{ask}"),
                    &origin,
                )
                .unwrap();
            }
            Ev::Done | Ev::Partial | Ev::PmReport => {
                let (role, status) = match ev {
                    Ev::Done => (WORKER, "DONE"),
                    Ev::Partial => (WORKER, "PARTIAL"),
                    _ => (PM, "DONE"),
                };
                let who = Caller::Session(self.lease(role));
                verbs::report(&self.w.at(self.now), &who, status, None, None).unwrap();
            }
            Ev::Ack => {
                if self
                    .ids("SELECT id FROM messages WHERE status='delivered'")
                    .is_empty()
                {
                    return false;
                }
                self.ack();
            }
            Ev::Rotate | Ev::RotatePm => {
                let role = if ev == Ev::Rotate { WORKER } else { PM };
                let roster = crate::state::Roster::load(self.w.dir.path()).unwrap();
                let s = crate::wiring_lifecycle::SqlLeases::new(&self.w.conn, &roster, AT.into());
                let old = self.lease(role);
                let session = self.w.fake.spawn(&[]).unwrap();
                s.begin_rotation(role, old.generation as u64).unwrap();
                s.finish_rotation(role, &session).unwrap();
                self.worker_busy &= role != WORKER;
            }
            Ev::Rebind | Ev::RebindPm => {
                let (role, parent) = if ev == Ev::Rebind {
                    (WORKER, PM)
                } else {
                    (PM, "am+x")
                };
                // Acked rows and the role's own waits end with the holder; a row that was not
                // acked is delivered again.
                let gone = self.ids(&format!(
                    "SELECT id FROM messages WHERE from_role='{role}'
                     OR (to_role='{role}' AND status NOT IN ('queued','delivered'))"
                ));
                self.lost.entry(role).or_default().extend(gone);
                leases::vacate(&self.w.conn, role, AT).unwrap();
                self.w.bind(role, Some(parent), Some(parent), SCOPE);
                self.worker_busy &= role != WORKER;
            }
            Ev::Idle => {
                self.idle(PM);
                self.idle(WORKER);
                self.worker_busy = false;
            }
            Ev::Busy => {
                wake::set_state(&self.w.at(self.now), WORKER, Busy::Running).unwrap();
                self.worker_busy = true;
            }
        }
        self.deliver();
        self.tick();
        true
    }

    /// Every row is delivered and acked, every child that is not at work ends its turn, and time
    /// passes the hold ceiling. Repeated until the rows of one level have reached the next.
    pub(super) fn settle(&mut self) {
        let mut rows = 0;
        for _ in 0..5 {
            self.now += 60;
            self.deliver();
            self.ack();
            self.idle(PM);
            if !self.worker_busy {
                self.idle(WORKER);
            }
            self.now += 3 * 3600;
            crate::origin::route_stale_waits(&self.w.at(self.now)).unwrap();
            self.tick();
            let n = self.w.n("SELECT COUNT(*) FROM messages");
            if n == rows {
                break;
            }
            rows = n;
        }
    }

    /// The children that owe their owner one row for their holder, and gave none or more than one.
    pub(super) fn silent(&self) -> Vec<&'static str> {
        let mut out = vec![];
        for (role, owner) in [(PM, "am+x"), (WORKER, PM)] {
            // A busy worker is not idle, and it excuses the pm.
            if self.worker_busy {
                continue;
            }
            let lost = self.lost.get(role).cloned().unwrap_or_default();
            let kept = |sql: String| -> Vec<i64> {
                self.ids(&sql)
                    .into_iter()
                    .filter(|id| !lost.contains(id))
                    .collect()
            };
            let Some(order) = kept(format!(
                "SELECT id FROM messages WHERE to_role='{role}' AND kind IN ('delegate','answer')
                 ORDER BY id"
            ))
            .pop() else {
                continue;
            };
            let after = |kinds: &str, col: &str, id: i64| {
                !self
                    .ids(&format!(
                        "SELECT id FROM messages WHERE {col}='{role}' AND kind IN ({kinds}) AND id>{id}"
                    ))
                    .is_empty()
            };
            if after("'report'", "from_role", order) {
                continue;
            }
            let owed = kept(format!(
                "SELECT id FROM messages WHERE from_role='{role}' AND kind IN ('ask','escalate')"
            ))
            .into_iter()
            .any(|id| {
                let parent = self.ids(&format!(
                    "SELECT COALESCE((SELECT a.id FROM messages a WHERE a.id=m.parent_id AND a.kind='ask'), 0)
                     FROM messages m WHERE m.id={id} AND m.kind='escalate'"
                ));
                let about = self
                    .about
                    .get(&id)
                    .copied()
                    .or(parent.first().copied().filter(|p| *p > 0));
                match about {
                    Some(ask) => self
                        .ids(&format!(
                            "SELECT id FROM messages WHERE kind='answer' AND parent_id={ask}"
                        ))
                        .is_empty(),
                    None => !after("'delegate','answer'", "to_role", id),
                }
            });
            if owed {
                continue;
            }
            let generation = self.lease(role).generation;
            let told = self.ids(&format!(
                "SELECT id FROM messages WHERE kind='stopped-no-report' AND from_role='{role}'
                 AND to_role='{owner}' AND generation={generation} AND id>{order}"
            ));
            if told.len() != 1 {
                out.push(role);
            }
        }
        out
    }

    /// The state with no clock and no session id.
    pub(super) fn signature(&self) -> String {
        let mut text = String::new();
        for sql in [
            "SELECT group_concat(id||kind||from_role||to_role||generation||status||COALESCE(parent_id,0), ';') FROM (SELECT * FROM messages ORDER BY id)",
            "SELECT group_concat(role_key||generation||state, ';') FROM (SELECT * FROM leases ORDER BY role_key, generation)",
            "SELECT group_concat(role_key||generation||state, ';') FROM (SELECT * FROM agent_state ORDER BY role_key, generation)",
        ] {
            let part: Option<String> = self.w.conn.query_row(sql, [], |r| r.get(0)).unwrap();
            text.push_str(&part.unwrap_or_default());
            text.push('|');
        }
        format!("{text}{:?}{:?}{}", self.lost, self.about, self.worker_busy)
    }
}

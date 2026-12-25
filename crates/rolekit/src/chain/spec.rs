//! Requirement tests of the chain (R2): W1 deadlines, W2 the status table, the verdict file, W5, W7.
use super::*;
use crate::ledger::traits::{AllowAll, MemEvents, TestDoor, TestRoster};
use crate::ledger::{Ledger, open_test_db};
use crate::runner::Fake;
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::VecDeque;

pub const T0: i64 = 1_769_860_800;

pub struct World {
    pub conn: Connection,
    pub fake: Fake,
    pub roster: TestRoster,
    pub events: MemEvents,
}

impl World {
    pub fn new() -> World {
        World {
            conn: open_test_db(),
            fake: Fake::in_memory(),
            roster: TestRoster::standard(),
            events: MemEvents::default(),
        }
    }
    pub fn at(&self, t: i64) -> Ledger<'_> {
        Ledger {
            conn: &self.conn,
            now: t,
            roster: &self.roster,
            door: &TestDoor,
            admission: &AllowAll,
            events: &self.events,
            runner: &self.fake,
        }
    }
    pub fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    /// Rows that wake the owner.
    pub fn wakes(&self) -> i64 {
        self.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x'")
    }
}

/// A probe that hands out scripted results, one for each ask about an open step.
pub struct Script(RefCell<VecDeque<Raw>>);
impl Script {
    pub fn none() -> Script {
        Script(RefCell::new(VecDeque::new()))
    }
    pub fn of(items: Vec<Raw>) -> Script {
        Script(RefCell::new(items.into()))
    }
}
impl Probe for Script {
    fn observe(&self, _l: &Ledger, _step: &Step) -> Res<Option<Raw>> {
        Ok(self.0.borrow_mut().pop_front())
    }
}
pub struct Head(String);
impl Head {
    pub fn at(h: &str) -> Head {
        Head(h.into())
    }
}
impl Heads for Head {
    fn head(&self, _repo: &str, _branch: &str) -> Res<String> {
        Ok(self.0.clone())
    }
}
pub fn good(status: &str) -> Raw {
    Raw {
        exit: Some(0),
        stdout: format!("{{\"status\":\"{status}\"}}"),
        ..Raw::default()
    }
}

pub fn spec() -> Spec {
    Spec {
        id: "c1".into(),
        owner: "pm+x".into(),
        scope: "s".into(),
        repo: "/repo".into(),
        branch: "feat".into(),
        verdict_path: "/tmp/verdict".into(),
        brief_path: "/tmp/brief.md".into(),
        step_secs: 60,
    }
}

/// W1: a step is a row with a deadline; the tick wakes the owner at expiry and not before.
#[test]
fn w1_deadline_wakes_the_owner_at_expiry_only() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE chain = 'c1'"),
        1
    );
    assert_eq!(
        w.n("SELECT deadline_at FROM chain_steps WHERE chain = 'c1'"),
        T0 + 60
    );
    tick(&w.at(T0 + 30), &Script::none(), &Head::at("h1")).unwrap();
    assert_eq!(w.wakes(), 0, "T+30 s: no wake");
    tick(&w.at(T0 + 61), &Script::none(), &Head::at("h1")).unwrap();
    assert_eq!(w.wakes(), 1, "T+61 s: one wake");
    tick(&w.at(T0 + 120), &Script::none(), &Head::at("h1")).unwrap();
    assert_eq!(w.wakes(), 1, "no silent retry and no second wake");
}

const STATUSES: [(&str, Status); 5] = [
    ("DONE", Status::Done),
    ("PARTIAL", Status::Partial),
    ("BLOCKED", Status::Blocked),
    ("ERROR", Status::Error),
    ("whatever", Status::Unknown),
];

/// W2: code picks the next step from the structured status. The owner is entered on blocked,
/// partial, error and unknown.
#[test]
fn w2_five_status_table_gives_the_next_step() {
    let want = [
        Next::Open(Kind::Reviewer),
        Next::Wake("report", "partial"),
        Next::Wake("blocked", "blocked"),
        Next::Wake("error", "error"),
        Next::Wake("error", "unknown"),
    ];
    for ((text, status), next_step) in STATUSES.iter().zip(want) {
        assert_eq!(Status::parse(text), *status, "{text}");
        assert_eq!(next(Kind::Worker, *status), next_step, "worker {text}");
    }
    // a fix step goes back to the reviewer on DONE, the same as a worker
    assert_eq!(next(Kind::Fix, Status::Done), Next::Open(Kind::Reviewer));
    // a reviewer on DONE hands over to the verdict file
    assert_eq!(next(Kind::Reviewer, Status::Done), Next::Verdict);
}

#[test]
fn w2_the_tick_acts_on_each_status() {
    for (text, status) in STATUSES {
        let w = World::new();
        start(&w.at(T0), &spec()).unwrap();
        tick(&w.at(T0 + 5), &Script::of(vec![good(text)]), &Head::at("h")).unwrap();
        let opened = w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'reviewer'");
        if status == Status::Done {
            assert_eq!((opened, w.wakes()), (1, 0), "DONE opens the reviewer");
        } else {
            assert_eq!((opened, w.wakes()), (0, 1), "{text} enters the owner");
        }
    }
}

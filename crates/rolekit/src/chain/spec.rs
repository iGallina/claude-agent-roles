//! Requirement tests of the chain (R2): W1 deadlines, W2 the status table, the verdict file, W5, W7.
use super::*;
use crate::ledger::traits::{AllowAll, MemEvents, TestDoor, TestRoster};
use crate::ledger::{Ledger, open_test_db};
use crate::runner::Fake;
use rusqlite::Connection;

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
    tick(&w.at(T0 + 30)).unwrap();
    assert_eq!(w.wakes(), 0, "T+30 s: no wake");
    tick(&w.at(T0 + 61)).unwrap();
    assert_eq!(w.wakes(), 1, "T+61 s: one wake");
    tick(&w.at(T0 + 120)).unwrap();
    assert_eq!(w.wakes(), 1, "no silent retry and no second wake");
}

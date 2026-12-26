//! Requirement tests of Phase 2 (ledger lane). Module names follow the plan: `cargo test caller::...`.
mod caller;
mod claim;
mod drill;
mod envelope;
mod errored;
mod ingest;
mod key;
mod lease;
mod msg;
mod nointerrupt;
mod stall;
mod stall_model;
mod stall_property;
mod status;
mod store;
mod verbs;
mod w3;
mod wake;

use crate::leases::{self, Bind, Lease};
use crate::ledger::traits::{AllowAll, MemEvents, TestDoor, TestRoster};
use crate::ledger::{Ledger, open_test_db};
use crate::runner::{Fake, Runner};
use rusqlite::Connection;

pub const T0: i64 = 1_769_860_800;
pub const SCOPE: &str = "s";

pub struct World {
    pub conn: Connection,
    pub fake: Fake,
    pub roster: TestRoster,
    pub events: MemEvents,
    pub dir: tempfile::TempDir,
}

impl World {
    pub fn new() -> World {
        World {
            conn: open_test_db(),
            fake: Fake::in_memory(),
            roster: TestRoster::standard(),
            events: MemEvents::default(),
            dir: tempfile::tempdir().unwrap(),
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
    pub fn l(&self) -> Ledger<'_> {
        self.at(T0)
    }
    pub fn bind(
        &self,
        key: &str,
        spawned_by: Option<&str>,
        reply_to: Option<&str>,
        scope: &str,
    ) -> (String, Lease) {
        let id = self.fake.spawn(&[]).unwrap();
        let lease = leases::bind(
            &self.conn,
            &Bind {
                role_key: key,
                session_id: &id,
                spawned_by_role: spawned_by,
                reply_to_role: reply_to,
                scope,
            },
            "2026-01-31T12:00:00Z",
        )
        .unwrap();
        (id, lease)
    }
    pub fn payload(&self, text: &str) -> String {
        let p = self.dir.path().join(format!(
            "p{}.txt",
            std::fs::read_dir(self.dir.path()).unwrap().count()
        ));
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().into()
    }
    pub fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

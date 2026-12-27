//! Delivery in three steps (claim, send, record) with no write lock over the send, and one prompt
//! for each holder.
use super::*;
use crate::error::Res;
use crate::ledger::caller::Caller;
use crate::ledger::{deliver, verbs};
use crate::runner::Agent;
use std::cell::{Cell, RefCell};

type Hook = Box<dyn Fn(&Desk)>;

/// A runner that records each send, and runs `during` once while the first send is under way.
#[derive(Default)]
struct Spy {
    sent: RefCell<Vec<(String, String, String)>>,
    during: RefCell<Option<Hook>>,
    fail: Cell<bool>,
    /// The sends that pass before `during` runs.
    skip: Cell<usize>,
    desk: RefCell<Option<std::rc::Weak<Desk>>>,
}

impl Runner for Spy {
    fn spawn(&self, _: &[String]) -> Res<String> {
        Ok("s2".into()) // the replacement that a rotation starts
    }
    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.send_with_id(id, text, "")
    }
    fn send_with_id(&self, id: &str, text: &str, delivery_id: &str) -> Res<()> {
        self.sent
            .borrow_mut()
            .push((id.into(), text.into(), delivery_id.into()));
        let due = self.sent.borrow().len() > self.skip.get();
        let hook = due.then(|| self.during.borrow_mut().take()).flatten();
        if let Some(hook) = hook {
            let desk = self.desk.borrow().as_ref().and_then(|d| d.upgrade());
            hook(&desk.expect("desk"));
        }
        if self.fail.get() {
            return crate::error::fail(crate::error::ERR, "down");
        }
        Ok(())
    }
    fn list(&self, _: &[String]) -> Res<Vec<String>> {
        Ok(vec![])
    }
    fn archive(&self, _: &str) -> Res<()> {
        Ok(())
    }
    fn inspect(&self, _: &str) -> Res<Agent> {
        Ok(Agent::Live)
    }
    fn labels(&self, _: &str, _: &[String]) -> Res<()> {
        Ok(())
    }
}

/// A store on disk, so that a second connection sees what the first one committed.
struct Desk {
    dir: tempfile::TempDir,
    conn: Connection,
    spy: std::rc::Rc<Spy>,
    roster: TestRoster,
    events: MemEvents,
}

impl Desk {
    fn new() -> std::rc::Rc<Desk> {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::ledger::open(dir.path()).unwrap();
        let spy = std::rc::Rc::new(Spy::default());
        let desk = std::rc::Rc::new(Desk {
            dir,
            conn,
            spy,
            roster: TestRoster::standard(),
            events: MemEvents::default(),
        });
        *desk.spy.desk.borrow_mut() = Some(std::rc::Rc::downgrade(&desk));
        desk
    }

    fn on<'a>(&'a self, conn: &'a Connection) -> Ledger<'a> {
        Ledger {
            conn,
            now: T0,
            roster: &self.roster,
            door: &TestDoor,
            admission: &AllowAll,
            events: &self.events,
            runner: &*self.spy,
        }
    }

    fn l(&self) -> Ledger<'_> {
        self.on(&self.conn)
    }

    fn other(&self) -> Connection {
        crate::ledger::open(self.dir.path()).unwrap()
    }

    fn bind(&self, key: &str, session: &str) -> Lease {
        leases::bind(
            &self.conn,
            &Bind {
                role_key: key,
                session_id: session,
                spawned_by_role: None,
                reply_to_role: None,
                scope: SCOPE,
            },
            "2026-01-31T12:00:00Z",
        )
        .unwrap()
    }

    fn row(&self, to: &str) -> i64 {
        let p = self.dir.path().join("p.md");
        std::fs::write(&p, "x").unwrap();
        let p = p.to_string_lossy();
        verbs::send(&self.l(), &Caller::Operator, to, &p, Some(SCOPE), None)
            .unwrap()
            .id
    }

    fn status(&self, id: i64) -> String {
        verbs::get(&self.l(), id).unwrap().unwrap().status
    }

    fn sent(&self) -> Vec<(String, String, String)> {
        self.spy.sent.borrow().clone()
    }

    fn during(&self, hook: impl Fn(&Desk) + 'static) {
        *self.spy.during.borrow_mut() = Some(Box::new(hook));
    }
}

#[test]
fn forty_rows_to_one_holder_are_one_prompt() {
    let d = Desk::new();
    d.bind("pm+x", "s1");
    let rows: Vec<i64> = (0..40).map(|_| d.row("pm+x")).collect();
    let out = deliver::deliver(&d.l()).unwrap();
    assert_eq!(out.delivered, rows);
    let sent = d.sent();
    assert_eq!(sent.len(), 1);
    for id in &rows {
        assert_eq!(
            sent[0]
                .1
                .matches(&format!("rolekit row {id} delivery={id}-g1 "))
                .count(),
            1
        );
    }
}

#[test]
fn the_store_is_free_while_the_send_runs() {
    let d = Desk::new();
    d.bind("pm+x", "s1");
    d.row("pm+x");
    d.during(|d| {
        let other = d.other();
        other.busy_timeout(std::time::Duration::ZERO).unwrap();
        other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
    });
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered.len(), 1);
}

#[test]
fn two_passes_at_once_send_once() {
    let d = Desk::new();
    d.bind("pm+x", "s1");
    d.row("pm+x");
    d.during(|d| {
        // A row that arrives meanwhile does not open a second prompt to the same holder.
        let other = d.other();
        d.row("pm+x");
        let second = deliver::deliver(&d.on(&other)).unwrap();
        assert!(second.delivered.is_empty());
    });
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered.len(), 1);
    assert_eq!(d.sent().len(), 1);
}

#[test]
fn a_holder_rotated_between_claim_and_record_gets_nothing_marked() {
    let d = Desk::new();
    d.bind("pm+x", "s1");
    let row = d.row("pm+x");
    d.during(|d| {
        leases::retire(&d.conn, "pm+x", "2026-01-31T12:00:00Z").unwrap();
        d.bind("pm+x", "s2");
    });
    assert!(deliver::deliver(&d.l()).unwrap().delivered.is_empty());
    assert_eq!(d.status(row), "queued");
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered, vec![row]);
    let sent = d.sent();
    assert_eq!(
        (sent[1].0.as_str(), sent[1].2.as_str()),
        ("s2", &*format!("{row}-g2"))
    );
}

#[test]
fn an_ack_during_the_send_is_taken() {
    let d = Desk::new();
    let lease = d.bind("pm+x", "s1");
    let row = d.row("pm+x");
    d.during(move |d| {
        let other = d.other();
        verbs::ack(&d.on(&other), &Caller::Session(lease.clone()), row).unwrap();
    });
    deliver::deliver(&d.l()).unwrap();
    assert_eq!(d.status(row), "acked");
    let records: i64 = d
        .conn
        .query_row(
            "SELECT count(*) FROM message_records WHERE record IN ('delivery','receipt')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(records, 2);
}

#[test]
fn a_failed_send_releases_the_claim() {
    let d = Desk::new();
    d.bind("pm+x", "s1");
    let row = d.row("pm+x");
    d.spy.fail.set(true);
    assert_eq!(deliver::deliver(&d.l()).unwrap().failed.len(), 1);
    d.spy.fail.set(false);
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered, vec![row]);
}

#[test]
fn a_dead_claim_is_sent_again_alone_with_its_delivery_id() {
    let d = Desk::new();
    d.bind("pm+x", "s1");
    let (a, b) = (d.row("pm+x"), d.row("pm+x"));
    deliver::deliver(&d.l()).unwrap();
    let first = d.sent()[0].2.clone();
    // The same two rows as a claim whose process died before the record.
    d.conn
        .execute_batch(&format!(
            "UPDATE messages SET status = 'queued'; DELETE FROM message_records;
             INSERT INTO delivery_claims (role_key, generation, token, row_ids, at) VALUES ('pm+x', 1, 'dead', '{a},{b}', 'x')"
        ))
        .unwrap();
    let c = d.row("pm+x");
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered, vec![a, b]);
    assert_eq!(d.sent()[1].2, first);
    assert!(!d.sent()[1].1.contains(&format!("rolekit row {c} ")));
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered, vec![c]);
}

/// Cold rotation sends the open rows itself, one by one: a `deliver` that overlaps it sends none.
#[test]
fn a_pass_during_a_rotation_repeats_no_row() {
    use crate::lifecycle::observe::{FakeDone, FakeObserver, MemInputs};
    use crate::wiring_lifecycle::{SqlLeases, SqlMessages};
    let d = Desk::new();
    d.bind("pm+x", "s1");
    let rows = [d.row("pm+x"), d.row("pm+x"), d.row("pm+x")];
    // The brief and the first row are out; the second row is under way.
    d.spy.skip.set(2);
    d.during(|d| {
        let other = d.other();
        assert!(
            deliver::deliver(&d.on(&other))
                .unwrap()
                .delivered
                .is_empty()
        );
    });
    let now = "2026-01-31T12:00:00Z";
    let roster = crate::state::Roster::load(d.dir.path()).unwrap();
    let store = SqlLeases::new(&d.conn, &roster, now.into());
    let msgs = SqlMessages {
        conn: &d.conn,
        now: now.into(),
    };
    let (inputs, obs, done) = (
        MemInputs::new(),
        FakeObserver::new(),
        FakeDone(Default::default()),
    );
    let deps = crate::lifecycle::rotate::Deps {
        leases: &store,
        msgs: &msgs,
        runner: &*d.spy,
        obs: &obs,
        notes: &inputs,
        state: &inputs,
        done: &done,
    };
    crate::lifecycle::rotate::rotate_cold(&deps, "pm+x", 1, true).unwrap();
    assert_eq!(d.sent().len(), 4, "the brief and each row once");
    assert!(rows.iter().all(|&r| d.status(r) == "delivered"));
    // The claim is gone: the next row goes out.
    let next = d.row("pm+x");
    assert_eq!(deliver::deliver(&d.l()).unwrap().delivered, vec![next]);
}

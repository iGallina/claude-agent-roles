//! A child that was started and not bound: it holds nothing, so it must be stopped or named.
use super::*;
use std::cell::{Cell, RefCell};

const RESERVED: &str = "SELECT COUNT(*) FROM spawn_reservations";
const PENDING: &str = "SELECT COUNT(*) FROM chain_steps WHERE state = 'pending'";

fn pool_of_one(w: &World) {
    crate::pools::upsert_pool(
        &w.conn,
        &crate::pools::Pool {
            name: "pool-a".into(),
            provider: "provider-a".into(),
            account: String::new(),
            scope: "s".into(),
            allowed_scopes: vec!["s".into()],
            closed_until: None,
            wip_limit: 1,
            active_wip: 0,
            updated_at: "2026-01-31T12:00:00Z".into(),
        },
    )
    .unwrap();
}

#[test]
fn the_claim_holds_the_pool_slot_while_the_child_starts() {
    let w = World::new();
    pool_of_one(&w);
    let refused = Cell::new(false);
    let s = spec();
    let spawned = |_: &str| {
        let other = crate::ledger::verbs::pool_for_role(&w.conn, T0, "s", &[], None);
        refused.set(other.is_err_and(|e| e.msg.contains("SPN-6")));
    };
    let busy = Busy {
        fake: &w.fake,
        spawned: &spawned,
        stuck: false,
    };
    let l = Ledger {
        runner: &busy,
        ..w.at(T0)
    };
    start(&l, &s).unwrap();
    assert!(refused.get(), "a second spawn found room during this one");
    assert_eq!(
        (w.n(RESERVED), w.n("SELECT COUNT(*) FROM pool_leases")),
        (0, 1)
    );
}

#[test]
fn a_child_of_a_step_that_passed_its_deadline_while_opening_is_stopped() {
    let w = World::new();
    let child = RefCell::new(String::new());
    let spawned = |id: &str| {
        *child.borrow_mut() = id.to_string();
        tick(&w.at(T0 + 61), &Script::none(), &Head::at("h")).unwrap();
    };
    let busy = Busy {
        fake: &w.fake,
        spawned: &spawned,
        stuck: false,
    };
    let l = Ledger {
        runner: &busy,
        ..w.at(T0)
    };
    start(&l, &spec()).unwrap();
    assert_eq!(
        w.fake.inspect(&child.borrow()).unwrap(),
        crate::runner::Agent::Archived
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE result = 'not-opened'"),
        1
    );
    assert_eq!((w.wakes(), w.n(RESERVED), w.n(PENDING)), (1, 0, 0));
    assert_eq!(w.n("SELECT COUNT(*) FROM leases"), 0);
}

/// Starts a chain, ends the worker, and runs `during` while the reviewer starts. Returns the
/// reviewer session and the lines of that tick.
fn during_review(w: &World, stuck: bool, during: &dyn Fn()) -> (String, Vec<String>) {
    let child = RefCell::new(String::new());
    let count = Cell::new(0);
    let spawned = |id: &str| {
        count.set(count.get() + 1);
        if count.get() == 2 {
            *child.borrow_mut() = id.to_string();
            during();
        }
    };
    let busy = Busy {
        fake: &w.fake,
        spawned: &spawned,
        stuck,
    };
    let l = |t| Ledger {
        runner: &busy,
        ..w.at(t)
    };
    start(&l(T0), &spec()).unwrap();
    let lines = tick(&l(T0 + 5), &Script::of(vec![good("DONE")]), &Head::at("h")).unwrap();
    (child.into_inner(), lines)
}

fn lose_the_reservation(w: &World) {
    w.conn
        .execute_batch("DELETE FROM spawn_reservations")
        .unwrap();
}

fn told(w: &World, session: &str) -> bool {
    let mut st = w
        .conn
        .prepare("SELECT payload_path FROM messages WHERE to_role = 'pm+x'")
        .unwrap();
    let files: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let want = format!("the session {session} is still live");
    files
        .iter()
        .any(|f| std::fs::read_to_string(f).unwrap().contains(&want))
}

#[test]
fn a_child_whose_bind_is_refused_is_stopped_and_the_step_waits() {
    let w = World::new();
    let (child, _) = during_review(&w, false, &|| lose_the_reservation(&w));
    assert_eq!(
        w.fake.inspect(&child).unwrap(),
        crate::runner::Agent::Archived
    );
    assert_eq!((w.wakes(), w.n(PENDING)), (0, 1));
}

#[test]
fn a_refused_child_that_stays_live_ends_the_chain_by_name() {
    let w = World::new();
    let (child, _) = during_review(&w, true, &|| lose_the_reservation(&w));
    assert_eq!((w.wakes(), w.n(PENDING), w.n(RESERVED)), (1, 0, 0));
    assert!(told(&w, &child));
}

fn cancel_it(w: &World, who: &crate::leases::Lease) {
    super::super::cancel::cancel(&w.at(T0 + 5), "c1", who).unwrap();
}

#[test]
fn a_child_of_a_chain_that_was_cancelled_while_it_started_is_stopped() {
    let w = World::new();
    let who = owner(&w);
    let (child, _) = during_review(&w, false, &|| cancel_it(&w, &who));
    assert_eq!(
        w.fake.inspect(&child).unwrap(),
        crate::runner::Agent::Archived
    );
    assert_eq!((w.wakes(), w.n(PENDING), w.n(RESERVED)), (0, 0, 0));
}

#[test]
fn a_child_of_a_cancelled_chain_that_stays_live_is_named_to_the_owner() {
    let w = World::new();
    let who = owner(&w);
    let (child, lines) = during_review(&w, true, &|| cancel_it(&w, &who));
    assert!(told(&w, &child));
    assert_eq!(w.wakes(), 1);
    assert!(lines.iter().any(|x| x.contains(&child)), "{lines:?}");
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chains WHERE state = 'cancelled'"),
        1
    );
}

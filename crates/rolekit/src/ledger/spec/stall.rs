//! The stall rule: an idle child with an uncovered order is stalled unless something will move it.
use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::deliver::deliver;
use crate::ledger::tick::tick_with;
use crate::ledger::verbs::{self, NewMsg};
use crate::ledger::wake::{self, Busy, TimingTable};
use crate::lifecycle::model::LeaseStore;

fn row(w: &World, kind: &str, from: &str, to: &str, scope: &str, generation: i64) -> i64 {
    verbs::enqueue(
        &w.l(),
        NewMsg {
            kind,
            from_role: from,
            to_role: Some(to),
            scope,
            generation,
            status: "queued",
            door: (kind == "ask").then_some("one-way"),
            ..NewMsg::default()
        },
    )
    .unwrap()
    .id
}

fn put(w: &World, kind: &str, from: &str, to: &str) -> i64 {
    row(w, kind, from, to, SCOPE, 1)
}

fn exec(w: &World, sql: &str) {
    w.conn.execute_batch(sql).unwrap();
}

fn ack_all(w: &World, to: &str) {
    exec(
        w,
        &format!("UPDATE messages SET status='acked' WHERE to_role='{to}' AND status='delivered'"),
    );
}

/// An order that reached `to` and that it acked.
fn order(w: &World, from: &str, to: &str, at: i64) {
    put(w, "delegate", from, to);
    deliver(&w.at(at)).unwrap();
    ack_all(w, to);
}

fn idle(w: &World, role: &str, at: i64) {
    wake::set_state(&w.at(at), role, Busy::Idle).unwrap();
}

fn tick_at(w: &World, at: i64) {
    tick_with(&w.at(at), &TimingTable::neutral()).unwrap();
}

fn stalls(w: &World, from: &str) -> i64 {
    w.n(&format!(
        "SELECT COUNT(*) FROM messages WHERE kind='stopped-no-report' AND from_role='{from}'"
    ))
}

fn pair() -> (World, Lease) {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    (w, kid)
}

/// am, its pm (with an order), and the pm's worker.
fn chain_of_three() -> (World, Lease) {
    let w = World::new();
    w.bind("am+x", None, None, SCOPE);
    w.bind("pm+x", Some("am+x"), Some("am+x"), SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    order(&w, "am+x", "pm+x", T0);
    (w, kid)
}

fn report(w: &World, lease: &Lease, status: &str, at: i64) {
    verbs::report(
        &w.at(at),
        &Caller::Session(lease.clone()),
        status,
        None,
        None,
    )
    .unwrap();
}

/// A rotation through the real lifecycle store.
fn rotate(w: &World, role: &str) -> (String, i64) {
    let roster = crate::state::Roster::load(w.dir.path()).unwrap();
    let s =
        crate::wiring_lifecycle::SqlLeases::new(&w.conn, &roster, "2026-01-31T12:00:00Z".into());
    let old = leases::active(&w.conn, role).unwrap().unwrap();
    let session = w.fake.spawn(&[]).unwrap();
    s.begin_rotation(role, old.generation as u64).unwrap();
    let new = s.finish_rotation(role, &session).unwrap();
    (session, new.generation as i64)
}

fn respawn(w: &World, role: &str, parent: &str) -> String {
    leases::retire(&w.conn, role, "2026-01-31T12:00:00Z").unwrap();
    w.bind(role, Some(parent), Some(parent), SCOPE).0
}

#[test]
fn a_coordinator_whose_child_reported_blocked_is_stalled() {
    let (w, kid) = chain_of_three();
    order(&w, "pm+x", "worker+a", T0);
    report(&w, &kid, "BLOCKED", T0 + 10);
    deliver(&w.at(T0 + 20)).unwrap();
    ack_all(&w, "pm+x");
    idle(&w, "pm+x", T0 + 60);
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "pm+x"), 1);
    assert_eq!(stalls(&w, "worker+a"), 0);
}

#[test]
fn a_child_with_nothing_to_do_excuses_nobody() {
    let (w, _) = chain_of_three();
    idle(&w, "pm+x", T0 + 60);
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "pm+x"), 1);
}

#[test]
fn a_dropped_stall_of_the_child_reaches_the_next_level() {
    let (w, _) = chain_of_three();
    order(&w, "pm+x", "worker+a", T0);
    idle(&w, "pm+x", T0 + 60);
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 1);
    assert_eq!(stalls(&w, "pm+x"), 0);
    deliver(&w.at(T0 + 130)).unwrap();
    ack_all(&w, "pm+x");
    tick_at(&w, T0 + 180);
    assert_eq!(stalls(&w, "pm+x"), 1);
}

#[test]
fn an_ask_acked_and_unanswered_does_not_silence_both() {
    let (w, _) = chain_of_three();
    order(&w, "pm+x", "worker+a", T0);
    put(&w, "ask", "worker+a", "pm+x");
    deliver(&w.at(T0 + 10)).unwrap();
    ack_all(&w, "pm+x");
    idle(&w, "pm+x", T0 + 60);
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 0);
    assert_eq!(stalls(&w, "pm+x"), 1);
}

#[test]
fn the_owner_of_an_open_chain_is_not_stalled() {
    let (w, _) = chain_of_three();
    exec(
        &w,
        "INSERT INTO chains (id, owner, scope, spec_json, state, moved_at, created_at)
         VALUES ('c1','pm+x','s','{}','open',0,'2026-01-31T12:00:00Z')",
    );
    idle(&w, "pm+x", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "pm+x"), 0);
    exec(&w, "UPDATE chains SET state='woken'");
    tick_at(&w, T0 + 180);
    assert_eq!(stalls(&w, "pm+x"), 1);
}

#[test]
fn an_open_ask_is_carried_across_a_rotation() {
    let (w, _) = pair();
    order(&w, "pm+x", "worker+a", T0);
    put(&w, "ask", "worker+a", "pm+x");
    deliver(&w.at(T0 + 10)).unwrap();
    rotate(&w, "worker+a");
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 0);
}

#[test]
fn a_done_before_a_rotation_still_covers_the_acked_order() {
    let (w, kid) = pair();
    order(&w, "pm+x", "worker+a", T0);
    report(&w, &kid, "DONE", T0 + 10);
    rotate(&w, "worker+a");
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 0);
}

#[test]
fn a_done_before_a_rotation_covers_an_order_delivered_again() {
    let (w, kid) = pair();
    put(&w, "delegate", "pm+x", "worker+a");
    deliver(&w.at(T0)).unwrap();
    report(&w, &kid, "DONE", T0 + 10);
    rotate(&w, "worker+a");
    deliver(&w.at(T0 + 30)).unwrap();
    ack_all(&w, "worker+a");
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 0);
}

#[test]
fn a_respawned_role_inherits_no_wait() {
    let (w, _) = pair();
    order(&w, "pm+x", "worker+a", T0);
    put(&w, "ask", "worker+a", "pm+x");
    respawn(&w, "worker+a", "pm+x");
    idle(&w, "worker+a", T0 + 60);
    let id = row(&w, "delegate", "pm+x", "worker+a", SCOPE, 1);
    deliver(&w.at(T0 + 30)).unwrap();
    ack_all(&w, "worker+a");
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 1, "order {id}");
}

#[test]
fn a_respawned_role_inherits_no_order() {
    let (w, _) = pair();
    order(&w, "pm+x", "worker+a", T0);
    idle(&w, "worker+a", T0 + 10);
    tick_at(&w, T0 + 20);
    assert_eq!(stalls(&w, "worker+a"), 1);
    respawn(&w, "worker+a", "pm+x");
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 2, "the new holder has no order");
}

#[test]
fn a_respawned_role_inherits_no_report() {
    let (w, kid) = pair();
    order(&w, "pm+x", "worker+a", T0);
    report(&w, &kid, "DONE", T0 + 10);
    respawn(&w, "worker+a", "pm+x");
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 1);
}

#[test]
fn a_delivered_row_excuses_only_for_the_time_limit() {
    let (w, _) = pair();
    idle(&w, "worker+a", T0);
    put(&w, "delegate", "pm+x", "worker+a");
    deliver(&w.at(T0 + 30)).unwrap();
    tick_at(&w, T0 + 60);
    assert_eq!(stalls(&w, "worker+a"), 0);
    tick_at(&w, T0 + 3 * 3600);
    assert_eq!(stalls(&w, "worker+a"), 1);
}

#[test]
fn a_queued_row_that_rides_excuses_nothing() {
    let (w, _) = pair();
    idle(&w, "worker+a", T0);
    put(&w, "report", "pm+x", "worker+a");
    let table = TimingTable::parse(r#"{"timing":{"report":"ride"}}"#).unwrap();
    tick_with(&w.at(T0 + 60), &table).unwrap();
    assert_eq!(stalls(&w, "worker+a"), 1);
}

#[test]
fn a_queued_row_of_another_scope_excuses_nothing() {
    let (w, _) = pair();
    idle(&w, "worker+a", T0);
    row(&w, "delegate", "pm+x", "worker+a", "other", 1);
    tick_at(&w, T0 + 60);
    assert_eq!(stalls(&w, "worker+a"), 1);
}

#[test]
fn a_child_with_no_order_is_alarmed_once_for_each_generation() {
    let (w, _) = pair();
    idle(&w, "worker+a", T0);
    tick_at(&w, T0 + 10);
    wake::set_state(&w.at(T0 + 20), "worker+a", Busy::Running).unwrap();
    idle(&w, "worker+a", T0 + 30);
    tick_at(&w, T0 + 40);
    assert_eq!(stalls(&w, "worker+a"), 1);
    wake::set_state(&w.at(T0 + 50), "worker+a", Busy::Closed).unwrap();
    tick_at(&w, T0 + 60);
    assert_eq!(stalls(&w, "worker+a"), 1, "idle to closed is one stop");
}

#[test]
fn a_notification_does_not_end_a_wait() {
    let (w, _) = pair();
    order(&w, "pm+x", "worker+a", T0);
    put(&w, "escalate", "worker+a", "pm+x");
    put(&w, "notification", "operator", "worker+a");
    deliver(&w.at(T0 + 10)).unwrap();
    ack_all(&w, "worker+a");
    idle(&w, "worker+a", T0 + 60);
    tick_at(&w, T0 + 120);
    assert_eq!(stalls(&w, "worker+a"), 0);
}

#[test]
fn a3_releases_a_ride_row_past_the_hold_ceiling() {
    let (w, _) = pair();
    put(&w, "ask", "pm+x", "worker+a");
    exec(&w, "UPDATE messages SET status='acked' WHERE kind='ask'");
    wake::set_state(&w.at(T0), "pm+x", Busy::Running).unwrap();
    let id = put(&w, "report", "worker+a", "pm+x");
    let table = TimingTable::parse(r#"{"timing":{"report":"ride"}}"#).unwrap();
    tick_with(&w.at(T0 + 3 * 3600), &table).unwrap();
    assert_eq!(verbs::get(&w.l(), id).unwrap().unwrap().status, "delivered");
}

#[test]
fn a_burst_payload_that_cannot_be_written_keeps_the_rows_and_the_alarm() {
    let mut w = World::new();
    w.conn = crate::ledger::open(w.dir.path()).unwrap();
    std::fs::write(w.dir.path().join("alarms"), "not a directory").unwrap();
    w.bind("pm+x", None, None, SCOPE);
    for k in ["a", "b", "c"] {
        w.bind(&format!("worker+{k}"), Some("pm+x"), Some("pm+x"), SCOPE);
        idle(&w, &format!("worker+{k}"), T0);
    }
    let table = TimingTable::parse(r#"{"burst_max":1}"#).unwrap();
    tick_with(&w.at(T0 + 60), &table).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind='stopped-no-report' AND status='queued'"),
        3
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind='alarm' AND payload_path IS NULL"),
        1
    );
}

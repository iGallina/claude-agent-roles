//! W3 (R1 step 4): an idle child with no report wakes its owner in one tick.
use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::tick::tick_with;
use crate::ledger::verbs;
use crate::ledger::wake::{self, Busy, TimingTable};

fn count(w: &World, kind: &str) -> i64 {
    w.n(&format!(
        "SELECT COUNT(*) FROM messages WHERE kind = '{kind}'"
    ))
}

#[test]
fn an_idle_child_with_no_report_wakes_its_owner_in_one_tick() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    wake::set_state(&w.l(), "worker+a", Busy::Idle).unwrap();
    let t = TimingTable::neutral();
    tick_with(&w.l(), &t).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 1);
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'stopped-no-report' AND to_role = 'pm+x' AND from_role = 'worker+a'"),
        1
    );
    tick_with(&w.at(T0 + 60), &t).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 1, "none on the next tick");
}

#[test]
fn a_child_never_seen_is_not_idle() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 0);
}

#[test]
fn a_running_child_wakes_nobody() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    wake::set_state(&w.l(), "worker+a", Busy::Running).unwrap();
    tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 0);
}

#[test]
fn an_idle_child_that_reported_wakes_nobody() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    verbs::report(&w.l(), &Caller::Session(kid), "DONE", None, None).unwrap();
    wake::set_state(&w.l(), "worker+a", Busy::Idle).unwrap();
    tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 0);
}

#[test]
fn an_idle_child_that_waits_on_an_open_ask_wakes_nobody() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let spec = serde_json::from_str(
        r#"{"options":[{"label":"l","effect":"deploy","undo":null}],"recommended":0}"#,
    )
    .unwrap();
    verbs::ask(&w.l(), &Caller::Session(kid), &spec, None, None).unwrap();
    wake::set_state(&w.l(), "worker+a", Busy::Idle).unwrap();
    tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 0);
}

#[test]
fn a_burst_folds_into_one_alarm() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    for k in ["a", "b", "c", "d", "e"] {
        w.bind(&format!("worker+{k}"), Some("pm+x"), Some("pm+x"), SCOPE);
        wake::set_state(&w.l(), &format!("worker+{k}"), Busy::Idle).unwrap();
    }
    let t = TimingTable::parse(r#"{"burst_max":2}"#).unwrap();
    tick_with(&w.l(), &t).unwrap();
    // Two rows go out one by one; the other three are recorded and closed; one alarm row says so.
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'stopped-no-report' AND status = 'queued'"),
        2
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'stopped-no-report' AND status = 'closed'"),
        3
    );
    assert_eq!(count(&w, "alarm"), 1);
    tick_with(&w.at(T0 + 60), &t).unwrap();
    assert_eq!(count(&w, "stopped-no-report"), 5, "no repeat");
    assert_eq!(count(&w, "alarm"), 1, "no second alarm");
}

#[test]
fn a_burst_alarm_names_every_stalled_child_and_the_count() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    for k in ["a", "b", "c", "d", "e"] {
        w.bind(&format!("worker+{k}"), Some("pm+x"), Some("pm+x"), SCOPE);
        wake::set_state(&w.l(), &format!("worker+{k}"), Busy::Idle).unwrap();
    }
    tick_with(&w.l(), &TimingTable::parse(r#"{"burst_max":2}"#).unwrap()).unwrap();
    let path: String = w
        .conn
        .query_row(
            "SELECT payload_path FROM messages WHERE kind = 'alarm' AND to_role = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("stopped-no-report 5"), "{text}");
    for k in ["a", "b", "c", "d", "e"] {
        assert!(text.contains(&format!("worker+{k}")), "{text}");
    }
}

fn row(w: &World, kind: &str, from: &str, to: &str) -> i64 {
    verbs::enqueue(
        &w.l(),
        verbs::NewMsg {
            kind,
            from_role: from,
            to_role: Some(to),
            scope: SCOPE,
            generation: 1,
            status: "queued",
            ..Default::default()
        },
    )
    .unwrap()
    .id
}

fn pair_idle() -> World {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    wake::set_state(&w.l(), "worker+a", Busy::Idle).unwrap();
    w
}

fn stalls(w: &World) -> i64 {
    tick_with(&w.at(T0 + 120), &TimingTable::neutral()).unwrap();
    count(w, "stopped-no-report")
}

#[test]
fn a_child_with_a_row_on_its_way_is_not_stalled() {
    let w = pair_idle();
    row(&w, "answer", "operator", "worker+a");
    assert_eq!(stalls(&w), 0);
}

#[test]
fn a_row_delivered_after_the_child_went_idle_is_still_on_its_way() {
    let w = pair_idle();
    row(&w, "answer", "operator", "worker+a");
    crate::ledger::deliver::deliver(&w.at(T0 + 30)).unwrap();
    assert_eq!(stalls(&w), 0);
}

#[test]
fn a_row_the_child_had_a_turn_with_excuses_nothing() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    row(&w, "delegate", "pm+x", "worker+a");
    crate::ledger::deliver::deliver(&w.l()).unwrap();
    wake::set_state(&w.at(T0 + 60), "worker+a", Busy::Idle).unwrap();
    assert_eq!(stalls(&w), 1, "delivered, never acked, turn ended");
}

#[test]
fn a_child_that_said_it_waits_is_not_stalled() {
    for kind in ["blocked", "decision", "escalate"] {
        let w = pair_idle();
        row(&w, kind, "worker+a", "pm+x");
        assert_eq!(stalls(&w), 0, "{kind}");
    }
}

#[test]
fn a_wait_ends_when_a_newer_row_reaches_the_child() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    row(&w, "blocked", "worker+a", "pm+x");
    row(&w, "delegate", "pm+x", "worker+a");
    crate::ledger::deliver::deliver(&w.l()).unwrap();
    wake::set_state(&w.at(T0 + 60), "worker+a", Busy::Idle).unwrap();
    assert_eq!(stalls(&w), 1);
}

#[test]
fn a_coordinator_that_waits_on_its_child_is_not_stalled() {
    let w = World::new();
    w.bind("am+x", None, None, SCOPE);
    w.bind("pm+x", Some("am+x"), Some("am+x"), SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    wake::set_state(&w.l(), "pm+x", Busy::Idle).unwrap();
    wake::set_state(&w.l(), "worker+a", Busy::Running).unwrap();
    assert_eq!(stalls(&w), 0);
}

/// Order, delivery, and a child that reports on it.
fn ordered(w: &World, at: i64) {
    row(w, "delegate", "pm+x", "worker+a");
    crate::ledger::deliver::deliver(&w.at(at)).unwrap();
}

fn turn(w: &World, at: i64) {
    wake::set_state(&w.at(at - 1), "worker+a", Busy::Running).unwrap();
    wake::set_state(&w.at(at), "worker+a", Busy::Idle).unwrap();
}

fn tick_at(w: &World, at: i64) -> i64 {
    tick_with(&w.at(at), &TimingTable::neutral()).unwrap();
    count(w, "stopped-no-report")
}

#[test]
fn a_second_task_that_stalls_after_a_done_is_reported() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    ordered(&w, T0);
    verbs::report(&w.at(T0 + 10), &Caller::Session(kid), "DONE", None, None).unwrap();
    turn(&w, T0 + 20);
    assert_eq!(tick_at(&w, T0 + 30), 0);
    ordered(&w, T0 + 40);
    turn(&w, T0 + 50);
    assert_eq!(tick_at(&w, T0 + 60), 1);
    assert_eq!(tick_at(&w, T0 + 90), 1, "once for one order");
}

#[test]
fn a_report_made_before_the_order_arrived_does_not_cover_it() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    row(&w, "delegate", "pm+x", "worker+a");
    // The order is held while the child works; the child reports its earlier task.
    verbs::report(&w.at(T0 + 10), &Caller::Session(kid), "DONE", None, None).unwrap();
    crate::ledger::deliver::deliver(&w.at(T0 + 20)).unwrap();
    turn(&w, T0 + 30);
    assert_eq!(tick_at(&w, T0 + 40), 1);
}

#[test]
fn a_second_idle_episode_after_a_first_alarm_is_reported() {
    let w = pair_idle();
    assert_eq!(tick_at(&w, T0 + 10), 1);
    turn(&w, T0 + 60);
    assert_eq!(tick_at(&w, T0 + 70), 2);
    assert_eq!(tick_at(&w, T0 + 80), 2, "once for one episode");
}

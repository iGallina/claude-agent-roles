//! No-interrupt rules A1 to A4 (R1 step 3).
use super::*;
use crate::ledger::deliver::deliver_with;
use crate::ledger::tick::tick_with;
use crate::ledger::verbs::{self, NewMsg};
use crate::ledger::wake::{self, Busy, TimingTable};

fn put(w: &World, kind: &str, from: &str, to: &str, status: &str, parent: Option<i64>) -> i64 {
    verbs::enqueue(
        &w.l(),
        NewMsg {
            kind,
            from_role: from,
            to_role: Some(to),
            scope: SCOPE,
            generation: 1,
            status,
            parent_id: parent,
            door: (kind == "ask").then_some("one-way"),
            ..NewMsg::default()
        },
    )
    .unwrap()
    .id
}

fn st(w: &World, id: i64) -> String {
    verbs::get(&w.l(), id).unwrap().unwrap().status
}

fn pair(w: &World) {
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
}

/// `answer` rides and the holder runs: the table and the busy hold both say wait.
fn ride_answers() -> TimingTable {
    TimingTable::parse(r#"{"timing":{"answer":"ride","report":"ride"}}"#).unwrap()
}

#[test]
fn a1_an_awaited_reply_passes_a_running_holder() {
    let w = World::new();
    pair(&w);
    let ask = put(&w, "ask", "pm+x", "worker+a", "acked", None);
    let reply = put(&w, "answer", "worker+a", "pm+x", "queued", Some(ask));
    wake::set_state(&w.l(), "pm+x", Busy::Tool).unwrap();
    let d = deliver_with(&w.l(), &ride_answers()).unwrap();
    assert_eq!(d.delivered, vec![reply]);
}

#[test]
fn a1_a_reply_nobody_awaits_does_not_pass() {
    let w = World::new();
    pair(&w);
    // The ask came from the worker, not from the holder: pm awaits nothing.
    let ask = put(&w, "ask", "worker+a", "pm+x", "acked", None);
    let other = put(&w, "answer", "worker+a", "pm+x", "queued", Some(ask));
    let unlinked = put(&w, "report", "worker+a", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let d = deliver_with(&w.l(), &ride_answers()).unwrap();
    assert!(d.delivered.is_empty());
    assert_eq!(st(&w, other), "queued");
    assert_eq!(st(&w, unlinked), "queued");
}

#[test]
fn a1_the_pass_takes_no_other_row_along() {
    let w = World::new();
    pair(&w);
    let ask = put(&w, "ask", "pm+x", "worker+a", "acked", None);
    let reply = put(&w, "answer", "worker+a", "pm+x", "queued", Some(ask));
    let other = put(&w, "report", "worker+a", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let d = deliver_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert_eq!(d.delivered, vec![reply]);
    assert_eq!(st(&w, other), "queued");
}

#[test]
fn a2_the_ask_line_tells_the_caller_to_end_its_turn() {
    let hint = verbs::wait_hint(7);
    assert!(hint.contains("end your turn"), "{hint}");
    assert!(hint.contains("ASK-7"), "{hint}");
    assert!(!hint.to_lowercase().contains("poll"), "{hint}");
}

#[test]
fn a3_tick_breaks_a_wait_for_cycle_once() {
    let w = World::new();
    pair(&w);
    // pm waits on worker's answer; worker's report to pm is held because pm runs.
    put(&w, "ask", "pm+x", "worker+a", "acked", None);
    let held = put(&w, "report", "worker+a", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let t = TimingTable::neutral();
    assert!(deliver_with(&w.l(), &t).unwrap().delivered.is_empty());
    let lines = tick_with(&w.l(), &t).unwrap();
    assert_eq!(lines, vec![format!("ALARM wait-cycle ROW-{held}")]);
    assert_eq!(st(&w, held), "delivered");
    assert!(tick_with(&w.l(), &t).unwrap().is_empty());
}

#[test]
fn a3_a_held_row_with_no_cycle_stays_held() {
    let w = World::new();
    pair(&w);
    let held = put(&w, "report", "worker+a", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let lines = tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert!(lines.is_empty());
    assert_eq!(st(&w, held), "queued");
}

#[test]
fn a3_a_closed_ask_is_no_edge() {
    let w = World::new();
    pair(&w);
    put(&w, "ask", "pm+x", "worker+a", "closed", None);
    let held = put(&w, "report", "worker+a", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    assert!(
        tick_with(&w.l(), &TimingTable::neutral())
            .unwrap()
            .is_empty()
    );
    assert_eq!(st(&w, held), "queued");
}

#[test]
fn a3_a_three_role_cycle_is_broken() {
    let w = World::new();
    w.bind("cos", None, None, SCOPE);
    w.bind("am+x", Some("cos"), Some("cos"), SCOPE);
    w.bind("pm+x", Some("am+x"), Some("am+x"), SCOPE);
    put(&w, "ask", "pm+x", "am+x", "acked", None);
    put(&w, "ask", "am+x", "cos", "acked", None);
    let held = put(&w, "report", "cos", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let lines = tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert_eq!(lines, vec![format!("ALARM wait-cycle ROW-{held}")]);
    assert_eq!(st(&w, held), "delivered");
}

#[test]
fn a4_busy_is_what_the_ledger_recorded() {
    let w = World::new();
    assert_eq!(wake::state(&w.l(), "pm+x").unwrap(), Busy::Idle);
    wake::set_state(&w.at(T0), "pm+x", Busy::Running).unwrap();
    wake::set_state(&w.at(T0 + 60), "pm+x", Busy::Running).unwrap();
    let since: String = w
        .conn
        .query_row(
            "SELECT since FROM agent_state WHERE role_key = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        since,
        crate::clock::rfc3339(T0),
        "same state keeps its start"
    );
    wake::set_state(&w.at(T0 + 120), "pm+x", Busy::Tool).unwrap();
    assert!(wake::state(&w.l(), "pm+x").unwrap().is_busy());
    wake::set_state(&w.at(T0 + 180), "pm+x", Busy::Closed).unwrap();
    assert!(!wake::state(&w.l(), "pm+x").unwrap().is_busy());
}

#[test]
fn a3_two_crossing_rows_with_no_ask_stay_held() {
    let w = World::new();
    pair(&w);
    let down = put(&w, "delegate", "pm+x", "worker+a", "queued", None);
    let up = put(&w, "report", "worker+a", "pm+x", "queued", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    wake::set_state(&w.l(), "worker+a", Busy::Running).unwrap();
    let lines = tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(st(&w, down), "queued");
    assert_eq!(st(&w, up), "queued");
}

#[test]
fn a3_a_row_from_the_holder_to_itself_is_no_cycle() {
    let w = World::new();
    pair(&w);
    let held = put(&w, "alarm", "pm+x", "pm+x", "queued", None);
    put(&w, "ask", "pm+x", "worker+a", "acked", None);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let lines = tick_with(&w.l(), &TimingTable::neutral()).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(st(&w, held), "queued");
}

#[test]
fn a3_an_idle_holder_is_not_woken_by_a_cycle() {
    let w = World::new();
    pair(&w);
    put(&w, "ask", "pm+x", "worker+a", "acked", None);
    let held = put(&w, "report", "worker+a", "pm+x", "queued", None);
    let lines = tick_with(&w.l(), &ride_answers()).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(st(&w, held), "queued");
}

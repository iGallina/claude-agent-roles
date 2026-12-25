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

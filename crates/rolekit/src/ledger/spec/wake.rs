//! Timing table and busy hold (R1 steps 2 and 3): `kind -> now | ride | max wait`, read by delivery.
use super::*;
use crate::ledger::deliver::deliver_with;
use crate::ledger::verbs::{self, NewMsg};
use crate::ledger::wake::{self, Busy, TimingTable};

fn table(json: &str) -> TimingTable {
    TimingTable::parse(json).unwrap()
}

fn put(w: &World, kind: &str, from: &str, to: &str) -> i64 {
    verbs::enqueue(
        &w.l(),
        NewMsg {
            kind,
            from_role: from,
            to_role: Some(to),
            scope: SCOPE,
            generation: 1,
            status: "queued",
            ..NewMsg::default()
        },
    )
    .unwrap()
    .id
}

fn status(w: &World, id: i64) -> String {
    verbs::get(&w.l(), id).unwrap().unwrap().status
}

fn pair(w: &World) {
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
}

#[test]
fn neutral_defaults_name_no_preference() {
    let t = TimingTable::neutral();
    for k in [
        "report",
        "blocked",
        "decision",
        "error",
        "urgent",
        "notification",
        "ask",
        "answer",
    ] {
        assert_eq!(t.timing(k), wake::Timing::Now, "{k}");
    }
}

#[test]
fn a_bad_table_is_refused() {
    assert!(TimingTable::parse(r#"{"timing":{"nonsense":"now"}}"#).is_err());
    assert!(TimingTable::parse(r#"{"timing":{"report":"soon"}}"#).is_err());
    assert!(TimingTable::parse(r#"{"timing":{"report":{"max_wait":"x"}}}"#).is_err());
    assert!(TimingTable::parse("not json").is_err());
}

#[test]
fn ride_does_not_wake() {
    let w = World::new();
    pair(&w);
    let id = put(&w, "report", "worker+a", "pm+x");
    let t = table(r#"{"timing":{"report":"ride"}}"#);
    let d = deliver_with(&w.l(), &t).unwrap();
    assert!(d.delivered.is_empty());
    assert_eq!(status(&w, id), "queued");
    assert_eq!(w.fake.wakes(), 2, "only the two spawns");
}

#[test]
fn a_ride_row_goes_out_with_a_row_that_wakes() {
    let w = World::new();
    pair(&w);
    let r = put(&w, "report", "worker+a", "pm+x");
    let b = put(&w, "blocked", "worker+a", "pm+x");
    let t = table(r#"{"timing":{"report":"ride","blocked":"now"}}"#);
    let d = deliver_with(&w.l(), &t).unwrap();
    assert_eq!(d.delivered, vec![r, b]);
}

#[test]
fn now_wakes_when_the_holder_is_not_busy() {
    let w = World::new();
    pair(&w);
    let id = put(&w, "blocked", "worker+a", "pm+x");
    let t = table(r#"{"timing":{"blocked":"now"}}"#);
    wake::set_state(&w.l(), "pm+x", Busy::Idle).unwrap();
    assert_eq!(deliver_with(&w.l(), &t).unwrap().delivered, vec![id]);
}

#[test]
fn busy_holds_and_the_turn_end_releases() {
    let w = World::new();
    pair(&w);
    let id = put(&w, "blocked", "worker+a", "pm+x");
    let t = table(r#"{"timing":{"blocked":"now"}}"#);
    for busy in [Busy::Running, Busy::Tool] {
        wake::set_state(&w.l(), "pm+x", busy).unwrap();
        assert!(deliver_with(&w.l(), &t).unwrap().delivered.is_empty());
        assert_eq!(status(&w, id), "queued");
    }
    wake::set_state(&w.l(), "pm+x", Busy::Idle).unwrap();
    assert_eq!(deliver_with(&w.l(), &t).unwrap().delivered, vec![id]);
}

#[test]
fn max_wait_rides_until_its_ceiling() {
    let w = World::new();
    pair(&w);
    let id = put(&w, "notification", "worker+a", "pm+x");
    let t = table(r#"{"timing":{"notification":{"max_wait":"30m"}}}"#);
    assert!(
        deliver_with(&w.at(T0 + 29 * 60), &t)
            .unwrap()
            .delivered
            .is_empty()
    );
    assert_eq!(
        deliver_with(&w.at(T0 + 31 * 60), &t).unwrap().delivered,
        vec![id]
    );
}

#[test]
fn a_holder_that_is_busy_holds_a_max_wait_row_too() {
    let w = World::new();
    pair(&w);
    put(&w, "notification", "worker+a", "pm+x");
    let t = table(r#"{"timing":{"notification":{"max_wait":"1m"}}}"#);
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    assert!(
        deliver_with(&w.at(T0 + 600), &t)
            .unwrap()
            .delivered
            .is_empty()
    );
}

#[test]
fn plain_deliver_keeps_the_old_behaviour() {
    let w = World::new();
    pair(&w);
    let id = put(&w, "report", "worker+a", "pm+x");
    wake::set_state(&w.l(), "pm+x", Busy::Running).unwrap();
    let d = crate::ledger::deliver::deliver(&w.l()).unwrap();
    assert_eq!(d.delivered, vec![id]);
}

#[test]
fn an_unacked_delivered_row_does_not_release_ride_rows() {
    let w = World::new();
    pair(&w);
    let t = table(r#"{"timing":{"report":"ride"}}"#);
    let b = put(&w, "blocked", "worker+a", "pm+x");
    assert_eq!(deliver_with(&w.l(), &t).unwrap().delivered, vec![b]);
    let r = put(&w, "report", "worker+a", "pm+x");
    assert!(deliver_with(&w.l(), &t).unwrap().delivered.is_empty());
    assert_eq!(status(&w, r), "queued");
}

#[test]
fn a_row_to_a_chain_raises_no_holder_alarm() {
    let w = World::new();
    pair(&w);
    let id = put(&w, "report", "worker+a", "chain+c1");
    let d = crate::ledger::deliver::deliver(&w.l()).unwrap();
    assert!(d.alarms.is_empty(), "{:?}", d.alarms);
    assert!(
        deliver_with(&w.l(), &TimingTable::neutral())
            .unwrap()
            .alarms
            .is_empty()
    );
    assert_eq!(status(&w, id), "queued");
}

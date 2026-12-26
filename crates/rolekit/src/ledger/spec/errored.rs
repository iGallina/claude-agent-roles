//! A holder whose turn ended in an error gets no send; its rows wait, with one alarm at 60 minutes.
use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::deliver::{deliver, deliver_only, deliver_with};
use crate::ledger::verbs;
use crate::ledger::wake::{Busy, TimingTable, set_state};

#[test]
fn an_error_holder_gets_no_send_and_one_alarm_at_60_minutes() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let p = w.payload("x");
    let id = verbs::send(&w.l(), &Caller::Operator, "pm+x", &p, Some(SCOPE), None)
        .unwrap()
        .id;
    let t = TimingTable::neutral();
    set_state(&w.l(), "pm+x", Busy::Errored).unwrap();
    let pass = |at: i64| deliver_with(&w.at(T0 + at), &t).unwrap();
    for (at, alarms) in [(0, 0), (3599, 0), (3600, 1), (7200, 0), (86_400, 0)] {
        let d = pass(at);
        assert!(d.delivered.is_empty(), "sent at {at}");
        assert_eq!(d.alarms.len(), alarms, "at {at}: {:?}", d.alarms);
    }
    // The paths with no timing table hold too.
    assert!(deliver(&w.l()).unwrap().delivered.is_empty());
    assert!(
        deliver_only(&w.l(), &[id].into())
            .unwrap()
            .delivered
            .is_empty()
    );
    set_state(&w.at(T0 + 86_500), "pm+x", Busy::Idle).unwrap();
    assert_eq!(pass(86_500).delivered, vec![id]);
}

#[test]
fn a_long_idle_holder_that_errors_starts_a_new_stretch() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    set_state(&w.l(), "pm+x", Busy::Idle).unwrap();
    set_state(&w.at(T0 + 7200), "pm+x", Busy::Errored).unwrap();
    let p = w.payload("x");
    verbs::send(&w.l(), &Caller::Operator, "pm+x", &p, Some(SCOPE), None).unwrap();
    let d = deliver_with(&w.at(T0 + 7200), &TimingTable::neutral()).unwrap();
    assert!(d.alarms.is_empty(), "{:?}", d.alarms);
}

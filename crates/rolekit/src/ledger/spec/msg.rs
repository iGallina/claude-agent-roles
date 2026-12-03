use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::{deliver, tick, verbs};

#[test]
fn three_records() {
    let w = World::new();
    let (_, pm) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let m = verbs::report(&w.l(), &Caller::Session(kid), "DONE", Some(&p), None).unwrap();
    assert_eq!(m.status, "queued");
    deliver::deliver(&w.l()).unwrap();
    assert_eq!(
        verbs::get(&w.l(), m.id).unwrap().unwrap().status,
        "delivered"
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM message_records WHERE record = 'delivery'"),
        1
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM message_records WHERE record = 'receipt'"),
        0
    );
    verbs::ack(&w.l(), &Caller::Session(pm), m.id).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM message_records WHERE record = 'receipt'"),
        1
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM message_records WHERE record = 'outcome'"),
        1
    );
    assert_eq!(verbs::get(&w.l(), m.id).unwrap().unwrap().status, "closed");
}

#[test]
fn no_holder_holds_and_alarms_once() {
    let w = World::new();
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("SECRET");
    let m = verbs::report(&w.l(), &Caller::Session(kid), "DONE", Some(&p), None).unwrap();
    let d1 = deliver::deliver(&w.l()).unwrap();
    let d2 = deliver::deliver(&w.at(T0 + 60)).unwrap();
    assert_eq!(d1.alarms, vec!["ALARM no-holder pm+x".to_string()]);
    assert!(d2.alarms.is_empty());
    assert!(d1.delivered.is_empty());
    assert_eq!(verbs::get(&w.l(), m.id).unwrap().unwrap().status, "queued");
    assert!(!d1.alarms[0].contains("SECRET"));
    // Forwarded to no other role: nobody else holds anything.
    assert!(
        w.fake
            .list(&[])
            .unwrap()
            .iter()
            .all(|id| w.fake.inbox(id).is_empty())
    );
}

#[test]
fn scope_mismatch_refused() {
    let w = World::new();
    w.bind("pm+x", None, None, "other");
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let m = verbs::report(&w.l(), &Caller::Session(kid), "DONE", Some(&p), None).unwrap();
    let d = deliver::deliver(&w.l()).unwrap();
    assert!(d.delivered.is_empty());
    assert!(d.refused[0].starts_with("MSG-6"));
    assert_eq!(verbs::get(&w.l(), m.id).unwrap().unwrap().status, "queued");
}

#[test]
fn overdue_alarm_once_and_stopped_no_report_once() {
    let w = World::new();
    let (_, _pm) = w.bind("pm+x", None, None, SCOPE);
    let (kid_id, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let spec = serde_json::from_str(
        r#"{"options":[{"label":"l","effect":"deploy","undo":null}],"recommended":0}"#,
    )
    .unwrap();
    let (ask, line) = verbs::ask(&w.l(), &Caller::Session(kid), &spec, Some("10m"), None).unwrap();
    assert_eq!(line, format!("WAIT ASK-{}", ask.id));
    deliver::deliver(&w.l()).unwrap();
    assert!(tick::tick(&w.at(T0 + 9 * 60)).unwrap().is_empty());
    assert_eq!(tick::tick(&w.at(T0 + 11 * 60)).unwrap().len(), 1);
    assert!(tick::tick(&w.at(T0 + 12 * 60)).unwrap().is_empty());
    w.fake.archive(&kid_id).unwrap();
    tick::tick(&w.at(T0 + 13 * 60)).unwrap();
    tick::tick(&w.at(T0 + 14 * 60)).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'stopped-no-report'"),
        1
    );
}

#[test]
fn ack_by_the_wrong_role_refused() {
    let w = World::new();
    let (_, pm) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let m = verbs::report(
        &w.l(),
        &Caller::Session(kid.clone()),
        "DONE",
        Some(&p),
        None,
    )
    .unwrap();
    deliver::deliver(&w.l()).unwrap();
    assert_eq!(
        verbs::ack(&w.l(), &Caller::Session(kid), m.id)
            .unwrap_err()
            .code,
        2
    );
    assert!(verbs::ack(&w.l(), &Caller::Session(pm), m.id).is_ok());
}

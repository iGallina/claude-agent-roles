use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::verbs;

#[test]
fn one_active_for_each_key() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let id = w.fake.spawn(&[]).unwrap();
    let e = leases::bind(
        &w.conn,
        &Bind {
            role_key: "pm+x",
            session_id: &id,
            spawned_by_role: None,
            reply_to_role: None,
            scope: SCOPE,
        },
        "t",
    );
    assert_eq!(e.unwrap_err().code, 2);
    // The index also holds against a raw insert.
    let raw =
        w.conn.execute("INSERT INTO leases (role_key, generation, state, scope, updated_at) VALUES ('pm+x', 9, 'active', 's', 't')", []);
    assert!(raw.is_err());
}

#[test]
fn bind_increments_generation() {
    let w = World::new();
    let (_, a) = w.bind("pm+x", None, None, SCOPE);
    leases::retire(&w.conn, "pm+x", "t").unwrap();
    let (_, b) = w.bind("pm+x", None, None, SCOPE);
    leases::vacate(&w.conn, "pm+x", "t").unwrap();
    let (_, c) = w.bind("pm+x", None, None, SCOPE);
    assert_eq!((a.generation, b.generation, c.generation), (1, 2, 3));
    assert_eq!(
        leases::active(&w.conn, "pm+x").unwrap().unwrap().generation,
        3
    );
}

#[test]
fn stale_generation_refused() {
    let w = World::new();
    let (_, old) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let r = verbs::report(&w.l(), &Caller::Session(kid), "DONE", Some(&p), None).unwrap();
    crate::ledger::deliver::deliver(&w.l()).unwrap();
    leases::retire(&w.conn, "pm+x", "t").unwrap();
    w.bind("pm+x", None, None, SCOPE);
    // The retired generation cannot ack; the new one can.
    assert_eq!(verbs::ack_at(&w.l(), &old, r.id).unwrap_err().code, 2);
    let cur = leases::active(&w.conn, "pm+x").unwrap().unwrap();
    assert!(verbs::ack_at(&w.l(), &cur, r.id).is_ok());
}

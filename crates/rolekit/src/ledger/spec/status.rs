use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::{status, verbs};

#[test]
fn hops_and_two_way_counts() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let one = serde_json::from_str(
        r#"{"options":[{"label":"l","effect":"deploy","undo":null}],"recommended":0}"#,
    )
    .unwrap();
    let two = serde_json::from_str(
        r#"{"options":[{"label":"l","effect":"read","undo":null}],"recommended":0}"#,
    )
    .unwrap();
    assert_eq!(
        status::counters(&w.l()).unwrap(),
        status::Counters {
            hops_per_ask: 0.0,
            two_way_reached_owner: 0
        }
    );
    let who = Caller::Session(kid);
    verbs::ask(&w.l(), &who, &two, None, None).unwrap();
    let (a1, _) = verbs::ask(&w.l(), &who, &one, None, None).unwrap();
    let (a2, _) = verbs::ask(&w.l(), &who, &one, None, None).unwrap();
    let c = status::counters(&w.l()).unwrap();
    assert_eq!((c.hops_per_ask, c.two_way_reached_owner), (1.0, 0));
    // The second ask is escalated once: its tree has 2 hops, the mean is 1.5.
    let esc = verbs::escalate(&w.l(), &who, &p, None).unwrap();
    w.conn
        .execute(
            "UPDATE messages SET parent_id = ?1 WHERE id = ?2",
            [a2.id, esc.id],
        )
        .unwrap();
    let _ = a1;
    assert_eq!(status::counters(&w.l()).unwrap().hops_per_ask, 1.5);
    // A two-way row with a receiver (never produced by code) is counted.
    w.conn
        .execute(
            "UPDATE messages SET to_role = 'pm+x' WHERE door = 'two-way'",
            [],
        )
        .unwrap();
    assert_eq!(status::counters(&w.l()).unwrap().two_way_reached_owner, 1);
    assert_eq!(status::lines(&w.l()).unwrap()[1], "two_way_reached_owner 1");
}

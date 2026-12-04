use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::{cli, verbs};

#[test]
fn stamps_ignore_arguments() {
    // A session verb accepts no field that code stamps or computes: each is refused with exit 2.
    let w = World::new();
    for (cmd, extra) in [
        ("report", vec!["--status", "DONE", "--from-role", "cos"]),
        ("report", vec!["--status", "DONE", "--generation", "9"]),
        ("report", vec!["--status", "DONE", "--scope", "x"]),
        ("report", vec!["--status", "DONE", "--to-role", "cos"]),
        ("report", vec!["--status", "DONE", "--origin", "{}"]),
        ("ask", vec!["--options", "o.json", "--created-at", "x"]),
        (
            "answer",
            vec!["--id", "1", "--payload", "p", "--to-role", "cos"],
        ),
        ("escalate", vec!["--payload", "p", "--to-role", "cos"]),
    ] {
        let args: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
        let r = cli::dispatch(cmd, &args, w.dir.path(), &w.fake).expect("owned command");
        assert_eq!(r.unwrap_err().code, 2, "{cmd} {extra:?}");
    }
    // Nothing was opened or stored.
    assert!(!w.dir.path().join(crate::ledger::DB_FILE).exists());
    // The stamps come from the lease.
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let m = verbs::report(&w.l(), &Caller::Session(kid.clone()), "DONE", None, None).unwrap();
    assert_eq!(
        (m.from_role.as_str(), m.generation, m.scope.as_str()),
        ("worker+a", kid.generation, SCOPE)
    );
    assert_eq!(m.to_role.as_deref(), Some("pm+x"));
}

#[test]
fn send_refused_for_session() {
    let w = World::new();
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    assert_eq!(
        verbs::send(&w.l(), &Caller::Session(kid), "pm+x", &p, Some("s"), None)
            .unwrap_err()
            .code,
        2
    );
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
    assert!(verbs::send(&w.l(), &Caller::Operator, "pm+x", &p, Some("s"), None).is_ok());
}

#[test]
fn two_way_ask_proceeds_with_no_receiver() {
    let w = World::new();
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let spec =
        serde_json::from_str(r#"{"options":[{"label":"l","effect":"spawn-researcher","undo":"rolekit archive x"}],"recommended":0}"#)
            .unwrap();
    let (m, line) = verbs::ask(&w.l(), &Caller::Session(kid), &spec, None, None).unwrap();
    assert_eq!(line, "PROCEED");
    assert_eq!((m.door.as_deref(), m.to_role), (Some("two-way"), None));
    let d: serde_json::Value = serde_json::from_str(&m.decided.unwrap()).unwrap();
    assert_eq!(d["rule"], "spawn-researcher");
    assert_eq!(d["override_until"], crate::clock::rfc3339(T0 + 86400));
}

#[test]
fn answer_goes_to_the_asker_and_closes_the_ask() {
    let w = World::new();
    let (_, pm) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let spec = serde_json::from_str(
        r#"{"options":[{"label":"l","effect":"deploy","undo":null}],"recommended":0}"#,
    )
    .unwrap();
    let (ask, _) = verbs::ask(&w.l(), &Caller::Session(kid), &spec, None, None).unwrap();
    crate::ledger::deliver::deliver(&w.l()).unwrap();
    let p = w.payload("yes");
    // DOOR-5 (D4): a one-way ask takes no answer from a session.
    let refused = verbs::answer(&w.l(), &Caller::Session(pm.clone()), ask.id, &p, None);
    assert!(refused.unwrap_err().msg.starts_with("DOOR-5"));
    // A row with no door (an ask of an earlier store) still takes one.
    w.conn
        .execute("UPDATE messages SET door = NULL WHERE id = ?1", [ask.id])
        .unwrap();
    let a = verbs::answer(&w.l(), &Caller::Session(pm.clone()), ask.id, &p, None).unwrap();
    assert_eq!(a.to_role.as_deref(), Some("worker+a"));
    assert_eq!(
        verbs::get(&w.l(), ask.id).unwrap().unwrap().status,
        "closed"
    );
    // Only the addressee may answer.
    assert_eq!(
        verbs::answer(&w.l(), &Caller::Session(pm), 999, &p, None)
            .unwrap_err()
            .code,
        2
    );
}

#[test]
fn escalate_goes_to_the_parent_of_reply_to_role() {
    let w = World::new();
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let m = verbs::escalate(&w.l(), &Caller::Session(kid), &p, None).unwrap();
    assert_eq!(m.to_role.as_deref(), Some("am+x"));
}

#[test]
fn delegate_carries_the_parent_origin() {
    let w = World::new();
    let (_, pm) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let a = verbs::report(&w.l(), &Caller::Session(kid), "DONE", Some(&p), None).unwrap();
    w.conn
        .execute(
            "UPDATE messages SET origin = '{\"who\":\"o\"}', status = 'delivered' WHERE id = ?1",
            [a.id],
        )
        .unwrap();
    let d = verbs::delegate(&w.l(), &Caller::Session(pm), "worker+b", &p, None).unwrap();
    assert_eq!(d.origin.as_deref(), Some("{\"who\":\"o\"}"));
    assert_eq!(d.parent_id, Some(a.id));
}

#[test]
fn pending_lists_rows_not_acked() {
    let w = World::new();
    let (_, pm) = w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let p = w.payload("x");
    let r1 = verbs::report(
        &w.l(),
        &Caller::Session(kid.clone()),
        "DONE",
        Some(&p),
        None,
    )
    .unwrap();
    verbs::report(&w.l(), &Caller::Session(kid), "PARTIAL", Some(&p), None).unwrap();
    crate::ledger::deliver::deliver(&w.l()).unwrap();
    verbs::ack(&w.l(), &Caller::Session(pm.clone()), r1.id).unwrap();
    assert_eq!(
        verbs::pending(&w.l(), &Caller::Session(pm)).unwrap().len(),
        1
    );
}

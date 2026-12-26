#[test]
fn lost_reply_drill_passes_and_ignores_hostile_text() {
    let lines = crate::ledger::drill::lost_reply().unwrap();
    assert_eq!(lines.last().map(String::as_str), Some("lost-reply: ok"));
    assert_eq!(lines.len(), 10);
}

#[test]
fn deliver_is_idempotent_across_restarts() {
    // MSG-2 / VRB-5 at the unit level; the drill covers the same at step 8.
    let w = super::World::new();
    w.bind("pm+x", None, None, super::SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), super::SCOPE);
    let who = crate::ledger::caller::Caller::Session(kid);
    let a = crate::ledger::verbs::report(&w.l(), &who, "DONE", None, Some("k")).unwrap();
    let b = crate::ledger::verbs::report(&w.l(), &who, "DONE", None, Some("k")).unwrap();
    assert_eq!(a.id, b.id);
    for _ in 0..3 {
        crate::ledger::deliver::deliver(&w.l()).unwrap();
    }
    assert_eq!(
        w.n("SELECT COUNT(*) FROM message_records WHERE record = 'delivery'"),
        1
    );
}

#[test]
fn deadlock_parent_child_drill_passes() {
    let lines = crate::ledger::drill::deadlock_parent_child().unwrap();
    assert_eq!(
        lines.last().map(String::as_str),
        Some("deadlock-parent-child: ok")
    );
}

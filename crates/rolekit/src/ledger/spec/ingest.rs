//! The rolekit side of the ingest bridge (R1 step 5): one inbox message (kind, task, result) is one
//! ledger row.
use super::*;
use crate::ledger::ingest::{Ingest, ingest};
use crate::ledger::verbs;

fn msg<'a>(kind: &'a str) -> Ingest<'a> {
    Ingest {
        from_role: "worker+a",
        to_role: None,
        kind,
        task: Some("task-7"),
        result: None,
        payload: None,
        key: None,
        generation: None,
    }
}

#[test]
fn a_report_becomes_a_row_to_the_owner_with_task_and_verdict() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let m = ingest(
        &w.l(),
        Ingest {
            result: Some("DONE"),
            ..msg("report")
        },
    )
    .unwrap();
    assert_eq!(
        (m.kind.as_str(), m.to_role.as_deref(), m.status.as_str()),
        ("report", Some("pm+x"), "queued")
    );
    assert_eq!(m.task.as_deref(), Some("task-7"));
    assert_eq!(m.verdict.as_deref(), Some("DONE"));
    assert_eq!(m.report_state.as_deref(), Some("DONE"));
    assert_eq!(
        (m.from_role.as_str(), m.scope.as_str()),
        ("worker+a", SCOPE)
    );
    assert_eq!(m.generation, 1);
}

#[test]
fn every_new_kind_is_accepted_and_a_result_that_is_no_state_stays_a_verdict() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    for k in ["blocked", "decision", "error", "urgent", "notification"] {
        let m = ingest(
            &w.l(),
            Ingest {
                result: Some("APPROVE"),
                ..msg(k)
            },
        )
        .unwrap();
        assert_eq!(m.kind, k);
        assert_eq!(m.verdict.as_deref(), Some("APPROVE"));
        assert_eq!(m.report_state, None);
    }
}

#[test]
fn a_repeat_with_one_key_is_one_row() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let a = ingest(
        &w.l(),
        Ingest {
            key: Some("m-1"),
            ..msg("notification")
        },
    )
    .unwrap();
    let b = ingest(
        &w.l(),
        Ingest {
            key: Some("m-1"),
            ..msg("notification")
        },
    )
    .unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 1);
}

#[test]
fn an_explicit_target_wins_over_the_owner() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let m = ingest(
        &w.l(),
        Ingest {
            to_role: Some("am+x"),
            ..msg("notification")
        },
    )
    .unwrap();
    assert_eq!(m.to_role.as_deref(), Some("am+x"));
}

#[test]
fn bad_input_is_a_refusal_and_writes_nothing() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    assert_eq!(ingest(&w.l(), msg("nonsense")).unwrap_err().code, 2);
    let ghost = Ingest {
        from_role: "worker+zzz",
        ..msg("notification")
    };
    assert_eq!(ingest(&w.l(), ghost).unwrap_err().code, 2);
    w.bind("cos", None, None, SCOPE);
    let top = Ingest {
        from_role: "cos",
        ..msg("notification")
    };
    assert_eq!(
        ingest(&w.l(), top).unwrap_err().code,
        2,
        "no owner, no target"
    );
    let file = Ingest {
        payload: Some("/no/such/file"),
        ..msg("notification")
    };
    assert!(ingest(&w.l(), file).is_err());
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
    assert!(verbs::get(&w.l(), 1).unwrap().is_none());
}

#[test]
fn a_message_of_a_session_that_ended_is_still_stored() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    crate::leases::vacate(&w.conn, "worker+a", "2026-01-31T12:00:00Z").unwrap();
    let m = ingest(
        &w.l(),
        Ingest {
            result: Some("DONE"),
            ..msg("report")
        },
    )
    .unwrap();
    assert_eq!(
        (m.to_role.as_deref(), m.scope.as_str(), m.generation),
        (Some("pm+x"), SCOPE, 1)
    );
}

#[test]
fn a_retry_after_the_lease_ended_returns_the_first_row() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let keyed = || Ingest {
        key: Some("m-1"),
        ..msg("notification")
    };
    let a = ingest(&w.l(), keyed()).unwrap();
    crate::leases::retire(&w.conn, "worker+a", "2026-01-31T12:00:00Z").unwrap();
    assert_eq!(ingest(&w.l(), keyed()).unwrap().id, a.id);
}

#[test]
fn a_message_keeps_the_generation_of_its_sender() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    crate::leases::vacate(&w.conn, "worker+a", "2026-01-31T12:00:00Z").unwrap();
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let of = |g| Ingest {
        generation: Some(g),
        result: Some("DONE"),
        ..msg("report")
    };
    assert_eq!(ingest(&w.l(), of(1)).unwrap().generation, 1);
    assert_eq!(ingest(&w.l(), of(9)).unwrap_err().code, 2, "never bound");
}

fn refused(w: &World, m: Ingest) -> String {
    let e = ingest(&w.l(), m).unwrap_err();
    assert_eq!(e.code, 2, "{}", e.msg);
    e.msg
}

fn pm_and_worker() -> World {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    w
}

#[test]
fn a_kind_that_needs_a_link_has_no_way_in() {
    let w = pm_and_worker();
    for k in ["ask", "answer", "delegate", "stopped-no-report"] {
        assert!(refused(&w, msg(k)).contains("VRB-1"), "{k}");
    }
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
}

#[test]
fn a_target_outside_the_roster_is_refused() {
    let w = pm_and_worker();
    for t in ["nobdy+x", "Not A Key"] {
        let m = Ingest {
            to_role: Some(t),
            ..msg("notification")
        };
        assert!(ingest(&w.l(), m).is_err(), "{t}");
    }
    let m = Ingest {
        to_role: Some("nobdy+x"),
        ..msg("notification")
    };
    assert!(refused(&w, m).contains("KEY-4"));
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
}

#[test]
fn a_report_needs_a_report_state() {
    let w = pm_and_worker();
    for result in [None, Some("done"), Some("APPROVE")] {
        let m = Ingest {
            result,
            ..msg("report")
        };
        assert!(refused(&w, m).contains("DONE"), "{result:?}");
    }
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
}

#[test]
fn an_empty_key_is_refused() {
    let w = pm_and_worker();
    let m = Ingest {
        key: Some(""),
        ..msg("notification")
    };
    assert!(refused(&w, m).contains("key"));
}

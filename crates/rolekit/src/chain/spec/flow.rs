//! The final reviewer, the shared cap, refusals, errors and the end-to-end path.
use super::*;
use crate::leases;

/// Both reviewers configured, the worker done, the reviewer step open.
fn final_chain() -> (World, Spec) {
    let w = World::new();
    let mut s = spec();
    s.final_reviewer = Some(model("model-f"));
    start(&w.at(T0), &s).unwrap();
    done(&w, 1, "h1");
    (w, s)
}
fn done(w: &World, t: i64, head: &str) {
    tick(
        &w.at(T0 + t),
        &Script::of(vec![good("DONE")]),
        &Head::at(head),
    )
    .unwrap();
}
fn order(w: &World) -> String {
    let mut st = w
        .conn
        .prepare("SELECT kind FROM chain_steps ORDER BY seq")
        .unwrap();
    let v: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    v.join(" ")
}
fn reason(w: &World) -> String {
    let p: String = w
        .conn
        .query_row(
            "SELECT payload_path FROM messages WHERE to_role = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn both_approve_gives_one_wake() {
    let (w, s) = final_chain();
    say(&s.verdict_path, "APPROVE", "h1");
    done(&w, 2, "h1");
    assert_eq!(
        (w.wakes(), order(&w).as_str()),
        (0, "worker reviewer final")
    );
    say(&final_verdict_path(&s), "APPROVE", "h1");
    done(&w, 3, "h1");
    done(&w, 4, "h1");
    assert_eq!(w.wakes(), 1);
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND verdict = 'APPROVE'"),
        1
    );
}

#[test]
fn one_final_changes_goes_round_once_and_wakes_once() {
    let (w, s) = final_chain();
    assert_ne!(final_verdict_path(&s), s.verdict_path);
    say(&s.verdict_path, "APPROVE", "h1");
    done(&w, 2, "h1");
    say(&final_verdict_path(&s), "CHANGES", "h1");
    done(&w, 3, "h1");
    done(&w, 4, "h2");
    say(&s.verdict_path, "APPROVE", "h2");
    done(&w, 5, "h2");
    say(&final_verdict_path(&s), "APPROVE", "h2");
    done(&w, 6, "h2");
    assert_eq!(order(&w), "worker reviewer final fix reviewer final");
    assert_eq!(w.wakes(), 1);
}

#[test]
fn the_final_reviewer_never_opens_without_an_approval_on_that_head() {
    let (w, s) = final_chain();
    say(&s.verdict_path, "APPROVE", "h0");
    done(&w, 2, "h1");
    assert_eq!((order(&w).as_str(), w.wakes()), ("worker reviewer", 1));
    // the reviewer file never stands for the final one, and a moved head stops the chain
    let (w, s) = final_chain();
    say(&s.verdict_path, "APPROVE", "h1");
    done(&w, 2, "h1");
    say(&final_verdict_path(&s), "APPROVE", "h2");
    done(&w, 3, "h2");
    assert_eq!(w.wakes(), 1);
    assert!(reason(&w).contains("stale-head"), "{}", reason(&w));
}

#[test]
fn one_cap_of_three_rounds_covers_both_reviewers() {
    let (w, s) = final_chain();
    let mut t = 2;
    for round in 1..=4 {
        if round % 2 == 0 {
            say(&s.verdict_path, "APPROVE", "h1");
            done(&w, t, "h1");
            say(&final_verdict_path(&s), "CHANGES", "h1");
        } else {
            say(&s.verdict_path, "CHANGES", "h1");
        }
        done(&w, t + 1, "h1");
        done(&w, t + 2, "h1");
        t += 3;
    }
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'fix'"),
        3
    );
    assert_eq!(w.wakes(), 1);
    assert!(reason(&w).contains("cap-reached"), "{}", reason(&w));
}

#[test]
fn a_step_without_a_model_is_refused_before_anything_opens() {
    for which in 0..4 {
        let w = World::new();
        let mut s = spec();
        let bad = StepCfg {
            provider: "provider-a".into(),
            ..StepCfg::default()
        };
        match which {
            0 => s.worker = bad,
            1 => s.reviewer = bad,
            2 => s.fix = bad,
            _ => s.final_reviewer = Some(bad),
        }
        let e = start(&w.at(T0), &s).unwrap_err();
        assert!(e.msg.contains("model"), "{}", e.msg);
        assert_eq!(w.n("SELECT COUNT(*) FROM chains"), 0);
        assert_eq!(w.n("SELECT COUNT(*) FROM leases"), 0);
    }
}

struct NoHead;
impl Heads for NoHead {
    fn head(&self, _: &str, _: &str) -> Res<String> {
        Err(crate::error::Fail {
            code: 1,
            msg: "no head".into(),
        })
    }
}

/// An error never strands a chain: the owner wakes once, the tick goes on and returns Ok.
#[test]
fn an_error_wakes_the_owner_and_does_not_stop_other_chains() {
    let w = World::new();
    let first = spec();
    let mut second = spec();
    second.id = "c2".into();
    start(&w.at(T0), &first).unwrap();
    done(&w, 1, "h1");
    start(&w.at(T0 + 1), &second).unwrap();
    say(&first.verdict_path, "APPROVE", "h1");
    let out = tick(
        &w.at(T0 + 2),
        &Script::of(vec![good("DONE"), good("DONE")]),
        &NoHead,
    );
    assert!(out.is_ok());
    assert_eq!(w.wakes(), 1);
    let text = reason(&w);
    assert!(
        text.contains("step: reviewer") && text.contains("child: reviewer+c1-r0"),
        "{text}"
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE chain = 'c2' AND kind = 'reviewer'"),
        1
    );
}

#[test]
fn a_failed_first_spawn_leaves_no_chain_behind() {
    let w = World::new();
    let s = spec();
    w.conn
        .execute_batch("INSERT INTO leases (role_key, generation, state, holder_session_id, scope, updated_at) VALUES ('worker+c1', 1, 'active', 'x', 's', '2026-01-01T00:00:00Z')")
        .unwrap();
    assert!(start(&w.at(T0), &s).is_err());
    assert_eq!(w.n("SELECT COUNT(*) FROM chains"), 0);
}

/// No scripted probe: real `report` calls of the child sessions, real delivery, real ledger tick.
/// Only the head is fixed. The owner gets one send.
#[test]
fn end_to_end_one_send_reaches_the_owner() {
    use crate::ledger::caller::Caller;
    use crate::ledger::verbs;
    let w = World::new();
    let owner = w.fake.spawn(&[]).unwrap();
    leases::bind(
        &w.conn,
        &leases::Bind {
            role_key: "pm+x",
            session_id: &owner,
            spawned_by_role: None,
            reply_to_role: None,
            scope: "s",
        },
        "2026-01-31T12:00:00Z",
    )
    .unwrap();
    let s = spec();
    start(&w.at(T0), &s).unwrap();
    let report = |key: &str, t: i64| {
        let lease = leases::active(&w.conn, key).unwrap().unwrap();
        verbs::report_with(
            &w.at(T0 + t),
            &Caller::Session(lease),
            "DONE",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    };
    let turn = |t: i64| {
        let l = w.at(T0 + t);
        crate::ledger::deliver::deliver(&l).unwrap();
        crate::ledger::tick::tick(&l).unwrap();
        tick(&l, &LedgerProbe, &Head::at("h1")).unwrap();
        crate::ledger::deliver::deliver(&l).unwrap();
    };
    report("worker+c1", 1);
    turn(2);
    say(&s.verdict_path, "APPROVE", "h1");
    report("reviewer+c1-r0", 3);
    turn(4);
    turn(5);
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND status = 'delivered'"),
        1
    );
    assert_eq!(w.wakes(), 1);
}

/// A child that asks instead of reporting wakes the owner; the row is not swallowed.
#[test]
fn a_question_of_a_child_wakes_the_owner() {
    use crate::ledger::verbs::{NewMsg, enqueue};
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    enqueue(
        &w.at(T0 + 1),
        NewMsg {
            kind: "ask",
            from_role: "worker+c1",
            to_role: Some("chain+c1"),
            scope: "s",
            generation: 1,
            status: "queued",
            ..NewMsg::default()
        },
    )
    .unwrap();
    tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!(
        (
            w.wakes(),
            w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND kind = 'blocked'")
        ),
        (1, 1)
    );
}

#[test]
fn each_step_gets_its_own_brief() {
    let (w, s) = final_chain();
    let dir = std::path::Path::new(&s.verdict_path).parent().unwrap();
    let rev = std::fs::read_to_string(dir.join("c1.reviewer+c1-r0.md")).unwrap();
    assert!(
        rev.contains(&s.verdict_path) && rev.contains("VERDICT:") && rev.contains("HEAD:"),
        "{rev}"
    );
    say(&s.verdict_path, "CHANGES", "h1");
    done(&w, 2, "h1");
    let fix = std::fs::read_to_string(dir.join("c1.worker+c1-fix1.md")).unwrap();
    assert!(fix.contains(&s.verdict_path), "{fix}");
}

/// A spawn takes time: a chain with no open step yet is not a dead chain. It wakes the owner only
/// when its latest deadline has passed (a crash between the two writes).
#[test]
fn a_chain_between_two_steps_is_left_alone_until_its_deadline() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    w.conn.execute("DELETE FROM chain_steps", []).unwrap();
    tick(&w.at(T0 + 3), &Script::none(), &Head::at("h")).unwrap();
    assert_eq!(w.wakes(), 0);
    tick(&w.at(T0 + 61), &Script::none(), &Head::at("h")).unwrap();
    assert_eq!(w.wakes(), 1);
}

#[test]
fn a_role_type_outside_the_roster_is_refused_before_anything_opens() {
    let w = World::new();
    let mut s = spec();
    s.reviewer_role = "nobody".into();
    assert!(start(&w.at(T0), &s).is_err());
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chains") + w.n("SELECT COUNT(*) FROM leases"),
        0
    );
}

/// W5 permission, through the real producer: an open prompt on a child wakes the owner.
#[test]
fn an_open_permission_prompt_of_a_child_wakes_the_owner() {
    let w = World::new();
    let dir = tempfile::tempdir().unwrap();
    start(&w.at(T0), &spec()).unwrap();
    let child = leases::active(&w.conn, "worker+c1").unwrap().unwrap();
    w.fake
        .push_obs(crate::adapters::Obs::PermissionPrompt {
            session: child.holder_session_id.unwrap(),
            age_secs: 900,
            call: "rm x".into(),
        })
        .unwrap();
    crate::presets::check_runner_prompts(&w.conn, &w.fake, dir.path(), T0 + 5, 10, dir.path())
        .unwrap();
    tick(&w.at(T0 + 6), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND kind = 'blocked'"),
        1
    );
}

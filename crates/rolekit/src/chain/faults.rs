//! Failures in the middle of a move: a crash, a busy store, two ticks on one step.
use super::spec::*;
use super::*;
use crate::ledger::verbs::{NewMsg, enqueue};
use crate::runner::Runner;
use std::time::Duration;

/// The child of the open step sends its `report` row to the chain.
pub fn report(l: &Ledger, from: &str, state: &str) {
    enqueue(
        l,
        NewMsg {
            kind: "report",
            from_role: from,
            to_role: Some("chain+c1"),
            scope: "s",
            generation: 1,
            status: "queued",
            report_state: Some(state),
            ..NewMsg::default()
        },
    )
    .unwrap();
}

pub const QUEUED: &str =
    "SELECT COUNT(*) FROM messages WHERE to_role = 'chain+c1' AND status = 'queued'";
const REVIEWERS: &str = "SELECT COUNT(*) FROM chain_steps WHERE kind = 'reviewer'";

#[test]
fn a_failure_between_the_claim_and_the_close_loses_no_result() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    report(&w.at(T0 + 1), "worker+c1", "DONE");
    w.conn
        .execute_batch("CREATE TRIGGER boom BEFORE UPDATE ON chain_steps BEGIN SELECT RAISE(ABORT, 'boom'); END;")
        .unwrap();
    let _ = tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h"));
    assert_eq!(w.n(QUEUED), 1, "the result is still there to read");
}

#[test]
fn a_busy_store_is_retried_on_the_next_tick_and_is_no_chain_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = World::new();
    w.conn = crate::ledger::open(dir.path()).unwrap();
    start(&w.at(T0), &spec()).unwrap();
    report(&w.at(T0 + 1), "worker+c1", "DONE");
    w.conn.busy_timeout(Duration::from_millis(200)).unwrap();
    let other = crate::ledger::open(dir.path()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    // The lock is held for the whole tick: no timing decides the result.
    tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h")).unwrap();
    other.execute_batch("COMMIT").unwrap();
    assert_eq!(
        (w.wakes(), w.n(QUEUED)),
        (0, 1),
        "nothing moved, nobody woke"
    );
    tick(&w.at(T0 + 3), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!((w.wakes(), w.n(REVIEWERS)), (0, 1));
}

/// A probe whose answer is stale: another tick moves the chain while this one holds the old step.
struct Overtaken {
    stale: Option<Raw>,
}
impl Probe for Overtaken {
    fn observe(&self, l: &Ledger, _step: &Step) -> Res<Option<Raw>> {
        tick(&l_at(l, l.now), &LedgerProbe, &Head::at("h"))?;
        Ok(self.stale.clone())
    }
}
fn l_at<'a>(l: &Ledger<'a>, now: i64) -> Ledger<'a> {
    Ledger {
        conn: l.conn,
        now,
        roster: l.roster,
        door: l.door,
        admission: l.admission,
        events: l.events,
        runner: l.runner,
    }
}

#[test]
fn a_tick_that_another_tick_overtook_does_nothing() {
    // past the deadline with no result, and with a row that the other tick already claimed
    for stale in [
        None,
        Some(Raw {
            row: Some(1),
            ..good("DONE")
        }),
    ] {
        let w = World::new();
        start(&w.at(T0), &spec()).unwrap();
        report(&w.at(T0 + 1), "worker+c1", "DONE");
        tick(&w.at(T0 + 61), &Overtaken { stale }, &Head::at("h")).unwrap();
        assert_eq!((w.wakes(), w.n(REVIEWERS)), (0, 1));
    }
}

#[test]
fn a_stored_spec_that_does_not_parse_wakes_the_owner_once() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    w.conn
        .execute("UPDATE chains SET spec_json = '{}'", [])
        .unwrap();
    tick(&w.at(T0 + 1), &LedgerProbe, &Head::at("h")).unwrap();
    tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!(w.wakes(), 1);
    assert_eq!(w.n("SELECT COUNT(*) FROM chains WHERE state = 'woken'"), 1);
}

fn holder(w: &World, key: &str) -> Option<String> {
    crate::leases::active(&w.conn, key)
        .unwrap()
        .and_then(|l| l.holder_session_id)
}

#[test]
fn a_child_whose_turn_failed_wakes_the_owner_and_is_stopped() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    w.fake.set_turn_healthy(&child, false).unwrap();
    tick(&w.at(T0 + 1), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!(w.wakes(), 1);
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND kind = 'error'"),
        1
    );
    assert_eq!(holder(&w, "worker+c1"), None, "the lease is retired");
    assert_eq!(
        w.fake.inspect(&child).unwrap(),
        crate::runner::Agent::Archived
    );
}

#[test]
fn a_queued_report_wins_over_a_failed_turn() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    w.fake.set_turn_healthy(&child, false).unwrap();
    report(&w.at(T0 + 1), "worker+c1", "DONE");
    tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!((w.wakes(), w.n(REVIEWERS)), (0, 1));
}

/// The lifecycle would open a new session with no brief and the roster model.
#[test]
fn the_lifecycle_never_rotates_a_child_of_a_chain() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = World::new();
    w.conn = crate::ledger::open(dir.path()).unwrap();
    start(&w.at(T0), &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    w.fake.set_turn_healthy(&child, false).unwrap();
    let lines = crate::wiring_lifecycle::tick(dir.path(), &w.fake, "2026-01-31T12:00:00Z").unwrap();
    assert!(!lines.iter().any(|l| l.contains("ROTATED")), "{lines:?}");
    assert_eq!(holder(&w, "worker+c1"), Some(child));
}

/// Round 2 ends with no new file: the file of round 1 must not stand for it.
#[test]
fn a_verdict_file_of_an_earlier_round_is_never_read_again() {
    let w = World::new();
    let s = spec();
    start(&w.at(T0), &s).unwrap();
    let done = |t| {
        tick(
            &w.at(T0 + t),
            &Script::of(vec![good("DONE")]),
            &Head::at("h1"),
        )
        .unwrap();
    };
    done(1);
    std::fs::write(&s.verdict_path, "VERDICT: CHANGES\nHEAD: h1\n").unwrap();
    done(2);
    done(3);
    done(4);
    let why: String = w
        .conn
        .query_row(
            "SELECT result FROM chain_steps ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(w.wakes(), 1);
    let file: String = w
        .conn
        .query_row(
            "SELECT payload_path FROM messages WHERE to_role = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("verdict-missing"), "{why} {text}");
}

/// A directory at the verdict path: the delete fails with another error than "not found".
#[test]
fn a_stale_verdict_file_that_cannot_be_deleted_refuses_the_review_step() {
    let w = World::new();
    let s = spec();
    start(&w.at(T0), &s).unwrap();
    std::fs::create_dir(&s.verdict_path).unwrap();
    tick(
        &w.at(T0 + 1),
        &Script::of(vec![good("DONE")]),
        &Head::at("h"),
    )
    .unwrap();
    assert_eq!(w.wakes(), 1);
    assert_eq!(holder(&w, "reviewer+c1-r0"), None, "no reviewer started");
}

#[test]
fn git_heads_reads_the_branch_head() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().to_str().unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git")
            .args(["-C", p])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&["init", "-q", "-b", "feat"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "x",
    ]);
    let want = git(&["rev-parse", "feat"]);
    assert_eq!(GitHeads.head(p, "feat").unwrap(), want);
    assert!(GitHeads.head(p, "nope").is_err());
}

/// A row "stopped with no report" for a child that the chain reads.
fn stalled(l: &Ledger) {
    enqueue(
        l,
        NewMsg {
            kind: "stopped-no-report",
            from_role: "worker+c1",
            to_role: Some("chain+c1"),
            scope: "s",
            generation: 1,
            status: "queued",
            ..NewMsg::default()
        },
    )
    .unwrap();
}

/// Idle is not broken: the owner wakes and decides; the child stays for `chain cancel`.
#[test]
fn an_idle_child_with_no_report_wakes_the_owner_and_is_not_stopped() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    stalled(&w.at(T0 + 1));
    tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!(w.wakes(), 1);
    assert_eq!(holder(&w, "worker+c1"), Some(child.clone()));
    assert_eq!(w.fake.inspect(&child).unwrap(), crate::runner::Agent::Live);
}

/// The ledger tick runs first and writes the row: the failed turn must still stop the child.
#[test]
fn a_failed_turn_that_arrives_as_a_stall_row_still_stops_the_child() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    w.fake.set_turn_healthy(&child, false).unwrap();
    stalled(&w.at(T0 + 1));
    tick(&w.at(T0 + 2), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!(w.wakes(), 1);
    assert_eq!(holder(&w, "worker+c1"), None);
    assert_eq!(
        w.fake.inspect(&child).unwrap(),
        crate::runner::Agent::Archived
    );
}

#[test]
fn chain_cancel_stops_a_child_that_is_at_work() {
    let w = World::new();
    let who = owner(&w);
    let busy = Busy {
        fake: &w.fake,
        spawned: &|_| {},
        stuck: false,
    };
    let l = Ledger {
        runner: &busy,
        ..w.at(T0)
    };
    start(&l, &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    super::cancel::cancel(&l, "c1", &who).unwrap();
    assert_eq!(
        w.fake.inspect(&child).unwrap(),
        crate::runner::Agent::Archived
    );
}

#[test]
fn chain_cancel_names_a_child_that_it_could_not_stop() {
    let w = World::new();
    let who = owner(&w);
    let busy = Busy {
        fake: &w.fake,
        spawned: &|_| {},
        stuck: true,
    };
    let l = Ledger {
        runner: &busy,
        ..w.at(T0)
    };
    start(&l, &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    let e = super::cancel::cancel(&l, "c1", &who).unwrap_err();
    assert_ne!(e.code, 0);
    assert!(
        e.msg
            .contains(&format!("the session {child} is still live")),
        "{}",
        e.msg
    );
}

#[test]
fn a_report_wins_over_an_older_stall_row_and_closes_it() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    stalled(&w.at(T0 + 1));
    report(&w.at(T0 + 2), "worker+c1", "DONE");
    tick(&w.at(T0 + 3), &LedgerProbe, &Head::at("h")).unwrap();
    assert_eq!((w.wakes(), w.n(REVIEWERS), w.n(QUEUED)), (0, 1, 0));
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

#[test]
fn an_error_that_meets_a_busy_store_is_still_printed() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = World::new();
    w.conn = crate::ledger::open(dir.path()).unwrap();
    let s = spec();
    start(&w.at(T0), &s).unwrap();
    let done = || Script::of(vec![good("DONE")]);
    tick(&w.at(T0 + 1), &done(), &Head::at("h")).unwrap();
    std::fs::write(&s.verdict_path, "VERDICT: APPROVE\nHEAD: h\n").unwrap();
    w.conn.busy_timeout(Duration::from_millis(1)).unwrap();
    let other = crate::ledger::open(dir.path()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let lines = tick(&w.at(T0 + 2), &done(), &NoHead).unwrap();
    other.execute_batch("COMMIT").unwrap();
    assert_eq!(lines, ["ALARM chain c1: no head"]);
}

#[test]
fn chain_cancel_does_not_call_a_session_live_that_is_gone() {
    let w = World::new();
    let who = owner(&w);
    let busy = Busy {
        fake: &w.fake,
        spawned: &|_| {},
        stuck: true,
    };
    let l = Ledger {
        runner: &busy,
        ..w.at(T0)
    };
    start(&l, &spec()).unwrap();
    let child = holder(&w, "worker+c1").unwrap();
    // the owner stopped it by hand, and the runner refuses to stop it twice
    w.fake.discard(&child).unwrap();
    super::cancel::cancel(&l, "c1", &who).unwrap();
}

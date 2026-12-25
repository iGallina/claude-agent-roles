//! Requirement tests of the chain (R2): W1 deadlines, W2 the status table, the verdict file, W5, W7.
use super::*;
use crate::ledger::traits::{AllowAll, MemEvents, TestDoor, TestRoster};
use crate::ledger::{Ledger, open_test_db};
use crate::runner::Fake;
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::VecDeque;

pub const T0: i64 = 1_769_860_800;

pub struct World {
    pub conn: Connection,
    pub fake: Fake,
    pub roster: TestRoster,
    pub events: MemEvents,
}

impl World {
    pub fn new() -> World {
        World {
            conn: open_test_db(),
            fake: Fake::in_memory(),
            roster: TestRoster::standard(),
            events: MemEvents::default(),
        }
    }
    pub fn at(&self, t: i64) -> Ledger<'_> {
        Ledger {
            conn: &self.conn,
            now: t,
            roster: &self.roster,
            door: &TestDoor,
            admission: &AllowAll,
            events: &self.events,
            runner: &self.fake,
        }
    }
    pub fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
    /// Rows that wake the owner.
    pub fn wakes(&self) -> i64 {
        self.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x'")
    }
}

/// A probe that hands out scripted results, one for each ask about an open step.
pub struct Script(RefCell<VecDeque<Raw>>);
impl Script {
    pub fn none() -> Script {
        Script(RefCell::new(VecDeque::new()))
    }
    pub fn of(items: Vec<Raw>) -> Script {
        Script(RefCell::new(items.into()))
    }
}
impl Probe for Script {
    fn observe(&self, _l: &Ledger, _step: &Step) -> Res<Option<Raw>> {
        Ok(self.0.borrow_mut().pop_front())
    }
}
pub struct Head(String);
impl Head {
    pub fn at(h: &str) -> Head {
        Head(h.into())
    }
}
impl Heads for Head {
    fn head(&self, _repo: &str, _branch: &str) -> Res<String> {
        Ok(self.0.clone())
    }
}
pub fn good(status: &str) -> Raw {
    Raw {
        exit: Some(0),
        stdout: format!("{{\"status\":\"{status}\"}}"),
        ..Raw::default()
    }
}

pub fn spec() -> Spec {
    Spec {
        id: "c1".into(),
        owner: "pm+x".into(),
        scope: "s".into(),
        repo: "/repo".into(),
        branch: "feat".into(),
        verdict_path: "/tmp/verdict".into(),
        brief_path: "/tmp/brief.md".into(),
        step_secs: 60,
    }
}

/// W1: a step is a row with a deadline; the tick wakes the owner at expiry and not before.
#[test]
fn w1_deadline_wakes_the_owner_at_expiry_only() {
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE chain = 'c1'"),
        1
    );
    assert_eq!(
        w.n("SELECT deadline_at FROM chain_steps WHERE chain = 'c1'"),
        T0 + 60
    );
    tick(&w.at(T0 + 30), &Script::none(), &Head::at("h1")).unwrap();
    assert_eq!(w.wakes(), 0, "T+30 s: no wake");
    tick(&w.at(T0 + 61), &Script::none(), &Head::at("h1")).unwrap();
    assert_eq!(w.wakes(), 1, "T+61 s: one wake");
    tick(&w.at(T0 + 120), &Script::none(), &Head::at("h1")).unwrap();
    assert_eq!(w.wakes(), 1, "no silent retry and no second wake");
}

const STATUSES: [(&str, Status); 5] = [
    ("DONE", Status::Done),
    ("PARTIAL", Status::Partial),
    ("BLOCKED", Status::Blocked),
    ("ERROR", Status::Error),
    ("whatever", Status::Unknown),
];

/// W2: code picks the next step from the structured status. The owner is entered on blocked,
/// partial, error and unknown.
#[test]
fn w2_five_status_table_gives_the_next_step() {
    let want = [
        Next::Open(Kind::Reviewer),
        Next::Wake("report", "partial"),
        Next::Wake("blocked", "blocked"),
        Next::Wake("error", "error"),
        Next::Wake("error", "unknown"),
    ];
    for ((text, status), next_step) in STATUSES.iter().zip(want) {
        assert_eq!(Status::parse(text), *status, "{text}");
        assert_eq!(next(Kind::Worker, *status), next_step, "worker {text}");
    }
    // a fix step goes back to the reviewer on DONE, the same as a worker
    assert_eq!(next(Kind::Fix, Status::Done), Next::Open(Kind::Reviewer));
    // a reviewer on DONE hands over to the verdict file
    assert_eq!(next(Kind::Reviewer, Status::Done), Next::Verdict);
}

#[test]
fn w2_the_tick_acts_on_each_status() {
    for (text, status) in STATUSES {
        let w = World::new();
        start(&w.at(T0), &spec()).unwrap();
        tick(&w.at(T0 + 5), &Script::of(vec![good(text)]), &Head::at("h")).unwrap();
        let opened = w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'reviewer'");
        if status == Status::Done {
            assert_eq!((opened, w.wakes()), (1, 0), "DONE opens the reviewer");
        } else {
            assert_eq!((opened, w.wakes()), (0, 1), "{text} enters the owner");
        }
    }
}

/// A chain whose worker is done and whose reviewer step is open. Returns the world, the verdict
/// file path and the time.
fn at_review(dir: &tempfile::TempDir) -> (World, Spec) {
    let w = World::new();
    let mut s = spec();
    s.verdict_path = dir.path().join("verdict").to_string_lossy().into();
    start(&w.at(T0), &s).unwrap();
    tick(
        &w.at(T0 + 5),
        &Script::of(vec![good("DONE")]),
        &Head::at("h1"),
    )
    .unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'reviewer'"),
        1
    );
    (w, s)
}

fn review(w: &World, head: &str) {
    tick(
        &w.at(T0 + 10),
        &Script::of(vec![good("DONE")]),
        &Head::at(head),
    )
    .unwrap();
}

/// A verdict file: missing, two verdicts or another head wakes the owner; a correct one advances.
#[test]
fn verdict_file_missing_two_verdicts_or_another_head_wake_the_owner() {
    let cases: [(&str, Option<&str>); 3] = [
        ("missing", None),
        (
            "two verdicts",
            Some("VERDICT: APPROVE\nHEAD: h1\nVERDICT: CHANGES\n"),
        ),
        ("another head", Some("VERDICT: APPROVE\nHEAD: h0\n")),
    ];
    for (name, text) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (w, s) = at_review(&dir);
        if let Some(t) = text {
            std::fs::write(&s.verdict_path, t).unwrap();
        }
        review(&w, "h1");
        assert_eq!(w.wakes(), 1, "{name}: one wake");
        assert_eq!(
            w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND verdict = 'APPROVE'"),
            0,
            "{name}: a stale or doubtful approval never passes"
        );
    }
}

#[test]
fn a_correct_verdict_file_advances() {
    let dir = tempfile::tempdir().unwrap();
    let (w, s) = at_review(&dir);
    std::fs::write(&s.verdict_path, "VERDICT: CHANGES\nHEAD: h1\n").unwrap();
    review(&w, "h1");
    assert_eq!(w.wakes(), 0, "CHANGES opens a fix step, no wake");
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'fix'"),
        1
    );
    let dir = tempfile::tempdir().unwrap();
    let (w, s) = at_review(&dir);
    std::fs::write(&s.verdict_path, "VERDICT: APPROVE\nHEAD: h1\n").unwrap();
    review(&w, "h1");
    assert_eq!(w.wakes(), 1, "APPROVE sends the one report");
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND kind = 'report' AND verdict = 'APPROVE' AND report_state = 'DONE'"),
        1
    );
    assert_eq!(w.n("SELECT COUNT(*) FROM chains WHERE state = 'done'"), 1);
}

/// W5: four bad outputs wake the owner, one good advances.
#[test]
fn w5_four_bad_outputs_wake_one_good_advances() {
    let bad = [
        Raw {
            exit: Some(0),
            stdout: "{not json".into(),
            ..Raw::default()
        },
        Raw {
            exit: Some(2),
            stdout: "{\"status\":\"DONE\"}".into(),
            ..Raw::default()
        },
        Raw {
            exit: None,
            timed_out: true,
            ..Raw::default()
        },
        Raw {
            exit: Some(0),
            permission: true,
            stdout: "{\"status\":\"DONE\"}".into(),
            ..Raw::default()
        },
    ];
    for r in bad {
        let w = World::new();
        start(&w.at(T0), &spec()).unwrap();
        tick(&w.at(T0 + 5), &Script::of(vec![r.clone()]), &Head::at("h")).unwrap();
        assert_eq!(w.wakes(), 1, "{r:?} wakes the owner");
        assert_eq!(
            w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'reviewer'"),
            0
        );
    }
    let w = World::new();
    start(&w.at(T0), &spec()).unwrap();
    tick(
        &w.at(T0 + 5),
        &Script::of(vec![good("DONE")]),
        &Head::at("h"),
    )
    .unwrap();
    assert_eq!(
        (
            w.wakes(),
            w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'reviewer'")
        ),
        (0, 1)
    );
}

fn say(path: &str, verdict: &str, head: &str) {
    std::fs::write(path, format!("VERDICT: {verdict}\nHEAD: {head}\n")).unwrap();
}

/// W7: worker plus reviewer green gives exactly one wake, the report; later ticks add none.
#[test]
fn w7_worker_and_reviewer_green_give_one_wake() {
    let dir = tempfile::tempdir().unwrap();
    let (w, s) = at_review(&dir);
    say(&s.verdict_path, "APPROVE", "h1");
    review(&w, "h1");
    for t in [20, 80, 400] {
        tick(&w.at(T0 + t), &Script::none(), &Head::at("h1")).unwrap();
    }
    assert_eq!(w.wakes(), 1);
}

/// The fix loop runs at most three rounds; the fourth CHANGES wakes the owner with the cap reached.
#[test]
fn the_fix_loop_stops_at_three_rounds_and_wakes_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let (w, s) = at_review(&dir);
    let mut t = T0 + 10;
    for round in 1..=3 {
        say(&s.verdict_path, "CHANGES", &format!("h{round}"));
        tick(
            &w.at(t),
            &Script::of(vec![good("DONE")]),
            &Head::at(&format!("h{round}")),
        )
        .unwrap();
        assert_eq!(w.wakes(), 0, "round {round} is a fix, not a wake");
        assert_eq!(
            w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'fix'"),
            round
        );
        t += 10;
        // the fix is done: back to the reviewer
        tick(
            &w.at(t),
            &Script::of(vec![good("DONE")]),
            &Head::at(&format!("h{round}")),
        )
        .unwrap();
        t += 10;
    }
    say(&s.verdict_path, "CHANGES", "h3");
    tick(&w.at(t), &Script::of(vec![good("DONE")]), &Head::at("h3")).unwrap();
    assert_eq!(w.wakes(), 1);
    assert_eq!(
        w.n("SELECT COUNT(*) FROM chain_steps WHERE kind = 'fix'"),
        3,
        "no fourth fix"
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x' AND task = 'c1:cap-reached' AND verdict = 'CHANGES'"),
        1
    );
}

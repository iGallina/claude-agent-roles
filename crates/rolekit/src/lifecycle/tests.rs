// Included into `lifecycle` so the plan's names (`lifecycle::note_never_delays_rotation`) resolve.
use crate::error::{Fail, Res, fail};
use crate::lifecycle::archive::{archive_role, closer};
use crate::lifecycle::authority::{Caller, archive_cmd, rotate_cmd, valid_role_key};
use crate::lifecycle::mem::{MemLeases, MemMessages};
use crate::lifecycle::observe::{FakeDone, FakeObserver, MemInputs, Policy};
use crate::lifecycle::rotate::{Deps, NOTE_MAX, rotate_cold};
use crate::lifecycle::tick::tick;
use crate::runner::{Agent, Fake, Runner};
use crate::state::Kind;
use std::sync::Mutex;

/// A runner that logs every call as `<call> <session>` and can refuse `spawn`.
struct Spy {
    inner: Fake,
    log: Mutex<Vec<String>>,
    fail_spawn: bool,
    fail_archive: bool,
}

impl Spy {
    fn new() -> Spy {
        Spy {
            inner: Fake::in_memory(),
            log: Mutex::new(vec![]),
            fail_spawn: false,
            fail_archive: false,
        }
    }
    fn calls_to(&self, id: &str) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.ends_with(id))
            .cloned()
            .collect()
    }
    fn note(&self, what: &str, id: &str) {
        self.log.lock().unwrap().push(format!("{what} {id}"));
    }
}

impl Runner for Spy {
    fn spawn(&self, labels: &[String]) -> Res<String> {
        if self.fail_spawn {
            return fail(4, "spawn refused");
        }
        self.inner.spawn(labels)
    }
    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.note("send", id);
        self.inner.send(id, text)
    }
    fn list(&self, labels: &[String]) -> Res<Vec<String>> {
        self.inner.list(labels)
    }
    fn archive(&self, id: &str) -> Res<()> {
        self.note("archive", id);
        if self.fail_archive {
            return fail(1, "daemon gone");
        }
        self.inner.archive(id)
    }
    fn inspect(&self, id: &str) -> Res<Agent> {
        self.inner.inspect(id)
    }
    fn labels(&self, id: &str, l: &[String]) -> Res<()> {
        self.inner.labels(id, l)
    }
}

struct World {
    leases: MemLeases,
    msgs: MemMessages,
    runner: Spy,
    obs: FakeObserver,
    inputs: MemInputs,
    done: FakeDone,
}

impl World {
    fn new() -> World {
        World {
            leases: MemLeases::new(),
            msgs: MemMessages::new(),
            runner: Spy::new(),
            obs: FakeObserver::new(),
            inputs: MemInputs::new(),
            done: FakeDone::default(),
        }
    }
    fn deps(&self) -> Deps<'_> {
        Deps {
            leases: &self.leases,
            msgs: &self.msgs,
            runner: &self.runner,
            obs: &self.obs,
            notes: &self.inputs,
            state: &self.inputs,
            done: &self.done,
        }
    }
    fn bind(&self, key: &str, parent: Option<&str>, kind: Kind, done_when: Option<&str>) -> String {
        let session = self.runner.inner.spawn(&[format!("role={key}")]).unwrap();
        self.leases
            .bind(Bind {
                role_key: key.into(),
                session: session.clone(),
                spawned_by_role: parent.map(String::from),
                reply_to_role: parent.map(String::from),
                scope: "area-a".into(),
                kind,
                done_when: done_when.map(String::from),
            })
            .unwrap();
        session
    }
    fn enqueue(&self, kind: &str, from: &str, to: &str, origin: Option<&str>) -> Message {
        self.msgs.enqueue(Message {
            id: 0,
            kind: kind.into(),
            from_role: from.into(),
            to_role: to.into(),
            generation: 1,
            status: MsgStatus::Queued,
            payload_path: format!("payloads/{from}.md"),
            scope: "area-a".into(),
            report_state: (kind == "report").then(|| "DONE".to_string()),
            origin: origin.map(String::from),
        })
    }
    fn active_count(&self, key: &str) -> usize {
        self.leases
            .all()
            .iter()
            .filter(|l| l.role_key == key && l.state == LeaseState::Active)
            .count()
    }
}

fn code<T: std::fmt::Debug>(r: Res<T>) -> i32 {
    r.map(|_| 0).unwrap_or_else(|Fail { code, .. }| code)
}

#[test]
fn role_key_grammar_follows_the_spec() {
    for ok in ["cos", "am+client-a", "pm+checkout", "worker+fix-race"] {
        assert!(valid_role_key(ok), "{ok}");
    }
    for bad in [
        "",
        "PM",
        "pm+",
        "pm+a b",
        "pm:x",
        "pm/x",
        "pm_x",
        "a--b",
        "-a",
        "a-",
        &"a".repeat(33),
    ] {
        assert!(!valid_role_key(bad), "{bad}");
    }
}

#[test]
fn cold_rotation_starts_from_ledger_and_state_file_with_zero_calls_to_old() {
    let w = World::new();
    let a = w.bind("pm+x", None, Kind::Perennial, None);
    w.inputs.put_state("pm+x", "NEXT: finish the review");
    let row = w.enqueue("report", "worker+one", "pm+x", Some("owner: ship it"));
    w.obs.cannot_take_turn(&a);
    let r = tick(&w.deps(), &Policy::new(1000)).unwrap();
    assert_eq!(
        r.lines,
        vec!["ROTATED pm+x generation 2 (cannot-take-turn)"]
    );
    let lease = w.leases.current("pm+x").unwrap();
    assert_eq!((lease.generation, lease.state), (2, LeaseState::Active));
    assert!(
        !w.runner.calls_to(&a).iter().any(|c| c.starts_with("send")),
        "{:?}",
        w.runner.calls_to(&a)
    );
    let inbox = w.runner.inner.inbox(&lease.holder_session_id).join("\n");
    assert!(inbox.contains("NEXT: finish the review"), "{inbox}");
    assert!(inbox.contains("ORIGIN owner: ship it"), "{inbox}");
    assert!(
        inbox.contains(&format!(
            "rolekit row {} delivery={}-g2 kind=report",
            row.id, row.id
        )),
        "{inbox}"
    );
    assert_eq!(w.msgs.get(row.id).unwrap().status, MsgStatus::Delivered);
    assert_eq!(w.runner.inner.inspect(&a).unwrap(), Agent::Archived);
}

#[test]
fn note_never_delays_rotation() {
    let w = World::new();
    let a = w.bind("pm+x", None, Kind::Perennial, None);
    // No note: rotation completes at once, nothing waits for one.
    let n1 = rotate_cold(&w.deps(), "pm+x", 1, true).unwrap();
    assert_eq!(n1.generation, 2);
    // A long note from a healthy holder is bounded.
    w.inputs.put_note("pm+x", &"n".repeat(NOTE_MAX * 3));
    let n2 = rotate_cold(&w.deps(), "pm+x", 2, true).unwrap();
    let inbox = w.runner.inner.inbox(&n2.holder_session_id).join("\n");
    let note_len = inbox
        .split("NOTE\n")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .len();
    assert_eq!(note_len, NOTE_MAX);
    // A holder that cannot take a turn leaves no note, even when a stale one exists.
    let n3 = rotate_cold(&w.deps(), "pm+x", 3, false).unwrap();
    assert!(
        !w.runner
            .inner
            .inbox(&n3.holder_session_id)
            .join("\n")
            .contains("NOTE")
    );
    assert!(w.runner.calls_to(&a).iter().all(|c| !c.starts_with("send")));
}

#[test]
fn failed_spawn_leaves_the_old_holder_active() {
    let mut w = World::new();
    w.bind("pm+x", None, Kind::Perennial, None);
    w.runner.fail_spawn = true;
    assert_eq!(code(rotate_cold(&w.deps(), "pm+x", 1, true)), 4);
    let l = w.leases.current("pm+x").unwrap();
    assert_eq!((l.generation, l.state), (1, LeaseState::Active));
}

#[test]
fn concurrent_rotations_leave_exactly_one_active() {
    for _ in 0..20 {
        let w = World::new();
        w.bind("pm+x", None, Kind::Perennial, None);
        let gate = std::sync::Barrier::new(2);
        let results: Vec<Res<Lease>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..2)
                .map(|_| {
                    s.spawn(|| {
                        gate.wait();
                        rotate_cold(&w.deps(), "pm+x", 1, true)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter_map(|r| r.as_ref().err())
                .map(|e| e.code)
                .collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(w.active_count("pm+x"), 1);
    }
}

#[test]
fn a_session_caller_cannot_rotate_or_archive() {
    let w = World::new();
    let a = w.bind("pm+x", None, Kind::Perennial, None);
    let before = w.leases.all();
    let me = Caller::Session(a.clone());
    assert_eq!(code(rotate_cmd(&w.deps(), &me, "pm+x")), 2);
    assert_eq!(code(archive_cmd(&w.deps(), &me, "pm+x", &mut |_| {})), 2);
    assert_eq!(w.leases.all(), before);
    assert_eq!(w.runner.inner.inspect(&a).unwrap(), Agent::Live);
    let e = rotate_cmd(&w.deps(), &me, "pm+x").unwrap_err();
    assert!(
        e.msg.starts_with("refused LIF-1:") && e.msg.contains("Valid:"),
        "{}",
        e.msg
    );
    assert!(rotate_cmd(&w.deps(), &Caller::Operator, "pm+x").is_ok());
}

#[test]
fn the_closer_never_archives_an_active_holder() {
    let w = World::new();
    let a = w.bind("pm+x", None, Kind::Perennial, None);
    let spare = w.runner.inner.spawn(&[]).unwrap();
    assert_eq!(
        closer(&w.deps(), std::slice::from_ref(&a)).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(w.runner.inner.inspect(&a).unwrap(), Agent::Live);
    assert_eq!(
        closer(&w.deps(), &[a.clone(), spare.clone()]).unwrap(),
        vec![spare]
    );
    // After an archive transition the retired holder is fair game.
    archive_role(&w.deps(), "pm+x", &mut |_| {}).unwrap();
    assert!(closer(&w.deps(), &[a]).is_ok());
}

#[test]
fn archive_prints_each_active_child_before_it_archives_the_parent() {
    let w = World::new();
    let a = w.bind("pm+x", None, Kind::Perennial, None);
    w.bind("worker+one", Some("pm+x"), Kind::Ephemeral, None);
    w.bind("worker+two", Some("pm+x"), Kind::Ephemeral, None);
    w.bind("worker+other", Some("pm+y"), Kind::Ephemeral, None);
    let mut out = vec![];
    let mut at_print = 0;
    archive_role(&w.deps(), "pm+x", &mut |l| {
        at_print = w.runner.calls_to(&a).len();
        out.push(l.to_string());
    })
    .unwrap();
    assert_eq!(
        out,
        vec![
            "child worker+one generation 1",
            "child worker+two generation 1"
        ]
    );
    assert_eq!(at_print, 0, "a child was printed after the archive call");
    assert_eq!(w.runner.calls_to(&a), vec![format!("archive {a}")]);
    assert_eq!(w.leases.current("pm+x").unwrap().state, LeaseState::Retired);
}

#[test]
fn an_archive_outside_rolekit_makes_one_alarm_and_a_vacant_lease() {
    let w = World::new();
    let a = w.bind("pm+x", None, Kind::Perennial, None);
    w.runner.inner.archive(&a).unwrap();
    let p = Policy::new(1000);
    let t1 = tick(&w.deps(), &p).unwrap();
    let t2 = tick(&w.deps(), &p).unwrap();
    assert_eq!(t1.lines, vec!["ALARM pm+x vacant"]);
    assert!(t2.lines.is_empty());
    assert_eq!(w.leases.current("pm+x").unwrap().state, LeaseState::Vacant);
    // The next bind continues the generation count (`LSE-2`).
    let s = w.runner.inner.spawn(&[]).unwrap();
    let b = Bind {
        role_key: "pm+x".into(),
        session: s,
        spawned_by_role: None,
        reply_to_role: None,
        scope: "area-a".into(),
        kind: Kind::Perennial,
        done_when: None,
    };
    assert_eq!(w.leases.bind(b).unwrap().generation, 2);
}

#[test]
fn thresholds_and_done_when() {
    let mut w = World::new();
    // Context budget: per role type, over the budget rotates, at the budget does not.
    let pm = w.bind("pm+x", None, Kind::Perennial, None);
    let am = w.bind("am+y", None, Kind::Perennial, None);
    w.obs.set_context(&pm, 500);
    w.obs.set_context(&am, 500);
    let mut p = Policy::new(1000);
    p.per_role_type.insert("pm".into(), 499);
    let r = tick(&w.deps(), &p).unwrap();
    assert_eq!(r.lines, vec!["ROTATED pm+x generation 2 (context-budget)"]);
    assert_eq!(w.leases.current("am+y").unwrap().generation, 1);
    // A healthy holder at exactly the budget stays.
    p.per_role_type.insert("pm".into(), 500);
    w.obs
        .set_context(&w.leases.current("pm+x").unwrap().holder_session_id, 500);
    assert!(tick(&w.deps(), &p).unwrap().lines.is_empty());
    // Ephemeral: no report, or a failing done_when, archives nothing; both together archive.
    w.bind(
        "worker+one",
        Some("pm+x"),
        Kind::Ephemeral,
        Some("test -f out"),
    );
    w.bind(
        "worker+two",
        Some("pm+x"),
        Kind::Ephemeral,
        Some("test -f out2"),
    );
    assert!(
        tick(&w.deps(), &p).unwrap().lines.is_empty(),
        "no report yet"
    );
    w.enqueue("report", "worker+one", "pm+x", None);
    w.enqueue("report", "worker+two", "pm+x", None);
    w.done.0.insert("test -f out".into(), 0);
    w.done.0.insert("test -f out2".into(), 1);
    let r = tick(&w.deps(), &p).unwrap();
    assert_eq!(r.lines, vec!["ARCHIVED worker+one"]);
    assert_eq!(
        w.leases.current("worker+one").unwrap().state,
        LeaseState::Retired
    );
    assert_eq!(
        w.leases.current("worker+two").unwrap().state,
        LeaseState::Active
    );
    w.runner.fail_spawn = false;
}

#[test]
fn a_refused_archive_of_the_old_holder_is_reported() {
    let mut s = Spy::new();
    s.fail_archive = true;
    let line = crate::lifecycle::rotate::archive_old(&s, "s-old").unwrap();
    assert!(line.contains("s-old is still live"), "{line}");
    assert!(line.contains("daemon gone"), "{line}");
}

fn tick_lines(w: &World) -> Vec<String> {
    tick(&w.deps(), &Policy::new(1000)).unwrap().lines
}

#[test]
fn a_usage_limit_or_an_unknown_failure_holds_the_role_with_one_alarm() {
    use crate::lifecycle::observe::Failure;
    for (why, told) in [
        (Failure::Limit, "usage limit"),
        (Failure::Unknown, "turn failed, cause unknown"),
    ] {
        let w = World::new();
        let a = w.bind("pm+x", Some("am+x"), Kind::Perennial, None);
        w.obs.cannot_take_turn(&a);
        w.obs.set_failure(&a, why);
        assert_eq!(tick_lines(&w), vec![format!("ALARM pm+x held ({told})")]);
        assert!(tick_lines(&w).is_empty());
        assert_eq!(w.leases.current("pm+x").unwrap().generation, 1);
        // A second episode raises its own alarm.
        w.obs.recover(&a);
        assert!(tick_lines(&w).is_empty());
        w.obs.cannot_take_turn(&a);
        w.obs.set_failure(&a, why);
        assert_eq!(tick_lines(&w).len(), 1);
    }
}

#[test]
fn another_failure_gets_one_replacement_and_then_the_owner_decides() {
    let w = World::new();
    let a = w.bind("pm+x", Some("am+x"), Kind::Perennial, None);
    w.obs.cannot_take_turn(&a);
    assert_eq!(
        tick_lines(&w),
        vec!["ROTATED pm+x generation 2 (cannot-take-turn)"]
    );
    let b = w.leases.current("pm+x").unwrap().holder_session_id;
    w.obs.cannot_take_turn(&b);
    assert_eq!(
        tick_lines(&w),
        vec!["ALARM pm+x held (turn failed after one replacement, the owner decides)"]
    );
    assert!(tick_lines(&w).is_empty());
    assert_eq!(w.leases.current("pm+x").unwrap().generation, 2);
}

#[test]
fn a_second_usage_limit_after_an_answer_raises_a_second_alarm() {
    use crate::lifecycle::observe::Failure;
    let limit = |w: &World, holder: &str| {
        w.obs.cannot_take_turn(holder);
        w.obs.set_failure(holder, Failure::Limit);
    };
    let held = vec!["ALARM pm+x held (usage limit)".to_string()];
    let w = World::new();
    let a = w.bind("pm+x", Some("am+x"), Kind::Perennial, None);
    limit(&w, &a);
    assert_eq!(tick_lines(&w), held);
    w.obs.recover(&a);
    w.obs.set_failure(&a, Failure::Other);
    assert!(tick_lines(&w).is_empty());
    limit(&w, &a);
    assert_eq!(tick_lines(&w), held);
    assert_eq!(w.leases.current("pm+x").unwrap().generation, 1);
}

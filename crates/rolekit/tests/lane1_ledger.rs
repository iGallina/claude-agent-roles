//! Council fix lane 1 (ledger, leases, origin): one red test for each finding of the lane.
//! F-22 to F-33, F-35, F-36 and the ledger part of F-04. Offline: in-memory store, `Fake` runner.
use rolekit::error::{Fail, Res};
use rolekit::leases::{self, Bind, Lease};
use rolekit::ledger::caller::Caller;
use rolekit::ledger::traits::{AllowAll, MemEvents, TestDoor, TestRoster};
use rolekit::ledger::verbs::{self, NewMsg};
use rolekit::ledger::{Ledger, deliver, open, open_test_db};
use rolekit::runner::{Agent, Fake, Runner};
use rusqlite::Connection;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const T0: i64 = 1_769_860_800;
const S: &str = "s";
const AT: &str = "2026-01-31T12:00:00Z";

/// A runner that counts and records each `send`, with an optional delay that widens a race.
struct Counting {
    inner: Fake,
    sends: Mutex<Vec<(String, String)>>,
    delay_ms: u64,
    count: AtomicUsize,
    fail_send: std::sync::atomic::AtomicBool,
}

impl Counting {
    fn new(delay_ms: u64) -> Counting {
        Counting {
            inner: Fake::in_memory(),
            sends: Mutex::new(vec![]),
            delay_ms,
            count: AtomicUsize::new(0),
            fail_send: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl Runner for Counting {
    fn spawn(&self, labels: &[String]) -> Res<String> {
        self.inner.spawn(labels)
    }
    fn send(&self, id: &str, text: &str) -> Res<()> {
        self.count.fetch_add(1, Ordering::SeqCst);
        if self.fail_send.load(Ordering::SeqCst) {
            return Err(Fail {
                code: 1,
                msg: "adapter down".into(),
            });
        }
        self.sends.lock().unwrap().push((id.into(), text.into()));
        std::thread::sleep(std::time::Duration::from_millis(self.delay_ms));
        self.inner.send(id, text)
    }
    fn list(&self, labels: &[String]) -> Res<Vec<String>> {
        self.inner.list(labels)
    }
    fn archive(&self, id: &str) -> Res<()> {
        self.inner.archive(id)
    }
    fn inspect(&self, id: &str) -> Res<Agent> {
        self.inner.inspect(id)
    }
    fn labels(&self, id: &str, labels: &[String]) -> Res<()> {
        self.inner.labels(id, labels)
    }
}

struct W {
    conn: Connection,
    run: Counting,
    roster: TestRoster,
    events: MemEvents,
    dir: tempfile::TempDir,
}

impl W {
    fn new() -> W {
        W {
            conn: open_test_db(),
            run: Counting::new(0),
            roster: TestRoster::standard(),
            events: MemEvents::default(),
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn at(&self, t: i64) -> Ledger<'_> {
        Ledger {
            conn: &self.conn,
            now: t,
            roster: &self.roster,
            door: &TestDoor,
            admission: &AllowAll,
            events: &self.events,
            runner: &self.run,
        }
    }
    fn l(&self) -> Ledger<'_> {
        self.at(T0)
    }
    fn bind(&self, key: &str, spawned_by: Option<&str>, reply_to: Option<&str>) -> Lease {
        bind_in(&self.conn, &self.run, key, spawned_by, reply_to, S)
    }
    fn payload(&self, name: &str) -> String {
        let p = self.dir.path().join(name);
        std::fs::write(&p, "x").unwrap();
        p.to_string_lossy().into()
    }
    fn n(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

fn bind_in(
    conn: &Connection,
    run: &dyn Runner,
    key: &str,
    spawned_by: Option<&str>,
    reply_to: Option<&str>,
    scope: &str,
) -> Lease {
    let id = run.spawn(&[]).unwrap();
    leases::bind(
        conn,
        &Bind {
            role_key: key,
            session_id: &id,
            spawned_by_role: spawned_by,
            reply_to_role: reply_to,
            scope,
        },
        AT,
    )
    .unwrap()
}

fn code<T: std::fmt::Debug>(r: Result<T, Fail>) -> i32 {
    r.expect_err("expected a refusal").code
}

fn queue(l: &Ledger, kind: &str, from: &str, to: &str, origin: Option<&str>) -> verbs::Msg {
    verbs::enqueue(
        l,
        NewMsg {
            kind,
            from_role: from,
            to_role: Some(to),
            scope: S,
            generation: 1,
            status: "queued",
            origin: origin.map(String::from),
            ..NewMsg::default()
        },
    )
    .unwrap()
}

// ---------------------------------------------------------------- F-22

#[test]
fn f22_session_idempotency_key_cannot_collide_with_a_code_key() {
    let w = W::new();
    let pm = w.bind("pm+x", None, Some("am+a"));
    let am = w.bind("am+a", None, None);
    let p = w.payload("p.txt");
    let a = verbs::escalate(&w.l(), &Caller::Session(pm), &p, Some("route:ASK-7")).unwrap();
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE idempotency_key = 'route:ASK-7'"),
        0,
        "a session key is stored in the session namespace, never as a code key"
    );
    // Another role that sends the same key gets its own row, not the row of the first role.
    let b = verbs::escalate(&w.l(), &Caller::Session(am), &p, Some("route:ASK-7")).unwrap();
    assert_ne!(a.id, b.id);
}

// ---------------------------------------------------------------- F-23

fn origin(who: &str) -> String {
    format!(r#"{{"who":"{who}","at":"{AT}","verbatim":"v","source":"s"}}"#)
}

#[test]
fn f23_delegate_re_names_the_parent_row_and_a_newer_originless_row_keeps_the_origin() {
    let w = W::new();
    let pm = w.bind("pm+x", None, None);
    let (o1, o2) = (origin("o1"), origin("o2"));
    let r1 = queue(&w.l(), "delegate", "operator", "pm+x", Some(&o1));
    let _r2 = queue(&w.l(), "delegate", "operator", "pm+x", Some(&o2));
    let p = w.payload("p.txt");
    let m = verbs::delegate_re(
        &w.l(),
        &Caller::Session(pm.clone()),
        "worker+a",
        &p,
        None,
        Some(r1.id),
    )
    .unwrap();
    assert_eq!(m.origin.as_deref(), Some(o1.as_str()), "--re names order 1");
    assert_eq!(m.parent_id, Some(r1.id));

    // A newer row with no origin does not drop the origin of the older one.
    let w = W::new();
    let pm = w.bind("pm+x", None, None);
    queue(&w.l(), "delegate", "operator", "pm+x", Some(&o1));
    queue(&w.l(), "delegate", "operator", "pm+x", None);
    let m = verbs::delegate(&w.l(), &Caller::Session(pm), "worker+a", &p, None).unwrap();
    assert_eq!(m.origin.as_deref(), Some(o1.as_str()));
}

// ---------------------------------------------------------------- F-24, F-25

fn stale_ask(w: &W, to: &str, status: &str) -> verbs::Msg {
    let m = verbs::enqueue(
        &w.l(),
        NewMsg {
            kind: "ask",
            from_role: "worker+c",
            to_role: Some(to),
            scope: S,
            generation: 1,
            door: Some("one-way"),
            status: "queued",
            ..NewMsg::default()
        },
    )
    .unwrap();
    w.conn
        .execute(
            "UPDATE messages SET status = ?2 WHERE id = ?1",
            rusqlite::params![m.id, status],
        )
        .unwrap();
    if status == "acked" {
        w.conn
            .execute(
                "INSERT INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'receipt',?2,1,?3,?4)",
                rusqlite::params![m.id, to, S, AT],
            )
            .unwrap();
    }
    m
}

#[test]
fn f24_stale_ask_routes_to_the_real_parent_lease_not_the_parent_type_plus_suffix() {
    let w = W::new();
    w.bind("am+client-a", None, None);
    w.bind("pm+checkout", Some("am+client-a"), Some("am+client-a"));
    stale_ask(&w, "pm+checkout", "delivered");
    let lines = rolekit::origin::route_stale_waits(&w.at(T0 + 3600)).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let to: String = w
        .conn
        .query_row(
            "SELECT to_role FROM messages WHERE kind = 'escalate'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(to, "am+client-a");
}

#[test]
fn f24_no_parent_at_all_gives_one_alarm_and_no_route() {
    let mut w = W::new();
    w.roster.parents.clear();
    w.bind("pm+z", None, None);
    stale_ask(&w, "pm+z", "delivered");
    let first = rolekit::origin::route_stale_waits(&w.at(T0 + 3600)).unwrap();
    assert_eq!(first.len(), 1, "one alarm: {first:?}");
    assert!(first[0].contains("ALARM"), "{first:?}");
    let again = rolekit::origin::route_stale_waits(&w.at(T0 + 7200)).unwrap();
    assert!(again.is_empty(), "one alarm for each episode: {again:?}");
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'escalate'"),
        0
    );
}

#[test]
fn f25_an_acked_unanswered_ask_is_routed_with_one_alarm() {
    let w = W::new();
    w.bind("am+a", None, None);
    w.bind("pm+x", Some("am+a"), Some("am+a"));
    stale_ask(&w, "pm+x", "acked");
    let lines = rolekit::origin::route_stale_waits(&w.at(T0 + 3600)).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'escalate'"),
        1
    );
    assert!(
        rolekit::origin::route_stale_waits(&w.at(T0 + 7200))
            .unwrap()
            .is_empty()
    );
}

// ---------------------------------------------------------------- F-26

fn pool(closed_until: Option<&str>, wip_limit: i64, active_wip: i64) -> rolekit::pools::Pool {
    rolekit::pools::Pool {
        name: "p".into(),
        provider: "fake".into(),
        account: String::new(),
        scope: S.into(),
        allowed_scopes: vec![S.into()],
        closed_until: closed_until.map(String::from),
        wip_limit,
        active_wip,
        updated_at: AT.into(),
    }
}

#[test]
fn f26_delegate_is_refused_by_a_closed_pool_and_by_a_full_wip_limit() {
    for p in [pool(Some("2099-01-01T00:00:00Z"), 5, 0), pool(None, 1, 1)] {
        let w = W::new();
        let pm = w.bind("pm+a", None, None);
        rolekit::pools::upsert_pool(&w.conn, &p).unwrap();
        let path = w.payload("p.txt");
        let r = verbs::delegate(&w.l(), &Caller::Session(pm), "worker+a", &path, None);
        assert_eq!(code(r), 2);
        assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
    }
}

#[test]
fn f26_delegate_to_the_worker_of_another_parent_is_refused_and_stores_no_row() {
    let w = W::new();
    let pa = w.bind("pm+a", None, None);
    w.bind("pm+b", None, None);
    w.bind("worker+a", Some("pm+b"), Some("pm+b"));
    let path = w.payload("p.txt");
    let r = verbs::delegate(&w.l(), &Caller::Session(pa), "worker+a", &path, None);
    assert_eq!(code(r), 2);
    assert_eq!(w.n("SELECT COUNT(*) FROM messages"), 0);
}

// ---------------------------------------------------------------- F-27

fn file_world() -> (tempfile::TempDir, Counting) {
    (tempfile::tempdir().unwrap(), Counting::new(300))
}

#[test]
fn f27_two_deliver_processes_on_one_queued_row_send_once() {
    let (home, run) = file_world();
    {
        let conn = open(home.path()).unwrap();
        bind_in(&conn, &run, "pm+x", None, None, S);
        let (roster, ev) = (TestRoster::standard(), MemEvents::default());
        let l = Ledger {
            conn: &conn,
            now: T0,
            roster: &roster,
            door: &TestDoor,
            admission: &AllowAll,
            events: &ev,
            runner: &run,
        };
        queue(&l, "delegate", "operator", "pm+x", None);
    }
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                let conn = open(home.path()).unwrap();
                let (roster, ev) = (TestRoster::standard(), MemEvents::default());
                let l = Ledger {
                    conn: &conn,
                    now: T0,
                    roster: &roster,
                    door: &TestDoor,
                    admission: &AllowAll,
                    events: &ev,
                    runner: &run,
                };
                let _ = deliver::deliver(&l);
            });
        }
    });
    assert_eq!(
        run.count.load(Ordering::SeqCst),
        1,
        "MSG-2: one send for one row"
    );
}

#[test]
fn f27_a_crash_before_the_commit_resends_the_same_delivery_id() {
    let w = W::new();
    w.bind("pm+x", None, None);
    queue(&w.l(), "delegate", "operator", "pm+x", None);
    w.conn
        .execute_batch("CREATE TRIGGER boom BEFORE INSERT ON message_records BEGIN SELECT RAISE(ABORT,'crash'); END;")
        .unwrap();
    assert!(deliver::deliver(&w.l()).is_err() || w.n("SELECT COUNT(*) FROM message_records") == 0);
    w.conn.execute_batch("DROP TRIGGER boom").unwrap();
    deliver::deliver(&w.l()).unwrap();
    let sends = w.run.sends.lock().unwrap();
    assert!(
        sends.len() >= 2,
        "the first attempt sent and did not commit: {sends:?}"
    );
    assert!(
        sends.iter().all(|s| s.1 == sends[0].1),
        "same text, same delivery id: {sends:?}"
    );
    assert!(
        sends[0].1.contains("delivery"),
        "the text carries a delivery id: {}",
        sends[0].1
    );
}

// ---------------------------------------------------------------- F-28

#[test]
fn f28_answer_needs_a_delivered_or_acked_ask_and_closes_it_once() {
    let w = W::new();
    let pm = w.bind("pm+x", None, None);
    let who = Caller::Session(pm);
    let p = w.payload("p.txt");
    let ask = queue(&w.l(), "ask", "worker+a", "pm+x", None);
    // A queued row: the holder has not received it.
    assert_eq!(code(verbs::answer(&w.l(), &who, ask.id, &p, None)), 2);
    w.conn
        .execute(
            "UPDATE messages SET status = 'delivered' WHERE id = ?1",
            [ask.id],
        )
        .unwrap();
    verbs::answer(&w.l(), &who, ask.id, &p, None).unwrap();
    // The second answer to the same ask.
    assert_eq!(code(verbs::answer(&w.l(), &who, ask.id, &p, Some("k2"))), 2);
    // A report row is no ask.
    let rep = queue(&w.l(), "report", "worker+a", "pm+x", None);
    w.conn
        .execute(
            "UPDATE messages SET status = 'delivered' WHERE id = ?1",
            [rep.id],
        )
        .unwrap();
    assert_eq!(code(verbs::answer(&w.l(), &who, rep.id, &p, None)), 2);
}

// ---------------------------------------------------------------- F-29, F-31

#[test]
fn f29_one_no_holder_alarm_for_three_held_rows_and_a_new_one_for_a_new_vacancy() {
    let w = W::new();
    for _ in 0..3 {
        queue(&w.l(), "delegate", "operator", "pm+x", None);
    }
    let d = deliver::deliver(&w.l()).unwrap();
    assert_eq!(d.alarms.len(), 1, "{:?}", d.alarms);
    assert!(
        deliver::deliver(&w.l()).unwrap().alarms.is_empty(),
        "no repeat in one vacancy"
    );
    // A holder arrives and takes the rows; the next vacancy alarms again.
    w.bind("pm+x", None, None);
    assert_eq!(deliver::deliver(&w.l()).unwrap().delivered.len(), 3);
    leases::retire(&w.conn, "pm+x", AT).unwrap();
    queue(&w.l(), "delegate", "operator", "pm+x", None);
    assert_eq!(deliver::deliver(&w.l()).unwrap().alarms.len(), 1);
}

#[test]
fn f31_an_unacked_row_of_a_retired_holder_reaches_the_new_holder_once() {
    let w = W::new();
    let a = w.bind("pm+x", None, None);
    queue(&w.l(), "delegate", "operator", "pm+x", None);
    deliver::deliver(&w.l()).unwrap();
    leases::retire(&w.conn, "pm+x", AT).unwrap();
    let b = w.bind("pm+x", None, None);
    let d = deliver::deliver(&w.l()).unwrap();
    assert_eq!(d.delivered.len(), 1, "{d:?}");
    let to_b = |id: &str| {
        w.run
            .sends
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.0 == id)
            .count()
    };
    assert_eq!(to_b(b.holder_session_id.as_deref().unwrap()), 1);
    assert_eq!(to_b(a.holder_session_id.as_deref().unwrap()), 1);
    assert_eq!(
        deliver::deliver(&w.l()).unwrap().delivered.len(),
        0,
        "not again"
    );
}

// ---------------------------------------------------------------- F-30

#[test]
fn f30_set_with_a_scope_binds_that_scope_and_msg6_separates_the_trees() {
    let home = tempfile::tempdir().unwrap();
    let run = Counting::new(0);
    let sid = run.spawn(&[]).unwrap();
    rolekit::wiring::bind_on_set_scoped(home.path(), "am+client-a", &sid, "client-a").unwrap();
    let conn = open(home.path()).unwrap();
    assert_eq!(
        leases::active(&conn, "am+client-a").unwrap().unwrap().scope,
        "client-a"
    );
    let (roster, ev) = (TestRoster::standard(), MemEvents::default());
    let l = Ledger {
        conn: &conn,
        now: T0,
        roster: &roster,
        door: &TestDoor,
        admission: &AllowAll,
        events: &ev,
        runner: &run,
    };
    let m = verbs::send(
        &l,
        &Caller::Operator,
        "am+client-a",
        &{
            let p = home.path().join("p.txt");
            std::fs::write(&p, "x").unwrap();
            p.to_string_lossy().into_owned()
        },
        Some("client-b"),
        None,
    )
    .unwrap();
    let d = deliver::deliver(&l).unwrap();
    assert!(
        d.delivered.is_empty() && d.refused.iter().any(|r| r.contains("MSG-6")),
        "{d:?} row {}",
        m.id
    );
}

// ---------------------------------------------------------------- F-32

#[test]
fn f32_a_fault_between_the_answer_row_and_the_approval_leaves_no_answer_row() {
    let w = W::new();
    w.bind("pm+x", None, None);
    let payload = w.payload("opts.json");
    let ask = verbs::enqueue(
        &w.l(),
        NewMsg {
            kind: "ask",
            from_role: "pm+x",
            to_role: Some("am+a"),
            scope: S,
            generation: 1,
            door: Some("one-way"),
            status: "delivered",
            payload_path: Some(&payload),
            ..NewMsg::default()
        },
    )
    .unwrap();
    let sha = {
        use sha2::{Digest, Sha256};
        Sha256::digest(b"x")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    w.conn
        .execute(
            "INSERT INTO door_asks (ask_id, rule, topic, payload_sha256) VALUES (?1,'r',NULL,?2)",
            rusqlite::params![ask.id, sha],
        )
        .unwrap();
    w.conn
        .execute_batch("CREATE TRIGGER boom BEFORE INSERT ON approvals BEGIN SELECT RAISE(ABORT,'fault'); END;")
        .unwrap();
    let of = w.dir.path().join("origin.json");
    std::fs::write(&of, origin("owner")).unwrap();
    let r = rolekit::origin::approval_record(
        &w.l(),
        &Caller::Operator,
        &format!("ASK-{}", ask.id),
        of.to_str().unwrap(),
    );
    assert!(r.is_err());
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE kind = 'answer'"),
        0,
        "no answer row without an approval"
    );
    assert_eq!(
        w.n("SELECT COUNT(*) FROM message_records WHERE record = 'outcome'"),
        0
    );
}

// ---------------------------------------------------------------- F-33

#[test]
fn f33_bind_is_refused_while_the_lease_is_rotating() {
    let w = W::new();
    w.bind("pm+x", None, None);
    w.conn
        .execute(
            "UPDATE leases SET state = 'rotating' WHERE role_key = 'pm+x'",
            [],
        )
        .unwrap();
    let r = leases::bind(
        &w.conn,
        &Bind {
            role_key: "pm+x",
            session_id: "s2",
            spawned_by_role: None,
            reply_to_role: None,
            scope: S,
        },
        AT,
    );
    assert_eq!(code(r), 2);
    assert_eq!(
        w.n("SELECT COUNT(*) FROM leases WHERE role_key = 'pm+x'"),
        1
    );
}

// ---------------------------------------------------------------- F-35

#[test]
fn f35_a_multibyte_duration_is_an_error_not_a_panic() {
    assert!(rolekit::ledger::parse_duration("10é").is_err());
    assert!(rolekit::ledger::parse_duration("é").is_err());
    assert_eq!(rolekit::ledger::parse_duration("10m").unwrap(), 600);
}

// ---------------------------------------------------------------- F-36

#[test]
fn f36_a_relative_payload_is_stored_as_an_absolute_path_under_the_home() {
    use std::process::Command;
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(cwd.path().join("note.txt"), "hello").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(args)
            .current_dir(cwd.path())
            .env_clear()
            .env("HOME", cwd.path())
            .env("ROLEKIT_HOME", home.path())
            .env("ROLEKIT_NOW", AT)
            .output()
            .unwrap()
    };
    assert_eq!(run(&["init", "--sandbox"]).status.code(), Some(0));
    let o = run(&[
        "send",
        "--to-role",
        "task-worker+a",
        "--payload",
        "note.txt",
    ]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let conn = Connection::open(home.path().join("rolekit.db")).unwrap();
    let p: String = conn
        .query_row(
            "SELECT payload_path FROM messages ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(std::path::Path::new(&p).is_absolute(), "{p}");
    let want = home.path().join("payloads");
    assert!(
        std::path::Path::new(&p).starts_with(&want),
        "{p} not under {}",
        want.display()
    );
    // The copy no longer follows the original file.
    std::fs::write(cwd.path().join("note.txt"), "changed").unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "hello");
}

// ---------------------------------------------------------------- F-04 a

#[test]
fn f04a_set_and_retire_write_one_events_row_each() {
    let home = tempfile::tempdir().unwrap();
    let run = Counting::new(0);
    let sid = run.spawn(&[]).unwrap();
    let count = || -> i64 {
        open(home.path())
            .unwrap()
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap()
    };
    let n0 = count();
    rolekit::wiring::bind_on_set(home.path(), "pm+x", &sid).unwrap();
    assert_eq!(count() - n0, 1, "set");
    rolekit::wiring::retire_lease(home.path(), "pm+x").unwrap();
    assert_eq!(count() - n0, 2, "retire");
}

#[test]
fn f04a_report_and_answer_write_one_events_row_each() {
    let w = W::new();
    let pm = w.bind("pm+x", None, None);
    let wk = w.bind("worker+a", Some("pm+x"), Some("pm+x"));
    let p = w.payload("p.txt");
    let n = || w.events.0.borrow().len();
    let n0 = n();
    verbs::report(&w.l(), &Caller::Session(wk), "DONE", Some(&p), None).unwrap();
    assert_eq!(n() - n0, 1, "report");
    let ask = queue(&w.l(), "ask", "worker+a", "pm+x", None);
    w.conn
        .execute(
            "UPDATE messages SET status = 'delivered' WHERE id = ?1",
            [ask.id],
        )
        .unwrap();
    let n1 = n();
    verbs::answer(&w.l(), &Caller::Session(pm), ask.id, &p, None).unwrap();
    // F-04/F-09: an answer is one `enqueued` row plus one `closed` row for the ask.
    assert_eq!(n() - n1, 2, "answer");
}

// ---------------------------------------------------------------- F-03 (ledger part)

#[test]
fn f03_a_refusal_names_the_requirement_and_one_valid_command() {
    let w = W::new();
    let pm = w.bind("pm+x", None, None);
    let p = w.payload("p.txt");
    let e = verbs::answer(&w.l(), &Caller::Session(pm), 99, &p, None).unwrap_err();
    assert_eq!(e.code, 2);
    assert!(
        e.msg.starts_with("VRB-1:") && e.msg.contains("Valid: rolekit "),
        "{}",
        e.msg
    );
}

#[test]
fn f03_an_adapter_error_is_a_failure_not_a_refusal() {
    let w = W::new();
    w.bind("pm+x", None, None);
    queue(&w.l(), "delegate", "operator", "pm+x", None);
    w.run.fail_send.store(true, Ordering::SeqCst);
    let d = deliver::deliver(&w.l()).unwrap();
    assert!(d.refused.is_empty(), "{d:?}");
    assert_eq!(d.failed.len(), 1, "{d:?}");
    assert_eq!(
        w.n("SELECT COUNT(*) FROM messages WHERE status = 'queued'"),
        1,
        "the row stays queued"
    );
}

//! The live digest: a home `digest.json` names one role. `deliver` leaves that role's rows to the
//! digest, one job sends them, a second job is its fallback, and the ledger records what left.
mod common;
use common::{Box_, T0};
use rolekit::digest::live;
use rolekit::digest::watch::{Coordinator, Permission};
use rolekit::leases;
use rolekit::runner::{Agent, Fake, Runner};
use std::cell::Cell;
use std::sync::Mutex;

const ROLE: &str = "owner-desk";
const OTHER: &str = "task-worker+alpha";

fn at(min: i64) -> String {
    let t = rolekit::clock::parse_rfc3339(T0).unwrap() + min * 60;
    rolekit::clock::rfc3339(t)
}

struct W {
    b: Box_,
}

impl W {
    fn new() -> W {
        let w = W { b: Box_::sandbox() };
        w.config(&format!(r#"{{"role":"{ROLE}"}}"#));
        w
    }
    fn config(&self, text: &str) {
        std::fs::write(self.b.path().join("digest.json"), text).unwrap();
    }
    fn fake(&self) -> Fake {
        Fake::persisted(self.b.path()).unwrap()
    }
    /// A live session that holds `role`.
    fn hold(&self, role: &str, scope: &str) -> String {
        let sid = self.fake().spawn(&[format!("role={role}")]).unwrap();
        let conn = self.b.db();
        leases::vacate(&conn, role, T0).unwrap();
        leases::bind(
            &conn,
            &leases::Bind {
                role_key: role,
                session_id: &sid,
                spawned_by_role: None,
                reply_to_role: None,
                scope,
            },
            T0,
        )
        .unwrap();
        sid
    }
    fn row(&self, kind: &str, to: &str, text: &str) -> i64 {
        let conn = self.b.db();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        let path = self.b.path().join(format!("p{n}.md"));
        std::fs::write(&path, text).unwrap();
        conn.execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, payload_path, created_at)
             VALUES (?1, ?2, ?3, 'alpha', 1, 'queued', ?4, ?5)",
            rusqlite::params![kind, OTHER, to, path.display().to_string(), T0],
        )
        .unwrap();
        conn.last_insert_rowid()
    }
    fn status(&self, id: i64) -> String {
        self.b
            .db()
            .query_row("SELECT status FROM messages WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn records(&self, id: i64) -> i64 {
        self.b
            .db()
            .query_row(
                "SELECT COUNT(*) FROM message_records WHERE message_id = ?1 AND record = 'delivery'",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn inbox(&self, sid: &str) -> Vec<String> {
        self.fake().inbox(sid)
    }
    fn job(&self, verb: &str, min: i64) -> String {
        let r = self.b.run_at(&at(min), &["digest", verb], &[]);
        assert_eq!(r.code, 0, "{verb}: {} {}", r.out, r.err);
        r.out
    }
    fn deliver(&self, min: i64) -> (i32, String) {
        let r = self.b.run_at(&at(min), &["deliver"], &[]);
        (r.code, format!("{}{}", r.out, r.err))
    }
}

#[test]
fn with_no_config_the_role_is_delivered_as_before() {
    let w = W::new();
    std::fs::remove_file(w.b.path().join("digest.json")).unwrap();
    let sid = w.hold(ROLE, "alpha");
    let id = w.row("report", ROLE, "widgets are done");
    w.deliver(0);
    assert_eq!(w.status(id), "delivered");
    assert!(w.inbox(&sid)[0].starts_with("rolekit row "));
    w.job("tick", 1);
    assert_eq!(w.inbox(&sid).len(), 1, "no config: the job does nothing");
}

#[test]
fn deliver_leaves_the_digest_roles_rows_and_delivers_the_others() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let worker = w.hold(OTHER, "alpha");
    let held = w.row("ask", ROLE, "which widget?");
    let other = w.row("report", OTHER, "go on");
    let (code, out) = w.deliver(0);
    assert_eq!(code, 0, "{out}");
    assert_eq!(w.status(held), "queued");
    assert!(w.inbox(&desk).is_empty());
    assert_eq!(w.status(other), "delivered");
    assert_eq!(w.inbox(&worker).len(), 1);
}

#[test]
fn a_vacant_digest_role_and_a_scope_mismatch_still_show() {
    let w = W::new();
    w.row("report", ROLE, "nobody home");
    let (_, out) = w.deliver(0);
    assert!(out.contains("ALARM no-holder owner-desk"), "{out}");
    w.hold(ROLE, "beta");
    let (_, out) = w.deliver(1);
    assert!(out.contains("MSG-6"), "{out}");
}

#[test]
fn a_bad_config_alarms_and_strands_no_row() {
    let w = W::new();
    w.config("{not json");
    w.hold(ROLE, "alpha");
    let id = w.row("report", ROLE, "widgets are done");
    let (_, out) = w.deliver(0);
    assert!(out.contains("ALARM digest-config"), "{out}");
    assert_eq!(w.status(id), "delivered");
}

#[test]
fn the_tick_sends_the_rows_records_them_and_the_ask_takes_an_answer() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let id = w.row("ask", ROLE, "which widget?");
    w.job("tick", 0);
    let inbox = w.inbox(&desk);
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(inbox[0].contains("which widget?"), "{inbox:?}");
    assert!(inbox[0].contains(&format!("rows {id} ")), "{inbox:?}");
    assert_eq!(w.status(id), "delivered");
    assert_eq!(w.records(id), 1);
    let answer = w.b.path().join("a.md");
    std::fs::write(&answer, "the blue one").unwrap();
    let r = w.b.run_at(
        &at(1),
        &[
            "answer",
            "--id",
            &id.to_string(),
            "--payload",
            answer.to_str().unwrap(),
        ],
        &[("ROLEKIT_SESSION", &desk)],
    );
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    w.job("tick", 2);
    w.deliver(2);
    assert_eq!(w.inbox(&desk).len(), 1, "nothing is sent twice");
}

#[test]
fn an_awaited_reply_to_the_digest_role_passes_the_digest() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let ask = w.row("ask", OTHER, "may I?");
    let reply = w.row("answer", ROLE, "yes");
    w.b.db()
        .execute(
            "UPDATE messages SET from_role = ?2 WHERE id = ?1",
            rusqlite::params![ask, ROLE],
        )
        .unwrap();
    w.b.db()
        .execute(
            "UPDATE messages SET parent_id = ?2 WHERE id = ?1",
            rusqlite::params![reply, ask],
        )
        .unwrap();
    w.deliver(0);
    assert_eq!(w.status(reply), "delivered");
    assert!(w.inbox(&desk)[0].starts_with("rolekit row "));
    w.job("tick", 1);
    assert_eq!(w.inbox(&desk).len(), 1);
}

#[test]
fn a_busy_holder_is_held_until_the_ledger_ceiling() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let generation: i64 =
        w.b.db()
            .query_row(
                "SELECT generation FROM leases WHERE role_key = ?1 AND state = 'active'",
                [ROLE],
                |r| r.get(0),
            )
            .unwrap();
    w.fake().set_running(&desk, true).unwrap();
    let r = w.b.run(&[
        "state",
        ROLE,
        "running",
        "--generation",
        &generation.to_string(),
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    let id = w.row("ask", ROLE, "which widget?");
    w.job("tick", 1);
    assert!(w.inbox(&desk).is_empty());
    assert_eq!(w.status(id), "queued");
    w.job("tick", 121);
    assert_eq!(w.inbox(&desk).len(), 1, "the ledger's 2 h ceiling");
}

#[test]
fn a_new_holder_gets_an_open_ask_once_and_no_old_report() {
    let w = W::new();
    w.hold(ROLE, "alpha");
    let ask = w.row("ask", ROLE, "which widget?");
    let report = w.row("report", ROLE, "widgets are done");
    w.job("tick", 0);
    assert_eq!(w.status(ask), "delivered");
    assert_eq!(w.status(report), "delivered");
    let next = w.hold(ROLE, "alpha");
    w.deliver(1);
    w.deliver(2);
    w.job("tick", 3);
    let inbox = w.inbox(&next);
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(
        inbox[0].contains(&format!("rolekit row {ask} ")),
        "{inbox:?}"
    );
}

#[test]
fn an_item_closed_before_the_send_closes_its_rows() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let id = w.row("report", ROLE, "widgets are done");
    w.job("tick", 0);
    assert_eq!(w.status(id), "queued", "a report rides for 30 minutes");
    let conn = rolekit::ledger::open(w.b.path()).unwrap();
    let config = rolekit::digest::wire::load(w.b.path()).unwrap().unwrap();
    rolekit::digest::store::update(&conn, &config, |engine| {
        let ids: Vec<String> = engine.open_items().into_iter().map(|i| i.0).collect();
        engine.close(&ids).map(|_| ())
    })
    .unwrap();
    w.job("tick", 31);
    assert_eq!(w.status(id), "closed");
    assert_eq!(w.records(id), 0);
    assert!(w.inbox(&desk).is_empty());
}

#[test]
fn the_fallback_sends_under_a_held_write_lock_and_the_next_tick_records_it() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let id = w.row("ask", ROLE, "which widget?");
    w.job("fallback", 0);
    let lock = w.b.db();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    for min in [2, 4, 6, 8, 10, 12, 14, 16] {
        w.job("fallback", min);
    }
    lock.execute_batch("ROLLBACK").unwrap();
    let inbox = w.inbox(&desk);
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(inbox[0].contains("no good tick"), "{inbox:?}");
    assert!(inbox[0].contains("which widget?"), "{inbox:?}");
    assert_eq!(w.status(id), "queued", "the fallback writes no row");
    w.job("tick", 17);
    assert_eq!(w.status(id), "delivered");
    assert_eq!(w.records(id), 1);
}

/// Delivers, then says it does not know: a send past its time limit.
struct Late {
    home: std::path::PathBuf,
    fake: Fake,
    late: Cell<bool>,
    sent: Mutex<Vec<String>>,
}

impl Runner for Late {
    fn spawn(&self, labels: &[String]) -> rolekit::error::Res<String> {
        self.fake.spawn(labels)
    }
    fn send(&self, id: &str, text: &str) -> rolekit::error::Res<()> {
        self.fake.send(id, text)
    }
    fn send_with_id(&self, id: &str, text: &str, delivery: &str) -> rolekit::error::Res<()> {
        self.sent.lock().unwrap().push(delivery.to_string());
        // Like a send that keeps no id of a repeat: the text arrives again.
        self.fake.send(id, text)?;
        if self.late.replace(false) {
            return Err(rolekit::error::Fail {
                code: rolekit::error::ERR,
                msg: format!("{}: paseo send", rolekit::runner::TIMED_OUT),
            });
        }
        Ok(())
    }
    fn landed(&self, id: &str, text: &str, _since: f64) -> rolekit::error::Res<Option<bool>> {
        let inbox = Fake::persisted(&self.home)?.inbox(id);
        Ok(Some(inbox.iter().any(|m| m == text)))
    }
    fn list(&self, labels: &[String]) -> rolekit::error::Res<Vec<String>> {
        self.fake.list(labels)
    }
    fn archive(&self, id: &str) -> rolekit::error::Res<()> {
        self.fake.archive(id)
    }
    fn inspect(&self, id: &str) -> rolekit::error::Res<Agent> {
        self.fake.inspect(id)
    }
    fn labels(&self, id: &str, labels: &[String]) -> rolekit::error::Res<()> {
        self.fake.labels(id, labels)
    }
}

#[test]
fn a_send_that_lands_and_then_times_out_gives_one_message() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    let id = w.row("ask", ROLE, "which widget?");
    let late = Late {
        home: w.b.path().to_path_buf(),
        fake: w.fake(),
        late: Cell::new(true),
        sent: Mutex::new(Vec::new()),
    };
    let t0 = rolekit::clock::parse_rfc3339(T0).unwrap();
    live::tick(w.b.path(), &late, t0).unwrap();
    assert_eq!(w.status(id), "queued");
    live::tick(w.b.path(), &late, t0 + 11 * 60).unwrap();
    let sent = late.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "found in the session, not sent again");
    // The other line is the alarm of a send that did not say it left.
    let digests = w.inbox(&desk);
    let digests = digests.iter().filter(|m| m.starts_with("Digest:")).count();
    assert_eq!(digests, 1);
    assert_eq!(w.status(id), "delivered");
    assert_eq!(w.records(id), 1);
}

#[test]
fn a_stuck_coordinator_alerts_once_across_runs() {
    let w = W::new();
    let t0 = rolekit::clock::parse_rfc3339(T0).unwrap() as f64;
    let coordinator = Coordinator {
        id: "c1".into(),
        title: "Coordinator".into(),
        running: false,
        permissions: Some(vec![Permission {
            id: "p1".into(),
            tool: "Bash".into(),
            since: Some(t0),
        }]),
        open_calls: None,
        supervisor: None,
    };
    let mut got = Vec::new();
    for n in 0..8 {
        live::watch_pass(
            w.b.path(),
            Some(std::slice::from_ref(&coordinator)),
            None,
            None,
            t0 + f64::from(n) * 120.0,
            &mut |_, text| {
                got.push(text.to_string());
                true
            },
        )
        .unwrap();
    }
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("permission prompt"), "{got:?}");
}

#[test]
fn a_wait_cycle_through_the_digest_role_still_breaks() {
    let w = W::new();
    let desk = w.hold(ROLE, "alpha");
    w.hold(OTHER, "alpha");
    let asked = w.row("ask", OTHER, "may I?");
    w.b.db()
        .execute(
            "UPDATE messages SET from_role = ?2, door = 'one-way', status = 'delivered' WHERE id = ?1",
            rusqlite::params![asked, ROLE],
        )
        .unwrap();
    let held = w.row("report", ROLE, "widgets are done");
    w.fake().set_running(&desk, true).unwrap();
    let r = w.b.run(&["state", ROLE, "running", "--generation", "1"]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let r = w.b.run_at(&at(1), &["tick"], &[]);
    assert!(r.out.contains("ALARM wait-cycle"), "{} {}", r.out, r.err);
    assert_eq!(w.status(held), "delivered");
}

#[test]
fn a_rotation_leaves_the_digests_rows_to_the_digest() {
    let w = W::new();
    w.hold(ROLE, "alpha");
    let ask = w.row("ask", ROLE, "which widget?");
    w.job("tick", 0);
    let report = w.row("report", ROLE, "widgets are done");
    let r = w.b.run_at(&at(1), &["rotate", "--role", ROLE], &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let next: String =
        w.b.db()
            .query_row(
                "SELECT holder_session_id FROM leases WHERE role_key = ?1 AND state = 'active'",
                [ROLE],
                |r| r.get(0),
            )
            .unwrap();
    let inbox = w.inbox(&next);
    let rows: Vec<&String> = inbox
        .iter()
        .filter(|m| m.starts_with("rolekit row "))
        .collect();
    assert_eq!(rows.len(), 1, "{inbox:?}");
    assert!(
        rows[0].starts_with(&format!("rolekit row {ask} ")),
        "{rows:?}"
    );
    assert_eq!(w.status(report), "queued");
}

#[test]
fn a_closed_blocked_row_is_not_sent_to_a_new_holder() {
    let w = W::new();
    w.hold(ROLE, "alpha");
    let done = w.row("blocked", ROLE, "the widget is stuck");
    let open = w.row("decision", ROLE, "blue or red?");
    w.job("tick", 0);
    let conn = rolekit::ledger::open(w.b.path()).unwrap();
    let config = rolekit::digest::wire::load(w.b.path()).unwrap().unwrap();
    rolekit::digest::store::update(&conn, &config, |engine| {
        let ids: Vec<String> = engine
            .open_items()
            .into_iter()
            .filter(|i| i.1.contains("stuck"))
            .map(|i| i.0)
            .collect();
        engine.close(&ids).map(|_| ())
    })
    .unwrap();
    let next = w.hold(ROLE, "alpha");
    w.deliver(1);
    let inbox = w.inbox(&next);
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(
        inbox[0].starts_with(&format!("rolekit row {open} ")),
        "{inbox:?}"
    );
    assert!(!inbox[0].contains(&format!("row {done} ")));
}

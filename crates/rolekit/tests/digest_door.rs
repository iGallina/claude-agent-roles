//! The `[watch]` door: the plain stop of a coordinator under the digest role is one riding report.
//! And the answers of the digest holder close what they answer.
mod common;
use common::{Box_, T0};
use rolekit::adapters::paseo::{Daemon, ShellDaemon};
use rolekit::digest::watch::{SessionView, Turn};
use rolekit::leases;
use rolekit::runner::{Fake, Runner};
use std::os::unix::fs::PermissionsExt;

const DESK: &str = "owner-desk";
const LEAD: &str = "lead+alpha";
const WORKER: &str = "task-worker+alpha";

fn secs(min: i64) -> i64 {
    rolekit::clock::parse_rfc3339(T0).unwrap() + min * 60
}

struct W {
    b: Box_,
}

impl W {
    fn new() -> W {
        let w = W { b: Box_::sandbox() };
        let mut roster: serde_json::Value =
            serde_json::from_str(include_str!("../../../presets/solo.json")).unwrap();
        let mut lead = roster["roles"]["owner-desk"].clone();
        lead["parent"] = "owner-desk".into();
        lead["area_required"] = true.into();
        roster["roles"]["lead"] = lead;
        std::fs::write(w.b.path().join("roster.json"), roster.to_string()).unwrap();
        std::fs::write(
            w.b.path().join("digest.json"),
            format!(r#"{{"role":"{DESK}"}}"#),
        )
        .unwrap();
        w
    }
    fn fake(&self) -> Fake {
        Fake::persisted(self.b.path()).unwrap()
    }
    fn hold(&self, role: &str) -> String {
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
                scope: "alpha",
            },
            T0,
        )
        .unwrap();
        sid
    }
    fn job(&self, min: i64) -> String {
        let at = rolekit::clock::rfc3339(secs(min));
        let r = self.b.run_at(&at, &["digest", "tick"], &[]);
        assert_eq!(r.code, 0, "{} {}", r.out, r.err);
        r.out
    }
    /// The lead stopped: turn `id`, with `background` pieces of work left.
    fn stop(&self, sid: &str, id: &str, at_min: i64, background: u64) {
        let view = SessionView {
            idle_since: Some(secs(at_min) as f64),
            turn: Some(Turn {
                id: id.into(),
                started: secs(at_min) as f64 - 30.0,
                said: format!("widgets step {id} done"),
            }),
            background,
            permissions: Some(Vec::new()),
            ..SessionView::default()
        };
        self.fake().set_view(sid, view).unwrap();
    }
    /// The lead told the desk something at minute `min`.
    fn message_from_lead(&self, min: i64) {
        self.b
            .db()
            .execute(
                "INSERT INTO messages (idempotency_key, kind, from_role, to_role, scope, generation, status, created_at)
                 VALUES ('older', 'report', ?1, ?2, 'alpha', 1, 'delivered', ?3)",
                rusqlite::params![LEAD, DESK, rolekit::clock::rfc3339(secs(min))],
            )
            .unwrap();
    }
    fn rows(&self) -> Vec<(String, String, String)> {
        let conn = self.b.db();
        let mut st = conn
            .prepare("SELECT kind, from_role, COALESCE(payload_path, '') FROM messages ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

#[test]
fn a_new_role_is_told_of_a_turn_that_started_after_its_lease() {
    let w = W::new();
    w.hold(DESK);
    w.job(0);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t1", 5, 0);
    w.job(5);
    let rows = w.rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
}

#[test]
fn a_new_role_is_not_told_of_a_turn_that_started_before_its_lease() {
    let w = W::new();
    w.hold(DESK);
    w.job(0);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t0", 0, 0);
    w.job(1);
    assert!(w.rows().is_empty(), "{:?}", w.rows());
}

#[test]
fn a_plain_stop_is_one_riding_report() {
    let w = W::new();
    let desk = w.hold(DESK);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    assert!(w.rows().is_empty(), "the first look only records");
    w.stop(&lead, "t1", 1, 0);
    w.job(1);
    w.job(2);
    let rows = w.rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].0.as_str(), rows[0].1.as_str()), ("report", LEAD));
    let text = std::fs::read_to_string(&rows[0].2).unwrap();
    assert!(text.contains("stopped: widgets step t1 done"), "{text}");
    assert!(w.fake().inbox(&desk).is_empty(), "it rides");
    w.job(31);
    assert_eq!(w.fake().inbox(&desk).len(), 1);
}

#[test]
fn a_stop_that_already_told_the_holder_says_nothing_more() {
    let w = W::new();
    w.hold(DESK);
    let lead = w.hold(LEAD);
    w.b.db()
        .execute(
            "UPDATE leases SET reply_to_role = ?1 WHERE role_key = ?2",
            [DESK, LEAD],
        )
        .unwrap();
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    let payload = w.b.path().join("r.md");
    std::fs::write(&payload, "done").unwrap();
    let r = w.b.run_at(
        &rolekit::clock::rfc3339(secs(1) - 10),
        &[
            "report",
            "--status",
            "DONE",
            "--payload",
            payload.to_str().unwrap(),
        ],
        &[("ROLEKIT_SESSION", &lead)],
    );
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    w.stop(&lead, "t1", 1, 0);
    w.job(1);
    assert_eq!(w.rows().len(), 1, "{:?}", w.rows());
}

#[test]
fn a_stop_with_background_work_waits_for_its_end() {
    let w = W::new();
    w.hold(DESK);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    w.stop(&lead, "t1", 1, 2);
    w.job(1);
    w.job(10);
    assert!(w.rows().is_empty(), "still working in the background");
    w.stop(&lead, "t1", 1, 0);
    w.job(11);
    w.job(14);
    assert!(w.rows().is_empty(), "not 5 minutes yet");
    w.job(16);
    assert_eq!(w.rows().len(), 1, "{:?}", w.rows());
}

#[test]
fn a_new_holder_above_and_a_prompt_with_no_turn_keep_the_held_line() {
    let w = W::new();
    w.hold(DESK);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    w.stop(&lead, "t1", 1, 1);
    w.job(1);
    w.hold(DESK);
    // A blocked or cancelled prompt ends no turn: the turn id stays.
    w.stop(&lead, "t1", 3, 0);
    w.job(3);
    w.job(9);
    let rows = w.rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let text = std::fs::read_to_string(&rows[0].2).unwrap();
    assert!(text.contains("step t1"), "{text}");
}

#[test]
fn a_worker_stop_is_not_the_doors() {
    let w = W::new();
    w.hold(DESK);
    let worker = w.hold(WORKER);
    w.stop(&worker, "t0", 0, 0);
    w.job(0);
    w.stop(&worker, "t1", 1, 0);
    w.job(1);
    assert!(w.rows().is_empty());
}

/// The lead asks, the job sends the ask to the desk, and the desk can answer it.
fn asked(w: &W, desk: &str, task: Option<&str>) -> i64 {
    let payload = w.b.path().join("q.md");
    std::fs::write(&payload, "which widget?").unwrap();
    let conn = w.b.db();
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, payload_path, task, created_at)
         VALUES ('ask', ?1, ?2, 'alpha', 1, 'queued', ?3, ?4, ?5)",
        rusqlite::params![LEAD, DESK, payload.display().to_string(), task, T0],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    w.job(0);
    assert_eq!(w.fake().inbox(desk).len(), 1);
    id
}

fn answer(w: &W, session: &str, id: i64, more: &[&str]) -> common::Run {
    let payload = w.b.path().join("a.md");
    std::fs::write(&payload, "the blue one").unwrap();
    let id = id.to_string();
    let mut args = vec![
        "answer",
        "--id",
        &id,
        "--payload",
        payload.to_str().unwrap(),
    ];
    args.extend(more);
    w.b.run_at(
        &rolekit::clock::rfc3339(secs(1)),
        &args,
        &[("ROLEKIT_SESSION", session)],
    )
}

/// `(item id, closed)` of the digest state.
fn items(w: &W) -> Vec<(String, bool)> {
    let json: String =
        w.b.db()
            .query_row("SELECT json FROM digest_state", [], |r| r.get(0))
            .unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap().to_string(),
                i["closed"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn an_answer_closes_the_item_of_its_ask_unless_told_to_keep_it() {
    for (task, more, closed) in [
        (None, &[][..], true),
        (Some("widgets#7"), &[][..], true),
        (None, &["--keep-open"][..], false),
    ] {
        let w = W::new();
        let desk = w.hold(DESK);
        w.hold(LEAD);
        let id = asked(&w, &desk, task);
        let r = answer(&w, &desk, id, more);
        assert_eq!(r.code, 0, "{} {}", r.out, r.err);
        assert_eq!(items(&w)[0].1, closed, "{task:?} {more:?}");
    }
}

#[test]
fn closes_names_other_items_and_an_unknown_id_refuses_the_answer() {
    let w = W::new();
    let desk = w.hold(DESK);
    w.hold(LEAD);
    let id = asked(&w, &desk, None);
    let item = items(&w)[0].0.clone();
    let r = answer(&w, &desk, id, &["--keep-open", "--closes", "c-nothing"]);
    assert_eq!(r.code, 2, "{} {}", r.out, r.err);
    let n: i64 =
        w.b.db()
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE kind = 'answer'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(n, 0, "no answer left");
    let r = answer(&w, &desk, id, &["--keep-open", "--closes", &item]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(items(&w)[0].1);
}

#[test]
fn only_the_digest_holder_closes() {
    let w = W::new();
    w.hold(DESK);
    let lead = w.hold(LEAD);
    let worker = w.hold(WORKER);
    let conn = w.b.db();
    let payload = w.b.path().join("q.md");
    std::fs::write(&payload, "which widget?").unwrap();
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, payload_path, created_at)
         VALUES ('ask', ?1, ?2, 'alpha', 1, 'delivered', ?3, ?4)",
        rusqlite::params![WORKER, LEAD, payload.display().to_string(), T0],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    drop(worker);
    let r = answer(&w, &lead, id, &["--closes", "c-anything"]);
    assert_eq!(r.code, 2, "{} {}", r.out, r.err);
    assert!(r.err.contains("digest"), "{}", r.err);
}

/// A lead with an order from the desk, idle, that never reported.
#[test]
fn a_stall_on_an_order_is_told_once_and_by_the_stall_rule() {
    let w = W::new();
    let desk = w.hold(DESK);
    let lead = w.hold(LEAD);
    w.b.db()
        .execute(
            "UPDATE leases SET reply_to_role = ?1 WHERE role_key = ?2",
            [DESK, LEAD],
        )
        .unwrap();
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    let payload = w.b.path().join("o.md");
    std::fs::write(&payload, "build the widget").unwrap();
    let r = w.b.run(&[
        "send",
        "--to-role",
        LEAD,
        "--payload",
        payload.to_str().unwrap(),
    ]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    w.b.db()
        .execute("UPDATE messages SET kind = 'delegate', scope = 'alpha'", [])
        .unwrap();
    assert_eq!(w.b.run(&["deliver"]).code, 0);
    w.stop(&lead, "t1", 1, 0);
    w.job(1);
    let generation = "1";
    let r = w.b.run_at(
        &rolekit::clock::rfc3339(secs(1)),
        &["state", LEAD, "idle", "--generation", generation],
        &[],
    );
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let r =
        w.b.run_at(&rolekit::clock::rfc3339(secs(2)), &["tick"], &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let kinds: Vec<String> = w.rows().into_iter().map(|r| r.0).collect();
    assert_eq!(
        kinds,
        ["delegate", "stopped-no-report"],
        "{:?}",
        w.fake().inbox(&desk)
    );
}

#[test]
fn a_usage_limit_stop_is_not_told() {
    let w = W::new();
    w.hold(DESK);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    let view = SessionView {
        turn: Some(Turn {
            id: "t1".into(),
            started: secs(1) as f64,
            said: "half way".into(),
        }),
        records: Some(vec![rolekit::digest::watch::Record::LimitStop]),
        ..SessionView::default()
    };
    w.fake().set_view(&lead, view).unwrap();
    w.job(1);
    assert!(w.rows().is_empty());
}

#[test]
fn a_turn_longer_than_the_transcript_tail_keeps_its_stop() {
    let w = W::new();
    w.hold(DESK);
    let lead = w.hold(LEAD);
    w.stop(&lead, "t0", 0, 0);
    w.job(0);
    w.message_from_lead(1);
    let view = long_turn(secs(10), secs(20));
    w.fake().set_view(&lead, view).unwrap();
    w.job(21);
    let rows = w.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");
    let text = std::fs::read_to_string(&rows[1].2).unwrap();
    assert!(text.contains("stopped: which colour?"), "{text}");
}

/// What the `paseo` adapter reads of one turn whose work passes 1 MB.
fn long_turn(asked: i64, stopped: i64) -> SessionView {
    let at = |s: i64| rolekit::clock::rfc3339(s);
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join(".paseo/agents/work-repo");
    std::fs::create_dir_all(&agents).unwrap();
    let record = serde_json::json!({"title": "Lead", "cwd": "/work/repo", "lastStatus": "idle",
        "persistence": {"sessionId": "t1"}});
    std::fs::write(agents.join("s1.json"), record.to_string()).unwrap();
    let projects = home.path().join(".claude/projects/-work-repo");
    std::fs::create_dir_all(&projects).unwrap();
    let mut lines = vec![
        serde_json::json!({"type": "user", "uuid": "u1", "timestamp": at(asked),
        "message": {"content": "ship the widget"}}),
    ];
    for i in 0..300 {
        lines.push(serde_json::json!({"type": "assistant", "uuid": format!("a{i}"),
            "timestamp": at(asked + 1), "message": {"content": [{"type": "text", "text": "x".repeat(5000)}]}}));
    }
    lines.push(
        serde_json::json!({"type": "assistant", "uuid": "last", "timestamp": at(stopped),
        "message": {"content": [{"type": "text", "text": "which colour?"}]}}),
    );
    let body: Vec<String> = lines.iter().map(ToString::to_string).collect();
    std::fs::write(projects.join("t1.jsonl"), body.join("\n")).unwrap();
    let paseo = home.path().join("paseo");
    std::fs::write(&paseo, "#!/bin/sh\necho '[]'\n").unwrap();
    std::fs::set_permissions(&paseo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let daemon = ShellDaemon::new(&paseo.display().to_string()).with_user_home(home.path());
    daemon.view("s1").unwrap().unwrap()
}

/// The install check of the runbook: an operator row is due at once, so one tick delivers it.
#[test]
fn an_operator_row_to_the_role_is_delivered_by_one_tick() {
    let w = W::new();
    let desk = w.hold(DESK);
    let check = w.b.path().join("check.md");
    std::fs::write(&check, "install check, no action").unwrap();
    let sent = w.b.run(&[
        "send",
        "--to-role",
        DESK,
        "--payload",
        check.to_str().unwrap(),
    ]);
    assert_eq!(sent.code, 0, "{} {}", sent.out, sent.err);
    w.job(0);
    let status: String =
        w.b.db()
            .query_row("SELECT status FROM messages", [], |r| r.get(0))
            .unwrap();
    assert_eq!(status, "delivered");
    assert_eq!(w.fake().inbox(&desk).len(), 1);
}

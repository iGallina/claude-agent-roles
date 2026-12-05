//! Phase 5 acceptance tests: Owner Desk advisor, typed executor, chat path, audit,
//! client boundary, owner view, shadow mode, and Drill 1 (`rolekit drill desk-flood`).
//! Covers SPEC DSK-15..DSK-31, DSK-33, DSK-35..DSK-38, DSK-40.

use crate::mod_c::{DEFAULT_NOW, Sandbox};
use rolekit::desk_executor::{
    self, advisor,
    boundary::{Scope, ScopedStore},
    chat,
    view::{Kind, Row},
};
use rusqlite::{Connection, params};

fn database(s: &Sandbox) -> Connection {
    rolekit::ledger::open(s.home()).unwrap()
}

fn core_item(db: &Connection, scope: &str, key: &str, title: &str) {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS desk_items (
        key TEXT PRIMARY KEY, scope TEXT NOT NULL, dedupe_key TEXT NOT NULL,
        state TEXT NOT NULL, data TEXT NOT NULL
    )",
    )
    .unwrap();
    // A full `desk_items` row: each desk command loads every row (F-90 marks the view as seen).
    let body = serde_json::json!({
        "key": key, "scope": scope, "project": "proj-a", "kind": "decision", "state": "admitted",
        "title": title, "description": title, "created_at": 0, "updated_at": 0,
        "filter_evidence": "owner-only", "filter_ref": "deploy", "queued": false,
        "waiters": ["researcher+waiter"],
        "options": [{"label": "Approve", "effect": "deploy", "undo": null}], "recommended": 0,
        "door": "one-way", "priority": null, "due_at": null, "latest_safe_answer_at": null,
        "assignee": "cos", "reporter": "operator", "labels": [], "notes": "", "est_minutes": null,
        "links": [], "dedupe_key": key, "origin_order_id": "ord-1", "source_revision": "rev-1",
        "reached_owner_at": null, "closed_at": null, "closed_by_owner": false, "outcome": null,
        "owner_override": false, "expires_at": null, "money": false, "lookup_ran": false
    });
    db.execute(
        "INSERT INTO desk_items VALUES (?1,?2,?1,'Admitted',?3)",
        params![key, scope, body.to_string()],
    )
    .unwrap();
}

fn job(s: &Sandbox) -> Connection {
    let mut db = database(s);
    db.execute(
        "INSERT INTO desk_jobs (scope,key,project,decision_class) VALUES ('default','DESK-1','proj-a','job-pause')",
        [],
    ).unwrap();
    desk_executor::set_source(&db, "default", "DESK-1", "rev-1", "v1").unwrap();
    chat::add_waiter(&db, "default", "DESK-1", "researcher+waiter").unwrap();
    for item in 1..=20 {
        advisor::record_item(
            &mut db,
            "default",
            "proj-a",
            "job-pause",
            &format!("OLD-{item}"),
            true,
        )
        .unwrap();
    }
    advisor::approve(&mut db, "default", "proj-a", "job-pause").unwrap();
    db
}

fn execute(s: &Sandbox, id: &str, revision: &str, policy: &str) -> crate::mod_c::Run {
    s.run(&[
        "desk",
        "exec",
        "--template",
        "job-pause",
        "--key",
        "DESK-1",
        "--idempotency-key",
        id,
        "--source-rev",
        revision,
        "--policy-version",
        policy,
    ])
}

fn bind(db: &Connection, scope: &str, number: u64) -> String {
    let id = rolekit::runner::fake_id(number);
    rolekit::leases::bind(
        db,
        &rolekit::leases::Bind {
            role_key: "researcher+waiter",
            session_id: &id,
            spawned_by_role: None,
            reply_to_role: None,
            scope,
        },
        DEFAULT_NOW,
    )
    .unwrap();
    id
}

fn row(s: &Sandbox, scope: &str, key: &str, kind: Kind, title: &str, due: i64, created: i64) {
    let store = ScopedStore::open(s.home(), Scope::new(scope).unwrap()).unwrap();
    store
        .save_row(&Row {
            key: key.into(),
            kind,
            title: title.into(),
            description: title.into(),
            latest_safe_answer_at: Some(due),
            created_at: created,
            est_minutes: None,
            owner_visible: true,
            priority: None,
        })
        .unwrap();
}

fn json(run: &crate::mod_c::Run) -> serde_json::Value {
    run.assert_ok("Desk JSON");
    serde_json::from_str(&run.out).unwrap()
}

fn ledger_message(
    db: &Connection,
    kind: &str,
    from: &str,
    to: Option<&str>,
    at: &str,
    parent: Option<i64>,
) -> i64 {
    db.execute(
        "INSERT INTO messages (kind,from_role,to_role,scope,generation,status,created_at,parent_id)
         VALUES (?1,?2,?3,'default',1,'closed',?4,?5)",
        params![kind, from, to, at, parent],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn event(db: &Connection, scope: &str, kind: &str) {
    db.execute(
        "INSERT INTO events(scope,kind,subject,created_at) VALUES (?1,?2,'desk','2026-01-23T12:00:00Z')",
        params![scope, kind],
    ).unwrap();
}

#[test]
fn dsk_15_advisor_slice_stays_shadow_until_20_at_95_percent() {
    // SPEC DSK-15 / plans/phase-5-desk-adapter.md: drill desk-flood step 8.
    // After 19 agreeing items the slice stays `shadow`; after the 20th (>= 95%), it qualifies.
    let s = Sandbox::new();
    s.init_sandbox();
    // F-93: an observation names a real desk item of the scope.
    let db = database(&s);
    for i in 1..=20 {
        core_item(&db, "default", &format!("DESK-{i}"), "Agreeing item");
    }

    for i in 1..=19 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:deploy",
            "--item",
            &format!("DESK-{i}"),
            "--agreed",
        ])
        .assert_ok("DSK-15: record agreeing shadow item");
    }
    let st19 = s.run(&["desk", "advisor", "status", "--slice", "proj-a:deploy"]);
    st19.assert_ok("DSK-15: status at 19");
    assert!(
        st19.out.contains("shadow"),
        "DSK-15: slice must stay shadow at 19 items:\n{}",
        st19.out
    );

    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:deploy",
        "--item",
        "DESK-20",
        "--agreed",
    ])
    .assert_ok("DSK-15: record 20th agreeing item");
    let st20 = s.run(&["desk", "advisor", "status", "--slice", "proj-a:deploy"]);
    st20.assert_ok("DSK-15: status at 20");
    assert!(
        st20.out.contains("eligible")
            || st20.out.contains("qualified")
            || st20.out.contains("active"),
        "DSK-15: slice must qualify after 20 items at >=95% agreement:\n{}",
        st20.out
    );
}

#[test]
fn dsk_16_advisor_slice_demotes_on_over_5_pct_or_2_consecutive_overrides() {
    // SPEC DSK-16 / plans/phase-5-desk-adapter.md: drill desk-flood step 8.
    // Returns to shadow on 2 consecutive overrides, OR > 5% overrides (e.g. 2 non-consecutive in last 20).
    let s = Sandbox::new();
    s.init_sandbox();
    // F-93: an observation names a real desk item of the scope.
    let db = database(&s);
    for p in ["A", "B"] {
        for i in 1..=30 {
            core_item(&db, "default", &format!("{p}-{i}"), "Slice item");
        }
    }

    // Slice A: qualify, then 2 consecutive overrides -> shadow.
    for i in 1..=20 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:class-a",
            "--item",
            &format!("A-{i}"),
            "--agreed",
        ])
        .assert_ok("DSK-16: qualify slice A");
    }
    s.run(&["desk", "advisor", "promote", "--slice", "proj-a:class-a"])
        .assert_ok("DSK-16: promote slice A");
    for i in 21..=22 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:class-a",
            "--item",
            &format!("A-{i}"),
            "--override",
        ])
        .assert_ok("DSK-16: consecutive override");
    }
    let st_a = s.run(&["desk", "advisor", "status", "--slice", "proj-a:class-a"]);
    st_a.assert_ok("DSK-16: status slice A");
    assert!(
        st_a.out.contains("shadow"),
        "DSK-16: 2 consecutive overrides must demote slice A to shadow:\n{}",
        st_a.out
    );

    // Slice B: qualify, then 2 non-consecutive overrides in last 20 (> 5%) -> shadow.
    for i in 1..=20 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--slice",
            "proj-a:class-b",
            "--item",
            &format!("B-{i}"),
            "--agreed",
        ])
        .assert_ok("DSK-16: qualify slice B");
    }
    s.run(&["desk", "advisor", "promote", "--slice", "proj-a:class-b"])
        .assert_ok("DSK-16: promote slice B");
    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:class-b",
        "--item",
        "B-21",
        "--override",
    ])
    .assert_ok("DSK-16: first override on B");
    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:class-b",
        "--item",
        "B-22",
        "--agreed",
    ])
    .assert_ok("DSK-16: agreeing between overrides on B");
    s.run(&[
        "desk",
        "advisor",
        "record",
        "--slice",
        "proj-a:class-b",
        "--item",
        "B-23",
        "--override",
    ])
    .assert_ok("DSK-16: second non-consecutive override on B");

    let st_b = s.run(&["desk", "advisor", "status", "--slice", "proj-a:class-b"]);
    st_b.assert_ok("DSK-16: status slice B");
    assert!(
        st_b.out.contains("shadow"),
        "DSK-16: >5% overrides in last 20 must demote slice B to shadow:\n{}",
        st_b.out
    );
}

#[test]
fn dsk_17_advisor_tighten_applies_now_widen_waits_for_owner() {
    // SPEC DSK-17 / plans/phase-5-desk-adapter.md: advisor::tighten_now_widen_waits.
    // Rule sending more items to owner applies immediately; rule sending fewer waits for owner approval.
    let s = Sandbox::new();
    s.init_sandbox();

    let tighten = s.run(&[
        "desk",
        "advisor",
        "rule",
        "--slice",
        "proj-a:deploy",
        "--direction",
        "tighten",
    ]);
    tighten.assert_ok("DSK-17: tighten rule must apply immediately");
    assert!(
        !tighten.out.contains("WAIT"),
        "DSK-17: tighten must not wait:\n{}",
        tighten.out
    );

    let widen = s.run(&[
        "desk",
        "advisor",
        "rule",
        "--slice",
        "proj-a:deploy",
        "--direction",
        "widen",
    ]);
    assert!(
        widen.out.contains("WAIT") || widen.code == 2,
        "DSK-17: widen rule must wait for owner approval:\n{}",
        widen.combined()
    );
}

#[test]
fn dsk_18_advisor_ignores_model_reported_confidence() {
    // SPEC DSK-18 / plans/phase-5-desk-adapter.md: advisor::model_confidence_ignored.
    // Model-reported confidence must not promote a slice or gate execution.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&[
        "desk",
        "advisor",
        "promote",
        "--slice",
        "proj-a:deploy",
        "--confidence",
        "0.99",
    ]);
    r.assert_refused(
        "DSK-18",
        "DSK-18: model confidence must not satisfy promotion gate",
    );
}

mod plan_undo_from_template_only {
    use super::*;
    pub mod advisor {
        use super::*;
        #[test]
        fn undo_from_template_only() {
            // SPEC DSK-19 / plans/phase-5-desk-adapter.md: advisor::undo_from_template_only.
            // Advisor cannot supply its own undo command; undo comes only from the registered action template.
            let s = Sandbox::new();
            s.init_sandbox();

            let r = s.run(&[
                "desk",
                "exec",
                "--template",
                "job-pause",
                "--idempotency-key",
                "idem-19",
                "--undo",
                "custom-advisor-undo",
            ]);
            r.assert_refused("DSK-19", "DSK-19: advisor-supplied undo must exit 2");
        }
    }
}

#[test]
fn dsk_20_executor_requires_registered_template_and_idempotency_key() {
    // SPEC DSK-20 / plans/phase-5-desk-adapter.md: executor::template_only_with_idempotency.
    // Only a registered action template may execute; each execution requires an idempotency_key.
    let s = Sandbox::new();
    s.init_sandbox();

    let unreg = s.run(&[
        "desk",
        "exec",
        "--template",
        "arbitrary-shell-command",
        "--idempotency-key",
        "idem-20a",
    ]);
    unreg.assert_refused("DSK-20", "DSK-20: unregistered action template must exit 2");

    let no_idem = s.run(&["desk", "exec", "--template", "job-pause"]);
    no_idem.assert_refused(
        "DSK-20",
        "DSK-20: execution without idempotency_key must exit 2",
    );
}

#[test]
fn dsk_21_executor_refuses_stale_revision_or_policy_version() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = job(&s);
    for (revision, policy) in [("old", "v1"), ("rev-1", "old")] {
        let result = execute(&s, "stale", revision, policy);
        result.assert_refused("DSK-21", "stale source or policy");
        assert!(result.err.contains("stale"));
    }
    let count: i64 = db
        .query_row("SELECT count(*) FROM desk_execution", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
    execute(&s, "fresh", "rev-1", "v1").assert_ok("current revision and policy");
}

#[test]
fn dsk_22_executor_reserves_cost_and_undo_atomically() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = job(&s);
    db.execute_batch("CREATE TRIGGER fault BEFORE UPDATE ON desk_jobs BEGIN SELECT RAISE(ABORT,'test fault'); END;").unwrap();
    let fault = execute(&s, "fault", "rev-1", "v1");
    assert_ne!(fault.code, 0);
    assert!(fault.err.contains("test fault"), "{}", fault.combined());
    assert_ne!(
        s.run(&["desk", "exec", "inspect", "--idempotency-key", "fault"])
            .code,
        0
    );
    assert_eq!(
        db.query_row("SELECT paused FROM desk_jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    db.execute_batch("DROP TRIGGER fault").unwrap();
    execute(&s, "fault", "rev-1", "v1").assert_ok("retry after atomic rollback");
    assert_eq!(
        db.query_row(
            "SELECT cost FROM desk_execution WHERE idempotency_key='fault'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn dsk_23_override_runs_and_verifies_inverse_before_notifying_waiters() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = job(&s);
    execute(&s, "override", "rev-1", "v1").assert_ok("apply registered action");
    assert_eq!(
        db.query_row("SELECT paused FROM desk_jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let ov = s.run(&[
        "desk",
        "override",
        "--idempotency-key",
        "override",
        "--answer",
        "reject",
    ]);
    ov.assert_ok("override with verified inverse");
    assert!(ov.out.contains("inverse_verified"));
    assert_eq!(
        db.query_row("SELECT paused FROM desk_jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        chat::pending_answers(&db, "default", "researcher+waiter").unwrap()[0].body,
        "reject"
    );
}

#[test]
fn dsk_24_failed_inverse_freezes_dependents_and_opens_one_recovery_item() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = job(&s);
    desk_executor::add_dependency(&db, "default", "DESK-1", "DESK-2").unwrap();
    execute(&s, "failed-inverse", "rev-1", "v1").assert_ok("apply registered action");
    db.execute("DELETE FROM desk_jobs", []).unwrap();
    for _ in 0..2 {
        s.run(&[
            "desk",
            "override",
            "--idempotency-key",
            "failed-inverse",
            "--answer",
            "reject",
        ])
        .assert_refused("DSK-24", "inverse cannot be verified");
    }
    assert!(desk_executor::is_frozen(&db, "default", "DESK-2").unwrap());
    assert!(
        chat::pending_answers(&db, "default", "researcher+waiter")
            .unwrap()
            .is_empty()
    );
    let visible = json(&s.run(&["desk", "view", "--json"]));
    let recovery: Vec<_> = visible["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["key"] == "RECOVERY-DESK-1")
        .collect();
    assert_eq!(recovery.len(), 1);
}

#[test]
fn dsk_25_advisor_execution_disabled_unless_gate_enforced() {
    let mut s = Sandbox::new();
    s.init_sandbox();
    job(&s);
    s.set_runner("cli");
    let result = execute(&s, "nonenforced", "rev-1", "v1");
    result.assert_refused("DSK-25", "real adapter declaration disables execution");
    assert!(result.err.contains("DSK-25"));
}

#[test]
fn dsk_26_chat_path_converts_or_refuses_outside_owner_question() {
    // SPEC DSK-26 / plans/phase-5-desk-adapter.md: drill desk-flood step 6.
    // End-of-turn check detects an owner-directed question outside the desk and converts or refuses it.
    let s = Sandbox::new();
    s.init_sandbox();

    let turn = s.write_file(
        "turn-end.txt",
        "Should we ship the release to production tonight? Please reply yes or no.\n",
    );
    let r = s.run(&[
        "desk",
        "check-turn",
        "--scope",
        "client-a",
        "--payload",
        turn.to_str().unwrap(),
    ]);
    assert!(
        r.code == 2 || r.out.contains("DESK-"),
        "DSK-26: outside owner question must be converted to a DESK-* item or refused (exit 2):\n{}",
        r.combined()
    );
}

#[test]
fn dsk_27_session_answer_binds_and_reaches_each_waiter_once_across_rotation() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = database(&s);
    core_item(&db, "default", "DESK-1", "Question");
    core_item(&db, "default", "DESK-2", "Second question");
    let old = bind(&db, "default", 1);
    // F-09: the relayed session is a real leased id (an empty flag value is a usage error).
    let answer = |key: &'static str, holder: &str| {
        s.run(&[
            "desk",
            "answer",
            "--key",
            key,
            "--choice",
            "0",
            "--from-session",
            holder,
        ])
    };
    answer("DESK-1", &old).assert_ok("owner answers the first open item");
    answer("DESK-2", &old).assert_ok("owner answers the second open item");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM desk_items WHERE state='Closed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    rolekit::leases::retire(&db, "researcher+waiter", DEFAULT_NOW).unwrap();
    let current = bind(&db, "default", 2);
    s.run_as(&old, &["desk", "inbox"])
        .assert_refused("LSE-3", "retired holder");
    let inbox = json(&s.run_as(&current, &["desk", "inbox"]));
    assert_eq!(inbox.as_array().unwrap().len(), 2, "{inbox}");
    assert_eq!(inbox[0]["body"], "0");
    for key in ["DESK-1", "DESK-2"] {
        s.run_as(
            &current,
            &["desk", "inbox", "--ack", key, "--revision", "0"],
        )
        .assert_ok("acknowledge receipt");
    }
    answer("DESK-1", &current).assert_ok("replay owner answer");
    assert!(
        json(&s.run_as(&current, &["desk", "inbox"]))
            .as_array()
            .unwrap()
            .is_empty()
    );
}

mod plan_parent_answer_logged {
    use super::*;
    pub mod desk {
        use super::*;
        #[test]
        fn parent_answer_logged() {
            let s = Sandbox::new();
            s.init_sandbox();
            let db = database(&s);
            event(&db, "default", "refused");
            event(&db, "default", "cap_hit");
            let ask = ledger_message(
                &db,
                "ask",
                "researcher+waiter",
                Some("chief-of-staff"),
                DEFAULT_NOW,
                None,
            );
            ledger_message(
                &db,
                "answer",
                "chief-of-staff",
                Some("researcher+waiter"),
                DEFAULT_NOW,
                Some(ask),
            );
            let events = json(&s.run(&["desk", "events", "--json"]));
            let kinds: Vec<_> = events
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["kind"].as_str().unwrap())
                .collect();
            assert_eq!(kinds, ["refused", "cap_hit", "parent_answered"]);
            assert_eq!(json(&s.run(&["desk", "events", "--json"])), events);
        }
    }
}

#[test]
fn dsk_29_desk_audit_sample_returns_weekly_sample() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = database(&s);
    event(&db, "default", "refused");
    event(&db, "client-a", "cap_hit");
    let sample = json(&s.run(&["desk", "audit-sample", "--json"]));
    assert_eq!(sample.as_array().unwrap().len(), 1);
    assert_eq!(sample[0]["kind"], "refused");
    assert_eq!(json(&s.run(&["desk", "audit-sample", "--json"])), sample);
}

#[test]
fn dsk_30_under_escalation_rate_drop_raises_one_alarm() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = database(&s);
    let role = "researcher+waiter";
    for _ in 0..10 {
        ledger_message(&db, "escalate", role, None, "2026-01-17T12:00:00Z", None);
        ledger_message(&db, "ask", role, None, "2026-01-29T12:00:00Z", None);
    }
    let cmd = ["desk", "audit-escalation", "--role", role];
    let first = s.run(&cmd);
    first.assert_ok("under-escalation run");
    assert_eq!(
        first
            .out
            .lines()
            .filter(|line| line.starts_with("ALARM"))
            .count(),
        1
    );
    assert!(s.run(&cmd).out.is_empty());
}

mod plan_client_text_in_scope_storage {
    use super::*;
    pub mod desk {
        use super::*;
        #[test]
        fn client_text_in_scope_storage() {
            let s = Sandbox::new();
            s.init_sandbox();
            row(
                &s,
                "client-a",
                "ALPHA",
                Kind::Decision,
                "SENTINEL_CLIENT_A_ONLY_TEXT",
                0,
                0,
            );
            let db = database(&s);
            let stored: String = db
                .query_row(
                    "SELECT title || description FROM desk_view_row WHERE scope='client-a'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!stored.contains("SENTINEL_CLIENT_A_ONLY_TEXT"));
            let own = s.run(&["desk", "view", "--scope", "client-a"]);
            own.assert_ok("operator view");
            assert!(own.out.contains("SENTINEL_CLIENT_A_ONLY_TEXT"));
            let reader = bind(&db, "client-b", 1);
            let cross = s.run_as(&reader, &["desk", "view", "--scope", "client-a"]);
            cross.assert_refused("DSK-31", "cross-scope read");
            assert!(!cross.combined().contains("SENTINEL_CLIENT_A_ONLY_TEXT"));
        }
    }
}

#[test]
fn dsk_33_client_b_reader_sees_zero_client_a_text_in_views_and_desk_md() {
    let s = Sandbox::new();
    s.init_sandbox();
    let db = database(&s);
    core_item(&db, "client-a", "ALPHA", "Alpha private fixture");
    core_item(&db, "client-b", "BETA", "Beta visible fixture");
    let reader = bind(&db, "client-b", 1);
    let view = s.run_as(&reader, &["desk", "view", "--json"]);
    view.assert_ok("client-b reader");
    assert!(view.out.contains("Beta visible fixture"));
    assert!(!view.out.contains("Alpha private fixture"));
    let rendered = s.run_as(&reader, &["desk", "render"]);
    rendered.assert_ok("render own scope");
    let markdown = std::fs::read_to_string(rendered.out.trim()).unwrap();
    assert!(markdown.contains("Beta visible fixture"));
    assert!(!markdown.contains("Alpha private fixture"));
}

#[test]
fn dsk_35_owner_view_sorts_reserves_oldest_and_packs_hands() {
    let s = Sandbox::new();
    s.init_sandbox();
    row(&s, "default", "Oldest", Kind::Decision, "Oldest", 999, 0);
    for index in 1..=10 {
        row(
            &s,
            "default",
            &format!("Decision{index}"),
            Kind::Decision,
            "Decision",
            index,
            index,
        );
    }
    row(&s, "default", "Pairing", Kind::Hands, "Pairing", 5, 1);
    row(&s, "default", "Keychain", Kind::Hands, "Keychain", 6, 2);
    let view = json(&s.run(&["desk", "view", "--json"]));
    let decisions = view["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 9);
    assert_eq!(decisions[0]["key"], "Decision1");
    assert_eq!(decisions[8]["key"], "Oldest");
    assert_eq!(view["hands_box"].as_array().unwrap().len(), 2);
}

#[test]
fn dsk_36_owner_delivery_batches_twice_daily_respecting_quiet_hours() {
    let s = Sandbox::new();
    s.init_sandbox();
    s.write_file("roster.json", r#"{"roles":{"cos":{"kind":"perennial","may_spawn":[],"provider":"p"}},"provider_model_map":{"p":{"options":[]}},"desk":{"owner_role":"cos","delivery":{"batch_minutes":[540,900],"quiet_hours":[1200,480],"utc_offset_minutes":0}}}"#);
    row(&s, "default", "Decision", Kind::Decision, "Decision", 0, 0);
    let check = |time| s.run(&["desk", "deliver", "--now", time]);
    let quiet = check("2026-01-31T03:00:00Z");
    quiet.assert_ok("quiet hours");
    assert_eq!(quiet.out.trim(), "delivered 0");
    assert_eq!(
        json(&check("2026-01-31T09:00:00Z"))["decisions"][0]["key"],
        "Decision"
    );
    assert_eq!(check("2026-01-31T10:00:00Z").out.trim(), "delivered 0");
    assert_eq!(
        json(&check("2026-01-31T15:00:00Z"))["decisions"][0]["key"],
        "Decision"
    );
    assert_eq!(check("2026-01-31T16:00:00Z").out.trim(), "delivered 0");
}

mod plan_one_query_two_views {
    use super::*;
    pub mod desk {
        use super::*;
        #[test]
        fn one_query_two_views() {
            let s = Sandbox::new();
            s.init_sandbox();
            row(
                &s,
                "default",
                "Earlier",
                Kind::Decision,
                "Earlier item",
                1,
                2,
            );
            row(&s, "default", "Later", Kind::Decision, "Later item", 2, 1);
            let ui = json(&s.run(&["desk", "view", "--json"]));
            let md = s.run(&["desk", "render"]);
            md.assert_ok("scoped Markdown");
            let body = std::fs::read_to_string(md.out.trim()).unwrap();
            let decisions = ui["decisions"].as_array().unwrap();
            assert_eq!(decisions.len(), 2);
            let first = body.find(decisions[0]["key"].as_str().unwrap()).unwrap();
            let second = body.find(decisions[1]["key"].as_str().unwrap()).unwrap();
            assert!(first < second);
        }
    }
}

mod plan_mootness_closes_and_informs {
    use super::*;
    pub mod desk {
        use super::*;
        #[test]
        fn mootness_closes_and_informs() {
            let s = Sandbox::new();
            s.init_sandbox();
            let db = job(&s);
            core_item(&db, "default", "DESK-1", "Mootness target");
            let probe = ["desk", "probe-moot", "--key", "DESK-1"];
            s.run(&probe)
                .assert_refused("DSK-38", "source still unresolved");
            s.run(&["desk", "resolve", "--key", "DESK-1"])
                .assert_ok("a rolekit command resolves the source");
            s.run(&probe).assert_ok("close resolved source");
            assert!(
                json(&s.run(&["desk", "view", "--json"]))["decisions"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                chat::pending_answers(&db, "default", "researcher+waiter").unwrap()[0].body,
                "moot"
            );
        }
    }
}

#[test]
fn dsk_40_shadow_mode_cursor_count_match_and_rollback() {
    // SPEC DSK-40 / plans/phase-5-desk-adapter.md: desk::shadow_cursor_and_rollback & exit test 2.
    // Shadow mode tracks a cursor beside the legacy list; retirement refused on count mismatch,
    // allowed on match; rollback restores the legacy cursor.
    let s = Sandbox::new();
    s.init_sandbox();

    let legacy = s.write_file("legacy-decisions.json", r#"{"items":["L-1","L-2"]}"#);
    s.run(&[
        "desk",
        "shadow",
        "sync",
        "--legacy",
        legacy.to_str().unwrap(),
    ])
    .assert_ok("DSK-40: shadow sync with cursor");

    // Counts mismatch (desk has 0, legacy has 2) -> retire legacy must exit 2.
    let retire_bad = s.run(&[
        "desk",
        "shadow",
        "retire-legacy",
        "--legacy",
        legacy.to_str().unwrap(),
    ]);
    retire_bad.assert_refused(
        "DSK-40",
        "DSK-40: cannot retire legacy list while shadow counts differ",
    );

    let mut s = s;
    let path = legacy.to_str().unwrap();
    let sync = ["desk", "shadow", "sync", "--legacy", path];
    let retire = ["desk", "shadow", "retire-legacy", "--legacy", path];
    s.write_file("legacy-decisions.json", r#"{"items":[]}"#);
    s.set_now("2026-02-07T12:00:00Z");
    s.run(&sync)
        .assert_ok("capture matched counts after one week");
    s.write_file("legacy-decisions.json", r#"{"items":["new-item"]}"#);
    s.run(&retire)
        .assert_refused("DSK-40", "legacy changed after the last sync");
    s.write_file("legacy-decisions.json", r#"{"items":[]}"#);
    s.run(&retire).assert_ok("retire the matching snapshot");
    s.run(&["desk", "shadow", "rollback", "--legacy", path])
        .assert_ok("DSK-40: shadow rollback");
    s.run(&retire)
        .assert_refused("DSK-40", "rollback clears retirement eligibility");
}

#[test]
fn drill_p5_desk_flood() {
    // plans/phase-5-desk-adapter.md Drill 1: `rolekit drill desk-flood`.
    // 1 000 creates from 20 roles stay inside caps, each refusal logged, filter/expiry/chat/boundary/advisor pass.
    let s = Sandbox::new();
    s.init_sandbox();

    let r = s.run(&["drill", "desk-flood"]);
    r.assert_ok("Drill 1: rolekit drill desk-flood");
}

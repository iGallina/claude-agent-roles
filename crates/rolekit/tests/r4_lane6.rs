//! Round 4, lane 6 (Owner Desk): the red test of each council finding in the lane. Every test
//! drives the `rolekit` binary offline (temp `ROLEKIT_HOME`, fake adapter, injected clock).
#[path = "accept/mod_c.rs"]
#[allow(dead_code)]
mod mod_c;

use mod_c::{Run, Sandbox};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ROSTER: &str = r#"{"roles": {
  "cos": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "am": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "worker": {"kind": "ephemeral", "may_spawn": [], "provider": "provider-a"}},
  "provider_model_map": {"provider-a": {"options": []}},
  "desk": {"owner_role": "cos", "creators": ["am"], "projects": ["proj-a", "proj-b", "proj-c"]}}"#;

fn refused(r: &Run, id: &str, ctx: &str) {
    assert_eq!(
        r.code,
        2,
        "{ctx}: expected exit 2, got {}\n{}",
        r.code,
        r.combined()
    );
    assert!(
        r.combined().contains(id),
        "{ctx}: no {id} in\n{}",
        r.combined()
    );
}

fn payload(s: &Sandbox, name: &str, extra: Value) -> String {
    let mut p = json!({
        "scope": "client-a", "project": "proj-a", "decision_kind": "deploy", "subject": name,
        "epoch": "ep-1", "title": format!("Approve {name}"), "description": "Deploy the build",
        "options": [{"label": "Approve", "effect": "deploy", "undo": null},
                    {"label": "Hold", "effect": "internal-choice", "undo": "resume"}],
        "recommended": 0, "filter_evidence": "owner-only", "evidence_ref": "deploy",
        "source_rev": "rev-1", "origin_order_id": "ord-1"
    });
    for (k, v) in extra.as_object().unwrap() {
        if v.is_null() {
            p.as_object_mut().unwrap().remove(k);
        } else {
            p[k] = v.clone();
        }
    }
    s.write_file(&format!("{name}.json"), &p.to_string())
        .to_string_lossy()
        .into_owned()
}

fn create(s: &Sandbox, p: &str) -> Run {
    s.run(&["desk", "create", "--payload", p])
}

fn with_roster() -> Sandbox {
    let s = Sandbox::new();
    s.init_sandbox();
    s.write_file("roster.json", ROSTER);
    s
}

fn sql_count(s: &Sandbox, q: &str) -> i64 {
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row(q, [], |r| r.get(0)).unwrap()
}

fn events(s: &Sandbox) -> i64 {
    sql_count(s, "SELECT COUNT(*) FROM events")
}

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An approved ask `id` in `client-a` whose payload file holds `text`, with its real digest.
fn approve_ask(s: &Sandbox, id: i64, text: &str) {
    let ask = s.write_file(&format!("ask{id}.txt"), text);
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.execute(
        "INSERT INTO messages (id, kind, from_role, scope, generation, status, payload_path, created_at)
         VALUES (?1, 'ask', 'pm+a', 'client-a', 0, 'approved', ?2, '2026-01-31T12:00:00Z')",
        rusqlite::params![id, ask.to_str().unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO approvals (ask_id, message_id, payload_sha256, source_revision, created_at)
         VALUES (?1, ?1, ?2, 'rev-1', '2026-01-31T12:00:00Z')",
        rusqlite::params![id, sha(text)],
    )
    .unwrap();
}

fn widen_args<'a>(slice: &'a str, approval: &'a str) -> Vec<&'a str> {
    vec![
        "desk",
        "advisor",
        "rule",
        "--scope",
        "client-a",
        "--slice",
        slice,
        "--direction",
        "widen",
        "--approval",
        approval,
    ]
}

#[test]
fn f104_an_approval_of_a_longer_slice_does_not_widen_a_shorter_one() {
    let s = with_roster();
    create(&s, &payload(&s, "m", json!({}))).assert_ok("migrate");
    approve_ask(&s, 88, "ship it: desk-rule:proj-a:deploy-staging");
    let r = s.run(&widen_args("proj-a:deploy", "ASK-88"));
    refused(&r, "DSK-17", "ASK-88 names proj-a:deploy-staging only");
    s.run(&widen_args("proj-a:deploy-staging", "ASK-88"))
        .assert_ok("the named slice");
}

#[test]
fn f104_a_payload_changed_after_approval_record_is_refused() {
    let s = with_roster();
    create(&s, &payload(&s, "m", json!({}))).assert_ok("migrate");
    approve_ask(&s, 7, "desk-rule:proj-a:x");
    s.write_file("ask7.txt", "desk-rule:proj-a:x desk-rule:proj-a:y");
    let r = s.run(&widen_args("proj-a:x", "ASK-7"));
    refused(&r, "DSK-17", "payload changed after the approval");
}

#[test]
fn f104_one_approval_on_two_slices_in_two_processes_widens_exactly_one() {
    let s = with_roster();
    create(&s, &payload(&s, "m", json!({}))).assert_ok("migrate");
    approve_ask(&s, 9, "desk-rule:proj-a:x desk-rule:proj-a:y");
    let a = widen_args("proj-a:x", "ASK-9");
    let b = widen_args("proj-a:y", "ASK-9");
    let ca = s.spawn_child(&a, &[]);
    let cb = s.spawn_child(&b, &[]);
    let codes = [
        ca.wait_with_output().unwrap().status.code().unwrap(),
        cb.wait_with_output().unwrap().status.code().unwrap(),
    ];
    assert_eq!(codes.iter().filter(|c| **c == 0).count(), 1, "{codes:?}");
    assert_eq!(codes.iter().filter(|c| **c == 2).count(), 1, "{codes:?}");
}

fn exec(s: &Sandbox, key: &str, idem: &str) -> Run {
    s.run(&[
        "desk",
        "exec",
        "--scope",
        "client-a",
        "--template",
        "job-pause",
        "--key",
        key,
        "--idempotency-key",
        idem,
        "--source-rev",
        "rev-1",
        "--policy-version",
        "v1",
    ])
}

/// `n` job items DESK-1..DESK-n in slice proj-a:job-pause; the first 20 agree, then promote.
fn active_slice(s: &Sandbox, n: usize, extra: impl Fn(usize) -> Value) {
    for i in 1..=n {
        let mut e = json!({"decision_kind": "job-pause", "source_rev": "rev-1"});
        for (k, v) in extra(i).as_object().unwrap() {
            e[k] = v.clone();
        }
        create(s, &payload(s, &format!("job{i}"), e)).assert_ok("job create");
    }
    for i in 1..=20 {
        s.run(&[
            "desk",
            "advisor",
            "record",
            "--scope",
            "client-a",
            "--slice",
            "proj-a:job-pause",
            "--item",
            &format!("DESK-{i}"),
            "--agreed",
        ])
        .assert_ok("agree");
    }
    s.run(&[
        "desk",
        "advisor",
        "promote",
        "--scope",
        "client-a",
        "--slice",
        "proj-a:job-pause",
    ])
    .assert_ok("promote");
}

#[test]
fn f94_close_of_a_frozen_dependent_names_the_recovery_item_and_closing_it_ends_the_freeze() {
    let s = with_roster();
    active_slice(&s, 22, |i| {
        if i == 22 {
            json!({"depends_on": ["DESK-21"]})
        } else {
            json!({})
        }
    });
    exec(&s, "DESK-21", "e1").assert_ok("exec");
    rusqlite::Connection::open(s.home().join("rolekit.db"))
        .unwrap()
        .execute("DELETE FROM desk_jobs WHERE key='DESK-21'", [])
        .unwrap();
    refused(
        &s.run(&[
            "desk",
            "override",
            "--scope",
            "client-a",
            "--idempotency-key",
            "e1",
            "--answer",
            "no",
        ]),
        "DSK-24",
        "inverse fails",
    );
    let close = |key: &str| {
        s.run(&[
            "desk",
            "close",
            "--scope",
            "client-a",
            "--key",
            key,
            "--outcome",
            "done",
        ])
    };
    let r = close("DESK-22");
    refused(&r, "DSK-24", "a frozen dependent cannot be closed");
    assert!(
        r.combined().contains("RECOVERY-DESK-21"),
        "{}",
        r.combined()
    );
    assert!(
        !r.combined().contains("RECOVERY-DESK-22"),
        "{}",
        r.combined()
    );
    let a = s.run(&[
        "desk", "answer", "--scope", "client-a", "--key", "DESK-22", "--choice", "0",
    ]);
    let r = a;
    refused(&r, "DSK-24", "answer of a frozen dependent");
    assert!(
        r.combined().contains("RECOVERY-DESK-21"),
        "{}",
        r.combined()
    );
    assert!(
        !r.combined().contains("RECOVERY-DESK-22"),
        "{}",
        r.combined()
    );
    close("RECOVERY-DESK-21").assert_ok("closing the recovery item");
    assert_eq!(sql_count(&s, "SELECT COUNT(*) FROM desk_recovery"), 0);
    s.run(&[
        "desk", "answer", "--scope", "client-a", "--key", "DESK-22", "--choice", "0",
    ])
    .assert_ok("the freeze ended");
}

/// A session with an active lease of `role` in `scope`; returns its id.
fn session(s: &Sandbox, role: &str, scope: &str) -> String {
    s.run(&[
        "pool",
        "upsert",
        scope,
        "--provider",
        "provider-a",
        "--scope",
        scope,
        "--allowed-scopes",
        scope,
        "--wip-limit",
        "9",
    ])
    .assert_ok("pool upsert");
    s.run(&["spawn", "--role", role, "--scope", scope, "--pool", scope])
        .assert_ok(&format!("spawn {role}"));
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row(
        "SELECT holder_session_id FROM leases WHERE role_key = ?1 AND state = 'active'",
        [role],
        |r| r.get::<_, String>(0),
    )
    .expect("an active lease holds the spawned session")
}

#[test]
fn f89b_a_waiter_of_another_scope_or_outside_the_roster_is_refused_without_a_trigger() {
    let s = with_roster();
    session(&s, "worker+b", "client-b");
    let p = payload(&s, "w1", json!({"waiter": "worker+b"}));
    refused(
        &create(&s, &p),
        "DSK-33",
        "waiter of client-b on a client-a item",
    );
    let p = payload(&s, "w2", json!({"waiter": "ghost+b"}));
    refused(&create(&s, &p), "KEY-4", "waiter type outside the roster");
    let p = payload(&s, "w3", json!({"waiter": "worker+a"}));
    create(&s, &p).assert_ok("a waiter of the roster and no other scope");
}

#[test]
fn f102_answer_with_an_empty_from_session_exits_1() {
    let s = with_roster();
    create(&s, &payload(&s, "a", json!({}))).assert_ok("create");
    let r = s.run(&[
        "desk",
        "answer",
        "--scope",
        "client-a",
        "--key",
        "DESK-1",
        "--choice",
        "0",
        "--from-session",
    ]);
    assert_eq!(r.code, 1, "{}", r.combined());
}

#[test]
fn f102_the_answer_envelope_names_the_owner_role_of_the_built_in_preset() {
    let s = Sandbox::new();
    s.init_sandbox();
    assert!(!s.home().join("roster.json").exists());
    create(&s, &payload(&s, "a", json!({"waiter": "task-worker+a"}))).assert_ok("create");
    s.run(&[
        "desk", "answer", "--scope", "client-a", "--key", "DESK-1", "--choice", "0",
    ])
    .assert_ok("answer");
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    let from: String = db
        .query_row(
            "SELECT from_role FROM messages WHERE kind='answer'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(from, "owner-desk");
}

#[test]
fn f101_a_question_mark_inside_a_parenthesised_url_is_no_question() {
    let s = with_roster();
    let p = s.write_file("turn.txt", "See log (https://example.test/run?id=7) green.");
    s.run(&[
        "desk",
        "check-turn",
        "--scope",
        "client-a",
        "--payload",
        p.to_str().unwrap(),
    ])
    .assert_ok("url in brackets");
    let q = s.write_file("q.txt", "Ship it tonight? (see https://example.test/x?y=1)");
    refused(
        &s.run(&[
            "desk",
            "check-turn",
            "--scope",
            "client-a",
            "--payload",
            q.to_str().unwrap(),
        ]),
        "DSK-26",
        "a real question",
    );
}

#[test]
fn f04_shadow_and_inbox_transitions_each_add_an_events_row() {
    let s = with_roster();
    let legacy = s.write_file("legacy.json", r#"{"items": []}"#);
    let l = legacy.to_str().unwrap();
    let before = events(&s);
    s.run(&[
        "desk", "shadow", "sync", "--scope", "client-a", "--legacy", l,
    ])
    .assert_ok("shadow sync");
    assert_eq!(events(&s), before + 1, "shadow sync");
    let before = events(&s);
    s.run(&[
        "desk", "shadow", "rollback", "--scope", "client-a", "--legacy", l,
    ])
    .assert_ok("shadow rollback");
    assert_eq!(events(&s), before + 1, "shadow rollback");

    let w = session(&s, "worker+a", "client-a");
    create(&s, &payload(&s, "i", json!({"waiter": "worker+a"}))).assert_ok("create");
    s.run(&[
        "desk", "answer", "--scope", "client-a", "--key", "DESK-1", "--choice", "0",
    ])
    .assert_ok("answer");
    let inbox = s.run_as(&w, &["desk", "inbox"]);
    inbox.assert_ok("inbox");
    let before = events(&s);
    s.run_as(&w, &["desk", "inbox", "--ack", "DESK-1", "--revision", "1"])
        .assert_ok("ack");
    assert_eq!(events(&s), before + 1, "inbox --ack");
}

#[test]
fn f03_a_bad_desk_option_is_usage_and_a_session_close_names_one_valid_command() {
    let s = with_roster();
    let r = s.run(&["desk", "view", "--bogus"]);
    assert_eq!(r.code, 1, "{}", r.combined());
    create(&s, &payload(&s, "c", json!({}))).assert_ok("create");
    let r = s.run_env(
        &["desk", "close", "--key", "DESK-1", "--outcome", "x"],
        &[("ROLEKIT_SESSION", "0b7c1f7e-1111-4222-8333-944455556666")],
    );
    assert_eq!(r.code, 2, "{}", r.combined());
    let all = r.combined();
    assert!(!all.contains("unset"), "{all}");
    assert_eq!(all.matches("rolekit desk close").count(), 1, "{all}");
}

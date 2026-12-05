//! Round 2, lane 7 (Owner Desk): the red test of each council finding. Every test drives the
//! `rolekit` binary offline (temp `ROLEKIT_HOME`, fake adapter, injected clock).
#[path = "accept/mod_c.rs"]
#[allow(dead_code)]
mod mod_c;

use mod_c::{Run, Sandbox};
use serde_json::{Value, json};

const ROSTER: &str = r#"{"roles": {
  "cos": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "am": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "worker": {"kind": "ephemeral", "may_spawn": [], "provider": "provider-a"}},
  "provider_model_map": {"provider-a": {"options": []}},
  "desk": {"owner_role": "cos", "creators": ["am"], "projects": ["proj-a", "proj-b", "proj-c"],
           "delivery": {"batch_minutes": [540, 900], "quiet_hours": [1200, 480], "utc_offset_minutes": 0},
           "cost_ceiling": 3, "audit_threshold_percent": 40}}"#;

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

fn items(s: &Sandbox) -> Vec<Value> {
    let r = s.run(&["desk", "list", "--all", "--json"]);
    r.assert_ok("desk list");
    serde_json::from_str::<Value>(&r.out).unwrap()["items"]
        .as_array()
        .unwrap()
        .clone()
}

fn db_bytes(s: &Sandbox) -> Vec<u8> {
    let mut all = Vec::new();
    for f in ["rolekit.db", "rolekit.db-wal"] {
        if let Ok(b) = std::fs::read(s.home().join(f)) {
            all.extend(b);
        }
    }
    all
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn with_roster() -> Sandbox {
    let s = Sandbox::new();
    s.init_sandbox();
    s.write_file("roster.json", ROSTER);
    s
}

#[test]
fn f91_desk_settings_in_the_desk_section_load_and_work() {
    let s = with_roster();
    s.run(&["desk", "list"])
        .assert_ok("list with desk.delivery");
    s.run(&["tick"]).assert_ok("tick with desk.delivery");
    let r = s.run(&["desk", "deliver", "--now", "2026-01-31T09:00:00Z"]);
    r.assert_ok("deliver");
    assert!(
        r.out.contains("delivered") || r.out.contains("decisions"),
        "{}",
        r.out
    );
}

#[test]
fn f95_client_text_never_reaches_the_database() {
    let s = with_roster();
    let p = payload(
        &s,
        "leak",
        json!({"title": "@payload:bad", "description": "SECRET_D",
               "labels": ["SECRET_L"], "links": ["https://example.test/SECRET_K"], "notes": "SECRET_N",
               "options": [{"label": "SECRET_O", "effect": "deploy", "undo": null},
                           {"label": "Hold", "effect": "internal-choice", "undo": "resume"}]}),
    );
    s.run(&["desk", "create", "--payload", &p])
        .assert_ok("create");
    s.run(&["desk", "close", "--key", "DESK-1", "--outcome", "SECRET_A"])
        .assert_ok("close");
    let all = db_bytes(&s);
    for secret in [
        "SECRET_D",
        "SECRET_O",
        "SECRET_L",
        "SECRET_K",
        "SECRET_N",
        "SECRET_A",
        "@payload:bad",
    ] {
        assert!(!contains(&all, secret), "{secret} is in rolekit.db");
    }
    let it = &items(&s)[0];
    assert_eq!(it["title"], "@payload:bad");
    assert_eq!(it["description"], "SECRET_D");
    assert_eq!(it["outcome"], "SECRET_A");
}

fn digest(text: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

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
        rusqlite::params![id, digest(text)],
    )
    .unwrap();
}

fn widen(s: &Sandbox, slice: &str, approval: &str) -> Run {
    s.run(&[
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
    ])
}

#[test]
fn f104_an_approval_is_bound_to_its_slice_and_used_once() {
    let s = with_roster();
    s.run(&["desk", "create", "--payload", &payload(&s, "m", json!({}))])
        .assert_ok("migrate");
    approve_ask(&s, 7, "deploy the build");
    refused(
        &widen(&s, "proj-a:x", "ASK-7"),
        "DSK-17",
        "unrelated approval",
    );
    approve_ask(&s, 8, "widen desk-rule:proj-a:x");
    widen(&s, "proj-a:x", "ASK-8").assert_ok("approval of the slice");
    refused(
        &widen(&s, "proj-a:x", "ASK-8"),
        "DSK-17",
        "approval used twice",
    );
    refused(
        &widen(&s, "proj-a:y", "ASK-8"),
        "DSK-17",
        "approval of another slice",
    );
}

fn caps_roster(s: &Sandbox, caps: Value) {
    let mut r: Value = serde_json::from_str(ROSTER).unwrap();
    r["desk"]["caps"] = caps;
    s.write_file("roster.json", &r.to_string());
}

#[test]
fn f97_a_queue_older_than_a_day_is_released_by_the_ceiling_only() {
    let mut s = Sandbox::new();
    s.init_sandbox();
    caps_roster(
        &s,
        json!({"per_role": 1000, "per_project": 1000, "burst": 1000}),
    );
    for n in 0..40 {
        s.run(&[
            "desk",
            "create",
            "--payload",
            &payload(&s, &format!("q{n}"), json!({})),
        ])
        .assert_ok("create");
    }
    let queued = |s: &Sandbox| items(s).iter().filter(|i| i["queued"] == true).count();
    assert_eq!(queued(&s), 30, "10 admitted, 30 queued at T0");
    s.set_now("2026-02-01T12:00:01Z");
    s.run(&["tick"]).assert_ok("tick");
    let left = queued(&s);
    assert!(
        left >= 20,
        "at most 10 promoted in one tick, {left} left queued"
    );
}

#[test]
fn n15_caps_count_inside_the_scope_of_the_item() {
    let s = Sandbox::new();
    s.init_sandbox();
    caps_roster(&s, json!({"per_role": 3, "per_project": 3, "burst": 1000}));
    for n in 0..3 {
        s.run(&[
            "desk",
            "create",
            "--payload",
            &payload(&s, &format!("b{n}"), json!({"scope": "client-b"})),
        ])
        .assert_ok("client-b create");
    }
    let r = s.run(&["desk", "create", "--payload", &payload(&s, "a0", json!({}))]);
    r.assert_ok("client-a create");
    let a = items(&s)
        .into_iter()
        .find(|i| i["scope"] == "client-a")
        .unwrap();
    assert_eq!(
        a["queued"], false,
        "client-b items fill no slot of client-a"
    );
}

#[test]
fn a10_an_ephemeral_role_is_no_desk_creator_and_the_preset_has_no_project_manager_creator() {
    let s = Sandbox::new();
    s.init_sandbox();
    let mut r: Value = serde_json::from_str(ROSTER).unwrap();
    r["desk"]["creators"] = json!(["worker"]);
    s.write_file("roster.json", &r.to_string());
    let out = s.run(&["desk", "list"]);
    assert_eq!(out.code, 1, "{}", out.combined());
    let preset: Value =
        serde_json::from_str(include_str!("../../../presets/six-roles.json")).unwrap();
    let creators = preset["desk"]["creators"].as_array().unwrap();
    assert!(
        !creators.iter().any(|c| c == "project-manager"),
        "{creators:?}"
    );
}

fn sql_count(s: &Sandbox, q: &str) -> i64 {
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row(q, [], |r| r.get(0)).unwrap()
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
        s.run(&[
            "desk",
            "create",
            "--payload",
            &payload(s, &format!("job{i}"), e),
        ])
        .assert_ok("job create");
    }
    let adv = |op: &str, more: &[&str]| {
        let mut a = vec![
            "desk",
            "advisor",
            op,
            "--scope",
            "client-a",
            "--slice",
            "proj-a:job-pause",
        ];
        a.extend_from_slice(more);
        s.run(&a)
    };
    for i in 1..=20 {
        adv("record", &["--item", &format!("DESK-{i}"), "--agreed"]).assert_ok("agree");
    }
    adv("promote", &[]).assert_ok("promote");
}

fn status_line(s: &Sandbox, name: &str) -> String {
    let r = s.run(&["status"]);
    r.assert_ok("status");
    r.out
        .lines()
        .find(|l| l.starts_with(name))
        .unwrap_or("")
        .to_string()
}

#[test]
fn f93_override_by_key_runs_the_inverse_and_counts_a_miss() {
    let s = with_roster();
    active_slice(&s, 22, |_| json!({}));
    for (key, id) in [("DESK-21", "e1"), ("DESK-22", "e2")] {
        exec(&s, key, id).assert_ok("exec");
        s.run(&[
            "desk",
            "close",
            "--key",
            key,
            "--outcome",
            "paused",
            "--auto",
        ])
        .assert_ok("auto close");
    }
    s.run(&[
        "desk",
        "override",
        "--scope",
        "client-a",
        "--idempotency-key",
        "e1",
        "--answer",
        "no",
    ])
    .assert_ok("override by idempotency key");
    assert_eq!(status_line(&s, "misses"), "misses 1");
    s.run(&[
        "desk", "override", "--scope", "client-a", "--key", "DESK-22", "--answer", "no",
    ])
    .assert_ok("override by key");
    assert_eq!(status_line(&s, "misses"), "misses 2");
    assert_eq!(
        sql_count(
            &s,
            "SELECT COUNT(*) FROM desk_execution WHERE state='undone'"
        ),
        2
    );
    let r = s.run(&[
        "desk",
        "advisor",
        "status",
        "--scope",
        "client-a",
        "--slice",
        "proj-a:job-pause",
    ]);
    assert_eq!(r.out.trim(), "shadow");
}

#[test]
fn f94_a_second_failed_inverse_opens_a_second_recovery_item() {
    let s = with_roster();
    active_slice(&s, 22, |i| {
        if i == 22 {
            json!({"depends_on": ["DESK-21"]})
        } else {
            json!({})
        }
    });
    exec(&s, "DESK-21", "e1").assert_ok("exec");
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.execute("DELETE FROM desk_jobs WHERE key='DESK-21'", [])
        .unwrap();
    let fail_inverse = || {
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
        )
    };
    let answer = |key: &str| {
        s.run(&[
            "desk", "answer", "--scope", "client-a", "--key", key, "--choice", "0",
        ])
    };
    let open =
        "SELECT COUNT(*) FROM desk_items WHERE key LIKE 'RECOVERY-%' AND lower(state)!='closed'";
    fail_inverse();
    assert_eq!(sql_count(&s, open), 1);
    answer("RECOVERY-DESK-21").assert_ok("first recovery answered");
    answer("DESK-22").assert_ok("first freeze ended");
    fail_inverse();
    assert_eq!(sql_count(&s, open), 1, "a second open recovery item");
    refused(&answer("DESK-22"), "DSK-24", "frozen again");
    answer("RECOVERY-DESK-21").assert_ok("second recovery answered");
    answer("DESK-22").assert_ok("second freeze ended");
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
    let r = s.run(&["spawn", "--role", role, "--scope", scope, "--pool", scope]);
    r.assert_ok(&format!("spawn {role}"));
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row(
        "SELECT holder_session_id FROM leases WHERE role_key = ?1 AND state = 'active'",
        [role],
        |r| r.get::<_, String>(0),
    )
    .expect("an active lease holds the spawned session")
}

#[test]
fn f89_lookup_waiter_and_rank_fields_are_not_the_callers() {
    let s = with_roster();
    s.run(&["desk", "create", "--payload", &payload(&s, "m", json!({}))])
        .assert_ok("migrate");
    let worker = session(&s, "worker+a", "client-a");
    let r = s.run_as(&worker, &["desk", "record-lookup", "--subject", "fact"]);
    assert_eq!(r.code, 2, "F-89a worker lookup: {}", r.combined());
    // F-89b: a waiter of another scope is no live waiter of this item.
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.execute(
        "INSERT INTO messages (id, kind, from_role, scope, generation, status, created_at)
         VALUES (5, 'ask', 'pm+a', 'client-a', 0, 'queued', '2026-01-31T12:00:00Z')",
        [],
    )
    .unwrap();
    let _b = session(&s, "am+b", "client-b");
    let p = payload(
        &s,
        "w",
        json!({"origin_order_id": null, "waiter": "am+b", "trigger": {"id": "5"}}),
    );
    refused(
        &s.run(&["desk", "create", "--payload", &p]),
        "DSK-33", // r5 H-07: the waiter scope check now runs before the DSK-2 trigger check
        "waiter of client-b on a client-a item",
    );
    // F-89c: the rank and the expiry are code fields.
    for field in [
        json!({"lead_secs": 5}),
        json!({"has_money": true}),
        json!({"expires_at": "2030-01-01T00:00:00Z"}),
    ] {
        let p = payload(&s, "rk", field);
        refused(
            &s.run(&["desk", "create", "--payload", &p]),
            "DSK-34",
            "caller field",
        );
    }
}

#[test]
fn f106_view_json_has_priority_1_to_n() {
    let s = with_roster();
    for n in 0..3 {
        s.run(&[
            "desk",
            "create",
            "--payload",
            &payload(&s, &format!("v{n}"), json!({})),
        ])
        .assert_ok("create");
    }
    let r = s.run(&["desk", "view", "--scope", "client-a", "--json"]);
    r.assert_ok("view");
    let v: Value = serde_json::from_str(&r.out).unwrap();
    let p: Vec<u64> = v["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["priority"].as_u64().unwrap())
        .collect();
    assert_eq!(p, vec![1, 2, 3]);
}

#[test]
fn f101_check_turn_reads_a_url_as_text_and_an_approval_request_as_a_question() {
    let s = with_roster();
    let turn = |name: &str, body: &str| {
        let p = s.write_file(name, body);
        s.run(&[
            "desk",
            "check-turn",
            "--scope",
            "client-a",
            "--payload",
            p.to_str().unwrap(),
        ])
    };
    turn(
        "url.txt",
        "Build log: https://example.test/run?id=7 is green.",
    )
    .assert_ok("url with a question mark");
    refused(
        &turn("ask.txt", "Please reply approve to deploy"),
        "DSK-26",
        "approval request",
    );
    refused(&turn("q.txt", "Should we ship?"), "DSK-26", "question");
}

#[test]
fn f102_answer_relay_needs_a_leased_session_and_comes_from_the_owner_role() {
    let s = with_roster();
    let am = session(&s, "am+a", "client-a");
    let r = s.run_as(
        &am,
        &[
            "desk",
            "create",
            "--payload",
            &payload(&s, "w", json!({"scope": null})),
        ],
    );
    r.assert_ok("create");
    let key = r.out.trim().to_string();
    let ghost = ["0b7c1f7e", "1111", "4222", "8333", "944455556666"].join("-");
    let ans = |id: &str| {
        s.run(&[
            "desk",
            "answer",
            "--scope",
            "client-a",
            "--key",
            &key,
            "--choice",
            "0",
            "--from-session",
            id,
        ])
    };
    assert_eq!(ans(&ghost).code, 2, "session with no lease");
    ans(&am).assert_ok("leased session");
    assert_eq!(
        sql_count(
            &s,
            "SELECT COUNT(*) FROM messages WHERE kind='answer' AND from_role='cos'"
        ),
        1
    );
}

#[test]
fn f70_doctor_prints_the_full_report_and_the_release_blocker_for_a_wide_store() {
    use std::os::unix::fs::PermissionsExt;
    let s = with_roster();
    s.run(&["tick"]).assert_ok("tick creates the store");
    std::fs::set_permissions(
        s.home().join("rolekit.db"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let r = s.run(&["doctor"]);
    assert_eq!(r.code, 2, "{}", r.combined());
    assert!(
        r.out.contains("RELEASE BLOCKER (DSK-32)"),
        "{}",
        r.combined()
    );
    assert!(r.out.contains("desk:"), "the full report: {}", r.out);
}

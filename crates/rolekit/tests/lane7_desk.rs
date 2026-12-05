//! Lane 7 (council fix): Owner Desk admission, authority and scope. Each test is the red test of
//! one council finding (F-xx) and calls the `rolekit` binary offline.
#[path = "accept/mod_c.rs"]
#[allow(dead_code)]
mod mod_c;

use mod_c::{Run, Sandbox};
use serde_json::{Value, json};

/// Roles of the code defaults of the desk (`cos` owner, `am` creator) plus a worker.
const ROSTER: &str = r#"{"roles": {
  "cos": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "am": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "worker": {"kind": "ephemeral", "may_spawn": [], "provider": "provider-a"}},
  "provider_model_map": {"provider-a": {"options": []}},
  "desk": {"owner_role": "cos", "creators": ["am"], "projects": ["proj-a", "proj-b", "proj-c"]}}"#;
/// A session id with no lease (UUID shape, built at run time for the leak scan).
fn uuid() -> String {
    ["0b7c1f7e", "1111", "4222", "8333", "944455556666"].join("-")
}

/// Exit 2 and the requirement id on the output (strict GEN-3 form).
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
        "recommended": 0, "filter_evidence": "owner-only", "evidence_ref": "deploy", "source_rev": "rev-1", "origin_order_id": "ord-1"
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

fn item(s: &Sandbox, key: &str) -> Value {
    items(s)
        .into_iter()
        .find(|i| i["key"] == key)
        .unwrap_or_else(|| panic!("no item {key}"))
}

/// A session with an active lease of `role` in `scope`; returns its id.
fn session(s: &Sandbox, role: &str, scope: &str) -> String {
    session_on(s, role, scope, "provider-a")
}

fn session_on(s: &Sandbox, role: &str, scope: &str, provider: &str) -> String {
    if !s.home().join("roster.json").exists() {
        s.write_file("roster.json", ROSTER);
    }
    s.run(&[
        "pool",
        "upsert",
        scope,
        "--provider",
        provider,
        "--scope",
        scope,
        "--allowed-scopes",
        scope,
        "--wip-limit",
        "9",
    ])
    .assert_ok("pool upsert");
    let r = s.run(&["spawn", "--role", role, "--scope", scope, "--pool", scope]);
    assert!(r.code == 0, "spawn {role}: {}", r.combined());
    r.assert_ok(&format!("spawn {role}"));
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row(
        "SELECT holder_session_id FROM leases WHERE role_key = ?1 AND state = 'active'",
        [role],
        |r| r.get::<_, String>(0),
    )
    .expect("an active lease holds the spawned session")
}

fn create(s: &Sandbox, p: &str) -> Run {
    s.run(&["desk", "create", "--payload", p])
}

#[test]
fn f85_external_key_cannot_replace_an_item() {
    let s = Sandbox::new();
    s.init_sandbox();
    create(&s, &payload(&s, "one", json!({}))).assert_ok("first create");
    let before = item(&s, "DESK-1");
    let r = create(&s, &payload(&s, "two", json!({"external_key": "DESK-1"})));
    refused(&r, "DSK-3", "external key DESK-1");
    let after = item(&s, "DESK-1");
    assert_eq!(before["title"], after["title"]);
    assert_eq!(before["waiters"], after["waiters"]);
    create(&s, &payload(&s, "three", json!({"external_key": "EXT-9"}))).assert_ok("EXT-9");
    let r = create(&s, &payload(&s, "four", json!({"external_key": "EXT-9"})));
    refused(&r, "DSK-3", "external key EXT-9 reused");
    assert_eq!(item(&s, "EXT-9")["title"], "Approve three");
}

#[test]
fn f86_session_scope_comes_from_the_lease() {
    let s = Sandbox::new();
    s.init_sandbox();
    let am = session(&s, "am+b", "client-b");
    let r = s.run_as(
        &am,
        &["desk", "create", "--payload", &payload(&s, "x", json!({}))],
    );
    refused(&r, "DSK-33", "client-b session, client-a payload");
    let p = payload(&s, "y", json!({"scope": null}));
    let r = s.run_as(&am, &["desk", "create", "--payload", &p]);
    r.assert_ok("payload with no scope");
    assert_eq!(item(&s, r.out.trim())["scope"], "client-b");
}

#[test]
fn f87_close_and_marks_need_the_operator_and_inform_waiters() {
    let s = Sandbox::new();
    s.init_sandbox();
    let am = session(&s, "am+a", "client-a");
    let worker = session(&s, "worker+a", "client-a");
    let r = s.run_as(
        &am,
        &[
            "desk",
            "create",
            "--payload",
            &payload(&s, "c", json!({"scope": null})),
        ],
    );
    r.assert_ok("am create");
    let key = r.out.trim().to_string();
    let r = s.run_as(
        &worker,
        &["desk", "close", "--key", &key, "--outcome", "done"],
    );
    refused(&r, "GEN-6", "worker close");
    let r = s.run_as(
        &worker,
        &[
            "desk",
            "record-defect",
            "--scope",
            "client-a",
            "--reason",
            "x",
        ],
    );
    refused(&r, "GEN-6", "worker record-defect");
    let r = s.run_as(
        &worker,
        &[
            "desk",
            "record-miss",
            "--scope",
            "client-a",
            "--reason",
            "x",
        ],
    );
    refused(&r, "GEN-6", "worker record-miss");
    s.run(&["desk", "close", "--key", &key, "--outcome", "approved"])
        .assert_ok("owner close");
    let r = s.run_as(&am, &["desk", "inbox"]);
    r.assert_ok("waiter inbox");
    assert!(
        r.out.contains("approved"),
        "waiter got no answer: {}",
        r.out
    );
}

#[test]
fn f88_list_and_events_fail_closed_and_stay_in_scope() {
    let s = Sandbox::new();
    s.init_sandbox();
    create(&s, &payload(&s, "secret-a", json!({}))).assert_ok("client-a create");
    let r = s.run_as(&uuid(), &["desk", "list", "--json"]);
    assert_eq!(r.code, 2, "no lease: {}", r.combined());
    assert!(!r.out.contains("client-a"));
    let b = session(&s, "worker+b", "client-b");
    let r = s.run_as(&b, &["events", "--json"]);
    r.assert_ok("events in client-b");
    let rows: Vec<Value> = serde_json::from_str(&r.out).unwrap();
    assert!(rows.iter().all(|v| v["scope"] == "client-b"), "{}", r.out);
    let r = s.run_as(&uuid(), &["events"]);
    assert_eq!(r.code, 2, "events with no lease: {}", r.combined());
}

#[test]
fn f89_caller_cannot_assert_the_trigger_the_evidence_or_the_lookup() {
    let s = Sandbox::new();
    s.init_sandbox();
    // R5 H-07: a waiter is checked against the roster even with a trigger, so the roster names `am`.
    s.write_file("roster.json", ROSTER);
    let p = payload(
        &s,
        "trig",
        json!({"origin_order_id": null, "waiter": "am+a",
               "trigger": {"id": "999", "recorded": true, "live_waiter": true}}),
    );
    refused(&create(&s, &p), "DSK-2", "trigger with no store record");
    let p = payload(
        &s,
        "ev",
        json!({"filter_evidence": "hands", "kind": "hands"}),
    );
    refused(
        &create(&s, &p),
        "DSK-34",
        "filter_evidence that disagrees with the record",
    );
    let p = payload(&s, "kind", json!({"kind": "hands"}));
    refused(
        &create(&s, &p),
        "DSK-34",
        "kind that disagrees with the record",
    );
    let p = payload(
        &s,
        "fact",
        json!({"evidence_ref": "owner-fact", "lookup_proof": "ran"}),
    );
    refused(&create(&s, &p), "DSK-13", "lookup proof with no record");
    let r = s.run(&[
        "desk",
        "record-lookup",
        "--scope",
        "client-a",
        "--subject",
        "fact2",
    ]);
    r.assert_ok("record-lookup");
    let id = r.out.trim().to_string();
    let p = payload(
        &s,
        "fact2",
        json!({"evidence_ref": "owner-fact", "lookup_proof": id}),
    );
    create(&s, &p).assert_ok("lookup with a record");
    let p = payload(
        &s,
        "hands1",
        json!({"evidence_ref": "keychain", "filter_evidence": null}),
    );
    let r = create(&s, &p);
    r.assert_ok("hands step");
    let i = item(&s, r.out.trim());
    assert_eq!(i["kind"], "hands");
    assert_eq!(i["filter_evidence"], "hands");
}

#[test]
fn f98_door_comes_from_the_recommended_option() {
    let s = Sandbox::new();
    s.init_sandbox();
    let opts = json!([{"label": "Pay", "effect": "wire-money", "undo": null},
                      {"label": "Hold", "effect": "internal-choice", "undo": "resume"}]);
    let r = create(&s, &payload(&s, "wire", json!({"options": opts})));
    r.assert_ok("wire-money");
    let i = item(&s, r.out.trim());
    assert_eq!(i["door"], "one-way");
    assert_eq!(i["options"][0]["effect"], "unknown");
    let opts = json!([{"label": "Hold", "effect": "internal-choice", "undo": "resume"},
                      {"label": "Ship", "effect": "deploy", "undo": null}]);
    let r = create(
        &s,
        &payload(&s, "rec", json!({"options": opts, "recommended": 0})),
    );
    r.assert_ok("two-way recommended");
    assert_eq!(item(&s, r.out.trim())["door"], "two-way");
}

#[test]
fn f99_unknown_is_no_evidence_and_a_topic_is() {
    let s = Sandbox::new();
    s.init_sandbox();
    let p = payload(
        &s,
        "unk",
        json!({"evidence_ref": "unknown", "options": [{"label": "x", "effect": "wire-money", "undo": null}]}),
    );
    let r = create(&s, &p);
    refused(&r, "DSK-13", "unknown evidence");
    create(
        &s,
        &payload(&s, "topic", json!({"evidence_ref": "pricing"})),
    )
    .assert_ok("owner topic");
}

#[test]
fn f100_dedupe_key_has_no_collision_and_waiter_is_a_role_key() {
    let s = Sandbox::new();
    s.init_sandbox();
    let a = create(
        &s,
        &payload(&s, "p1", json!({"subject": "a|b", "epoch": "c"})),
    );
    let b = create(
        &s,
        &payload(&s, "p2", json!({"subject": "a", "epoch": "b|c"})),
    );
    a.assert_ok("first");
    b.assert_ok("second");
    assert_ne!(a.out.trim(), b.out.trim(), "two items expected");
    let r = create(&s, &payload(&s, "p3", json!({"waiter": uuid()})));
    refused(&r, "VRB-3", "UUID waiter");
}

#[test]
fn f97_burst_queue_is_not_released_inside_the_window() {
    let s = Sandbox::new();
    s.init_sandbox();
    for n in 0..5 {
        create(&s, &payload(&s, &format!("b{n}"), json!({}))).assert_ok("create");
    }
    assert_eq!(items(&s).iter().filter(|i| i["queued"] == true).count(), 2);
    let r = s.run(&["tick", "--now", "2026-01-31T12:00:01Z"]);
    assert!(
        !r.out.contains("RELEASED"),
        "burst released early: {}",
        r.out
    );
    assert_eq!(items(&s).iter().filter(|i| i["queued"] == true).count(), 2);
}

#[test]
fn f106_any_recent_close_with_the_same_revision_refuses() {
    let mut s = Sandbox::new();
    s.init_sandbox();
    let p1 = payload(&s, "k", json!({"source_rev": "r1"}));
    create(&s, &p1).assert_ok("r1");
    s.run(&["desk", "close", "--key", "DESK-1", "--outcome", "no"])
        .assert_ok("close r1");
    let p2 = payload(&s, "k", json!({"source_rev": "r2"}));
    s.set_now("2026-01-31T13:00:00Z");
    create(&s, &p2).assert_ok("r2");
    s.run(&["desk", "close", "--key", "DESK-2", "--outcome", "yes"])
        .assert_ok("close r2");
    s.set_now("2026-01-31T14:00:00Z");
    refused(&create(&s, &p1), "DSK-5", "r1 again within 7 days");
}

#[test]
fn f06b_executor_tables_refuse_an_empty_scope() {
    let s = Sandbox::new();
    s.init_sandbox();
    create(&s, &payload(&s, "m", json!({}))).assert_ok("migrate");
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'desk_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(tables.len() > 10);
    for t in tables {
        let cols: Vec<(String, bool)> = db
            .prepare(&format!(
                "SELECT name, \"notnull\" FROM pragma_table_info('{t}')"
            ))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let names: Vec<&str> = cols.iter().map(|c| c.0.as_str()).collect();
        let values: Vec<&str> = names
            .iter()
            .map(|n| if *n == "scope" { "''" } else { "1" })
            .collect();
        let sql = format!(
            "INSERT INTO {t} ({}) VALUES ({})",
            names.join(","),
            values.join(",")
        );
        assert!(db.execute(&sql, []).is_err(), "{t} took an empty scope");
    }
}

fn status_line(s: &Sandbox, name: &str) -> String {
    let r = s.run(&["status"]);
    r.assert_ok("status");
    r.out
        .lines()
        .find(|l| l.starts_with(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no {name} in status:\n{}", r.out))
        .to_string()
}

fn sql_count(s: &Sandbox, q: &str) -> i64 {
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row(q, [], |r| r.get(0)).unwrap()
}

#[test]
fn f90_view_answer_and_override_feed_the_counters() {
    let s = Sandbox::new();
    s.init_sandbox();
    create(&s, &payload(&s, "v1", json!({}))).assert_ok("create");
    s.run(&["desk", "view", "--scope", "client-a", "--json"])
        .assert_ok("owner view");
    assert_eq!(status_line(&s, "reached_owner_7d"), "reached_owner_7d 1");
    s.run(&[
        "desk", "answer", "--scope", "client-a", "--key", "DESK-1", "--choice", "0",
    ])
    .assert_ok("owner answer");
    assert_eq!(
        status_line(&s, "closed_by_owner_7d"),
        "closed_by_owner_7d 1"
    );
    create(&s, &payload(&s, "v2", json!({}))).assert_ok("create 2");
    s.run(&[
        "desk",
        "close",
        "--key",
        "DESK-2",
        "--outcome",
        "auto-yes",
        "--auto",
    ])
    .assert_ok("auto close");
    s.run(&[
        "desk", "override", "--scope", "client-a", "--key", "DESK-2", "--answer", "no",
    ])
    .assert_ok("owner override");
    assert_eq!(status_line(&s, "misses"), "misses 1");
}

#[test]
fn f102_owner_answer_reaches_each_waiter_role_once() {
    let s = Sandbox::new();
    s.init_sandbox();
    let a1 = session(&s, "am+a", "client-a");
    let a2 = session(&s, "am+a2", "client-a");
    let p = payload(&s, "w", json!({"scope": null}));
    let r = s.run_as(&a1, &["desk", "create", "--payload", &p]);
    r.assert_ok("first waiter");
    s.run_as(&a2, &["desk", "create", "--payload", &p])
        .assert_ok("second waiter");
    let key = r.out.trim().to_string();
    let bad = s.run(&[
        "desk",
        "answer",
        "--scope",
        "client-a",
        "--key",
        &key,
        "--choice",
        "0",
        "--from-session",
        "x",
    ]);
    assert_eq!(bad.code, 2, "{}", bad.combined());
    let args = [
        "desk",
        "answer",
        "--scope",
        "client-a",
        "--key",
        &key,
        "--choice",
        "0",
        "--from-session",
    ];
    let id = a1.clone();
    let mut all: Vec<&str> = args.to_vec();
    all.push(&id);
    s.run(&all).assert_ok("relayed owner answer");
    s.run(&all).assert_ok("replay");
    let q = "SELECT COUNT(*) FROM messages WHERE kind='answer' AND to_role IN ('am+a','am+a2')";
    assert_eq!(sql_count(&s, q), 2);
    let q = "SELECT COUNT(DISTINCT to_role) FROM messages WHERE kind='answer'";
    assert_eq!(sql_count(&s, q), 2);
}

#[test]
fn f103_tick_raises_the_escalation_alarm_and_imports_parent_answers() {
    let s = Sandbox::new();
    s.init_sandbox();
    create(&s, &payload(&s, "m", json!({}))).assert_ok("migrate");
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    let now = 1_769_860_800_i64; // 2026-01-31T12:00:00Z
    let add = |kind: &str, days_ago: i64, to: Option<&str>, parent: Option<i64>| {
        let at = chrono_free(now - days_ago * 86_400 - 60);
        db.execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, created_at, parent_id)
             VALUES (?1, ?2, ?3, 'client-a', 0, 'closed', ?4, ?5)",
            rusqlite::params![kind, if kind == "answer" { "pm+a" } else { "worker+a" }, to, at, parent],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    for n in 0..8 {
        add(if n < 4 { "escalate" } else { "ask" }, 20, None, None);
        add(if n < 1 { "escalate" } else { "ask" }, 2, None, None);
    }
    let ask = add("ask", 1, Some("pm+a"), None);
    add("answer", 1, Some("worker+a"), Some(ask));
    let r = s.run(&["tick"]);
    assert!(
        r.out.contains("ALARM worker+a under-escalation"),
        "{}",
        r.combined()
    );
    assert_eq!(
        sql_count(&s, "SELECT COUNT(*) FROM events WHERE kind='desk_alarm'"),
        1
    );
    assert_eq!(
        sql_count(
            &s,
            "SELECT COUNT(*) FROM events WHERE kind='parent_answered'"
        ),
        1
    );
    let r = s.run(&["tick"]);
    assert!(!r.out.contains("ALARM worker+a"), "alarm twice: {}", r.out);
    assert_eq!(
        sql_count(&s, "SELECT COUNT(*) FROM events WHERE kind='desk_alarm'"),
        1
    );
}

/// RFC 3339 text of a UTC second, with no date crate.
fn chrono_free(t: i64) -> String {
    let (days, rem) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (z, era) = (days + 719_468, (days + 719_468).div_euclid(146_097));
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[test]
fn f95_client_text_stays_out_of_the_aggregate_store() {
    let s = Sandbox::new();
    s.init_sandbox();
    let p = payload(
        &s,
        "t",
        json!({"title": "SECRET_A", "description": "SECRET_DESC", "notes": "SECRET_NOTE"}),
    );
    create(&s, &p).assert_ok("create");
    assert_eq!(item(&s, "DESK-1")["title"], "SECRET_A");
    s.run(&["desk", "view", "--scope", "client-a", "--json"])
        .assert_ok("view");
    for f in ["rolekit.db", "rolekit.db-wal"] {
        let Ok(bytes) = std::fs::read(s.home().join(f)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for secret in ["SECRET_A", "SECRET_DESC", "SECRET_NOTE"] {
            assert!(!text.contains(secret), "{secret} in {f}");
        }
    }
}

fn exec(s: &Sandbox, key: &str, idem: &str, rev: &str) -> Run {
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
        rev,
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

fn slice_status(s: &Sandbox) -> String {
    let r = s.run(&[
        "desk",
        "advisor",
        "status",
        "--scope",
        "client-a",
        "--slice",
        "proj-a:job-pause",
    ]);
    r.assert_ok("advisor status");
    r.out.trim().to_string()
}

#[test]
fn f92_f93_f105_f04e_executor_runs_on_rolekit_commands_only() {
    let s = Sandbox::new();
    s.init_sandbox();
    active_slice(&s, 22, |_| json!({}));
    assert_eq!(slice_status(&s), "active");
    let r = exec(&s, "DESK-21", "e1", "rev-1");
    r.assert_ok("F-92 exec");
    assert!(r.out.contains("Applied"), "{}", r.out);
    refused(
        &exec(&s, "DESK-22", "e0", "rev-old"),
        "DSK-21",
        "stale revision",
    );
    // F-105: the reservation of DESK-21 holds while it is open, and frees when it closes.
    refused(
        &exec(&s, "DESK-22", "e2", "rev-1"),
        "DSK-22",
        "cost reserved",
    );
    s.run(&["desk", "close", "--key", "DESK-21", "--outcome", "paused"])
        .assert_ok("close");
    exec(&s, "DESK-22", "e2", "rev-1").assert_ok("second exec after close");
    // F-93: two owner overrides return the slice to shadow.
    for id in ["e1", "e2"] {
        s.run(&[
            "desk",
            "override",
            "--scope",
            "client-a",
            "--idempotency-key",
            id,
            "--answer",
            "no",
        ])
        .assert_ok("override");
    }
    assert_eq!(slice_status(&s), "shadow");
    let r = s.run(&[
        "desk",
        "advisor",
        "record",
        "--scope",
        "client-a",
        "--slice",
        "proj-a:job-pause",
        "--item",
        "x-1",
        "--agreed",
    ]);
    refused(&r, "DSK-15", "observation with no desk item");
    // F-04 e: one events row for each exec, override and promote.
    let n = |k: &str| sql_count(&s, &format!("SELECT COUNT(*) FROM events WHERE kind='{k}'"));
    assert_eq!(
        (n("desk_exec"), n("desk_override"), n("desk_promote")),
        (2, 2, 1)
    );
}

#[test]
fn f94_failed_inverse_freezes_dependents_until_the_recovery_item_is_answered() {
    let s = Sandbox::new();
    s.init_sandbox();
    active_slice(&s, 22, |i| {
        if i == 22 {
            json!({"depends_on": ["DESK-21"]})
        } else {
            json!({})
        }
    });
    exec(&s, "DESK-21", "e1", "rev-1").assert_ok("exec");
    rusqlite::Connection::open(s.home().join("rolekit.db"))
        .unwrap()
        .execute("DELETE FROM desk_jobs WHERE key='DESK-21'", [])
        .unwrap();
    for _ in 0..2 {
        let r = s.run(&[
            "desk",
            "override",
            "--scope",
            "client-a",
            "--idempotency-key",
            "e1",
            "--answer",
            "no",
        ]);
        refused(&r, "DSK-24", "inverse fails");
    }
    let answer = |key: &str| {
        s.run(&[
            "desk", "answer", "--scope", "client-a", "--key", key, "--choice", "0",
        ])
    };
    refused(&answer("DESK-22"), "DSK-24", "dependent is frozen");
    let q = "SELECT COUNT(*) FROM desk_items WHERE key LIKE 'RECOVERY-%'";
    assert_eq!(sql_count(&s, q), 1);
    answer("RECOVERY-DESK-21").assert_ok("recovery answered");
    answer("DESK-22").assert_ok("freeze ended");
}

#[test]
fn f101_check_turn_passes_plain_turns_and_converts_structured_asks() {
    let s = Sandbox::new();
    s.init_sandbox();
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
    turn("plain.txt", "Build green. No questions.").assert_ok("plain turn");
    let q = turn("q.txt", "Should we ship tonight?");
    refused(&q, "DSK-26", "free-text question");
    let body = std::fs::read_to_string(payload(&s, "turnask", json!({}))).unwrap();
    let r = turn("ask.json", &body);
    r.assert_ok("structured ask");
    assert!(r.out.contains("DESK-1"), "{}", r.out);
}

#[test]
fn f104_widening_rule_needs_a_recorded_owner_approval() {
    let s = Sandbox::new();
    s.init_sandbox();
    let rule = |extra: &[&str]| {
        let mut a = vec![
            "desk",
            "advisor",
            "rule",
            "--scope",
            "client-a",
            "--slice",
            "proj-a:x",
            "--direction",
            "widen",
        ];
        a.extend_from_slice(extra);
        s.run(&a)
    };
    assert_eq!(
        rule(&["--owner-approved"]).code,
        1,
        "unknown option is usage"
    );
    refused(&rule(&["--approval", "999"]), "DSK-17", "no approval row");
    create(&s, &payload(&s, "m", json!({}))).assert_ok("migrate");
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    let ask = s.write_file("ask7.txt", "widen desk-rule:proj-a:x");
    db.execute(
        "INSERT INTO messages (id, kind, from_role, scope, generation, status, payload_path, created_at)
         VALUES (7, 'ask', 'pm+a', 'client-a', 0, 'approved', ?1, '2026-01-31T12:00:00Z')",
        [ask.to_str().unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO approvals (ask_id, message_id, payload_sha256, source_revision, created_at)
         VALUES (7, 7, ?1, 'rev-1', '2026-01-31T12:00:00Z')",
        [{
            use sha2::Digest as _;
            sha2::Sha256::digest(b"widen desk-rule:proj-a:x")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        }],
    )
    .unwrap();
    rule(&["--approval", "7"]).assert_ok("recorded owner approval");
}

/// The six-roles preset as shipped (its `desk` section names `chief-of-staff` and project `default`).
const SIX_ROLES: &str = include_str!("../../../presets/six-roles.json");

#[test]
fn f91_six_roles_preset_desk_section_drives_admission() {
    let s = Sandbox::new();
    s.init_sandbox();
    s.write_file("roster.json", SIX_ROLES);
    for cmd in [&["list"][..], &["tick"][..]] {
        s.run(cmd)
            .assert_ok(&format!("{cmd:?} with a desk section"));
    }
    // The owner role of the roster creates in the roster project; no code default applies.
    let p = payload(&s, "a", json!({"scope": "client-a", "project": "default"}));
    let r = s.run_as(
        &session_on(&s, "chief-of-staff", "client-a", "default"),
        &["desk", "create", "--payload", &p],
    );
    r.assert_ok("chief-of-staff creates in the preset project");
    // A code-default project is no longer valid; the refusal names the roster section.
    let p = payload(&s, "b", json!({"scope": "client-a", "project": "proj-a"}));
    let r = s.run(&["desk", "create", "--payload", &p]);
    refused(&r, "DSK-8", "code default project");
    assert!(r.combined().contains("desk.projects"), "{}", r.combined());
}

#[test]
fn f96_drill_desk_flood_runs_steps_1_to_8_through_the_cli_path() {
    let s = Sandbox::new();
    s.init_sandbox();
    let r = s.run(&["drill", "desk-flood"]);
    r.assert_ok("drill desk-flood");
    for n in 1..=8 {
        assert!(
            r.out.contains(&format!("desk-flood step {n} passed")),
            "step {n} missing in\n{}",
            r.combined()
        );
    }
    assert!(
        r.out.contains("1000 creates"),
        "no 1000-creates line:\n{}",
        r.out
    );
}

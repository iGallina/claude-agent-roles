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
  "provider_model_map": {"provider-a": {"options": []}}}"#;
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
    if !s.home().join("roster.json").exists() {
        s.write_file("roster.json", ROSTER);
    }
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
    assert!(r.code == 0, "spawn {role}: {}", r.combined());
    r.assert_ok(&format!("spawn {role}"));
    r.out
        .split_whitespace()
        .find_map(|w| w.strip_prefix("session="))
        .expect("spawn prints session=<id>")
        .to_string()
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

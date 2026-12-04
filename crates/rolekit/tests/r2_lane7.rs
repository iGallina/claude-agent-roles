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
    assert_eq!(r.code, 2, "{ctx}: expected exit 2, got {}\n{}", r.code, r.combined());
    assert!(r.combined().contains(id), "{ctx}: no {id} in\n{}", r.combined());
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
    s.write_file(&format!("{name}.json"), &p.to_string()).to_string_lossy().into_owned()
}

fn items(s: &Sandbox) -> Vec<Value> {
    let r = s.run(&["desk", "list", "--all", "--json"]);
    r.assert_ok("desk list");
    serde_json::from_str::<Value>(&r.out).unwrap()["items"].as_array().unwrap().clone()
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
    s.run(&["desk", "list"]).assert_ok("list with desk.delivery");
    s.run(&["tick"]).assert_ok("tick with desk.delivery");
    let r = s.run(&["desk", "deliver", "--now", "2026-01-31T09:00:00Z"]);
    r.assert_ok("deliver");
    assert!(r.out.contains("delivered") || r.out.contains("decisions"), "{}", r.out);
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
    s.run(&["desk", "create", "--payload", &p]).assert_ok("create");
    s.run(&["desk", "close", "--key", "DESK-1", "--outcome", "SECRET_A"]).assert_ok("close");
    let all = db_bytes(&s);
    for secret in ["SECRET_D", "SECRET_O", "SECRET_L", "SECRET_K", "SECRET_N", "SECRET_A", "@payload:bad"] {
        assert!(!contains(&all, secret), "{secret} is in rolekit.db");
    }
    let it = &items(&s)[0];
    assert_eq!(it["title"], "@payload:bad");
    assert_eq!(it["description"], "SECRET_D");
    assert_eq!(it["outcome"], "SECRET_A");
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
         VALUES (?1, ?1, 'abc', 'rev-1', '2026-01-31T12:00:00Z')",
        [id],
    )
    .unwrap();
}

fn widen(s: &Sandbox, slice: &str, approval: &str) -> Run {
    s.run(&["desk", "advisor", "rule", "--scope", "client-a", "--slice", slice,
            "--direction", "widen", "--approval", approval])
}

#[test]
fn f104_an_approval_is_bound_to_its_slice_and_used_once() {
    let s = with_roster();
    s.run(&["desk", "create", "--payload", &payload(&s, "m", json!({}))]).assert_ok("migrate");
    approve_ask(&s, 7, "deploy the build");
    refused(&widen(&s, "proj-a:x", "ASK-7"), "DSK-17", "unrelated approval");
    approve_ask(&s, 8, "widen desk-rule:proj-a:x");
    widen(&s, "proj-a:x", "ASK-8").assert_ok("approval of the slice");
    refused(&widen(&s, "proj-a:x", "ASK-8"), "DSK-17", "approval used twice");
    refused(&widen(&s, "proj-a:y", "ASK-8"), "DSK-17", "approval of another slice");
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
    caps_roster(&s, json!({"per_role": 1000, "per_project": 1000, "burst": 1000}));
    for n in 0..40 {
        s.run(&["desk", "create", "--payload", &payload(&s, &format!("q{n}"), json!({}))])
            .assert_ok("create");
    }
    let queued = |s: &Sandbox| items(s).iter().filter(|i| i["queued"] == true).count();
    assert_eq!(queued(&s), 30, "10 admitted, 30 queued at T0");
    s.set_now("2026-02-01T12:00:01Z");
    s.run(&["tick"]).assert_ok("tick");
    let left = queued(&s);
    assert!(left >= 20, "at most 10 promoted in one tick, {left} left queued");
}

#[test]
fn n15_caps_count_inside_the_scope_of_the_item() {
    let s = Sandbox::new();
    s.init_sandbox();
    caps_roster(&s, json!({"per_role": 3, "per_project": 3, "burst": 1000}));
    for n in 0..3 {
        s.run(&["desk", "create", "--payload",
                &payload(&s, &format!("b{n}"), json!({"scope": "client-b"}))])
            .assert_ok("client-b create");
    }
    let r = s.run(&["desk", "create", "--payload", &payload(&s, "a0", json!({}))]);
    r.assert_ok("client-a create");
    let a = items(&s).into_iter().find(|i| i["scope"] == "client-a").unwrap();
    assert_eq!(a["queued"], false, "client-b items fill no slot of client-a");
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
    assert!(!creators.iter().any(|c| c == "project-manager"), "{creators:?}");
}

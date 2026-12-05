//! Round 4, lane 3 (spawn admission and presets): one red test for each id. Each test drives the
//! `rolekit` binary on a LIVE home (no `--sandbox`: the sandbox returns Ok before the operator check).
//! Offline: temp home, the fake runner, a fixed clock.
#![allow(dead_code)]

#[path = "accept/mod_a.rs"]
mod mod_a;

use mod_a::Sandbox;
use serde_json::{Value, json};
use std::fs;

const SOLO: &str = include_str!("../../../presets/solo.json");
const SIX: &str = include_str!("../../../presets/six-roles.json");

/// A live home (token present, no sandbox mark) with `roster` written and the store opened.
fn live(roster: &str) -> Sandbox {
    let s = Sandbox::bare();
    s.ok(&["init"]);
    fs::write(s.home().join("roster.json"), roster).unwrap();
    s
}

fn leases(s: &Sandbox) -> i64 {
    s.count("leases", "1=1")
}

fn default_pool(s: &Sandbox) {
    s.ok(&[
        "pool",
        "upsert",
        "default",
        "--provider",
        "default",
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        "5",
    ]);
}

fn bind(s: &Sandbox, key: &str) -> String {
    let sid = s.fake_spawn(&[&format!("role={key}"), "scope=default"]);
    s.ok(&["set", key, &sid, "--name", key, "--desc", "r4 test"]);
    sid
}

// ---- G-07 -------------------------------------------------------------------------------------

#[test]
fn g07_spawn_by_a_lease_that_set_made_exits_0() {
    let s = live(SOLO);
    default_pool(&s);
    let owner = bind(&s, "owner-desk");
    let r = s.as_session(&owner, &["spawn", "--role", "task-worker+c"]);
    assert_eq!(
        r.code,
        0,
        "G-07: a set lease (NULL parents) can spawn:\n{}",
        r.all()
    );
    assert_eq!(s.count("leases", "role_key = 'task-worker+c'"), 1);
}

#[test]
fn g07_spawn_onto_a_held_role_exits_2_not_1() {
    let s = live(SOLO);
    default_pool(&s);
    let _owner = bind(&s, "owner-desk");
    let r = s.run(&["spawn", "--role", "owner-desk"]);
    assert_eq!(r.code, 2, "G-07: LSE-1 is a refusal (exit 2):\n{}", r.all());
    assert!(r.all().contains("LSE-1"), "{}", r.all());
}

// ---- G-08 -------------------------------------------------------------------------------------

#[test]
fn g08_solo_spawn_of_a_bare_ephemeral_role_is_refused_key_4() {
    let s = live(SOLO);
    default_pool(&s);
    let r = s.run(&["spawn", "--role", "task-worker"]);
    assert_eq!(
        r.code,
        2,
        "G-08: an ephemeral role needs a task part:\n{}",
        r.all()
    );
    assert!(r.all().contains("KEY-4"), "{}", r.all());
    assert_eq!(leases(&s), 0);
}

#[test]
fn g08_solo_spawn_of_a_perennial_role_with_a_part_is_refused_key_4() {
    let s = live(SOLO);
    default_pool(&s);
    let r = s.run(&["spawn", "--role", "owner-desk+extra"]);
    assert_eq!(r.code, 2, "G-08: owner-desk takes no area:\n{}", r.all());
    assert!(r.all().contains("KEY-4"), "{}", r.all());
    assert_eq!(leases(&s), 0);
}

#[test]
fn g08_a_perennial_role_that_needs_an_area_is_refused_bare() {
    let s = live(SIX);
    default_pool(&s);
    let r = s.run(&["spawn", "--role", "project-manager"]);
    assert_eq!(r.code, 2, "G-08: area_required:\n{}", r.all());
    assert!(r.all().contains("KEY-4"), "{}", r.all());
    assert_eq!(leases(&s), 0);
}

// ---- G-06 -------------------------------------------------------------------------------------

#[test]
fn g06_both_presets_give_each_ephemeral_role_a_done_when() {
    for text in [SOLO, SIX] {
        let doc: Value = serde_json::from_str(text).unwrap();
        for (name, role) in doc["roles"].as_object().unwrap() {
            if role["kind"] == "ephemeral" {
                assert!(
                    role["done_when"]
                        .as_str()
                        .is_some_and(|c| !c.trim().is_empty()),
                    "G-06: ephemeral role {name} has no done_when"
                );
            }
        }
    }
}

#[test]
fn g06_report_done_then_tick_archives_the_ephemeral_role() {
    let s = live(SOLO);
    default_pool(&s);
    let owner = bind(&s, "owner-desk");
    s.ok_as(&owner, &["spawn", "--role", "task-worker+x"]);
    let kids = s.sessions(&["role=task-worker+x"]);
    assert_eq!(kids.len(), 1, "{kids:?}");
    let p = s.file("report.md", "finished");
    let r = s.as_session(&kids[0], &["report", "--status", "DONE", "--payload", &p]);
    assert_eq!(r.code, 0, "{}", r.all());
    let t = s.ok(&["tick"]);
    assert!(
        t.out.contains("ARCHIVED task-worker+x"),
        "G-06: tick archives the finished worker:\n{}",
        t.all()
    );
}

// ---- F-51 -------------------------------------------------------------------------------------

fn seed_overflow(s: &Sandbox, scope: &str) {
    use rolekit::desk::fields::{DeskItem, Door, Evidence, Kind, State};
    // A live home ignores `ROLEKIT_NOW` (only a sandbox takes the injected clock): seed at real time.
    let now = rolekit::clock::parse_rfc3339(&rolekit::clock::now().unwrap()).unwrap();
    let conn = rolekit::pools::open_db(s.home()).unwrap();
    for i in 1..=12 {
        let item = DeskItem {
            key: format!("DESK-B-{i}"),
            scope: scope.into(),
            project: "proj-a".into(),
            kind: Kind::Decision,
            state: State::OwnerQueue,
            title: format!("Item {i}"),
            description: "desc".into(),
            options: vec![],
            recommended: 0,
            door: Door::OneWay,
            priority: Some(1),
            due_at: None,
            latest_safe_answer_at: None,
            assignee: "owner".into(),
            reporter: "pm+b".into(),
            labels: vec![],
            notes: String::new(),
            est_minutes: None,
            links: vec![],
            dedupe_key: format!("dk-b-{i}"),
            origin_order_id: Some(format!("ord-{i}")),
            filter_evidence: Some(Evidence::OwnerOnly),
            filter_ref: Some("deploy".into()),
            created_at: now,
            arrived_at: None,
            updated_at: now,
            waiters: vec![],
            queued: false,
            source_revision: "rev1".into(),
            reached_owner_at: None,
            closed_at: None,
            closed_by_owner: false,
            outcome: None,
            owner_override: false,
            expires_at: None,
            money: false,
            lookup_ran: false,
        };
        conn.execute(
            "INSERT INTO desk_items (key, scope, dedupe_key, state, data) VALUES (?1, ?2, ?3, 'OwnerQueue', ?4)",
            rusqlite::params![item.key, item.scope, item.dedupe_key, serde_json::to_string(&item).unwrap()],
        )
        .unwrap();
    }
}

fn no_scope_roster() -> String {
    json!({
        "roles": {
            "owner-desk": {"kind": "perennial", "may_spawn": ["worker"], "provider": "provider-a", "pool": "pool-a"},
            "worker": {"kind": "ephemeral", "may_spawn": [], "provider": "provider-a", "pool": "pool-a", "unattended": false}
        },
        "provider_model_map": {"provider-a": {"options": []}}
    })
    .to_string()
}

#[test]
fn f51_role_with_no_scope_is_not_refused_by_the_overflow_of_another_client() {
    let s = live(&no_scope_roster());
    s.ok(&[
        "pool",
        "upsert",
        "pool-a",
        "--provider",
        "provider-a",
        "--scope",
        "default",
        "--allowed-scopes",
        "default,client-b",
        "--wip-limit",
        "5",
    ]);
    seed_overflow(&s, "client-b");
    let r = s.run(&["spawn", "--role", "worker+a1"]);
    assert_eq!(
        r.code,
        0,
        "F-51: client-b overflow must not block default:\n{}",
        r.all()
    );
    let r = s.run(&["spawn", "--role", "worker+a2", "--scope", "client-b"]);
    assert_eq!(r.code, 2, "control: client-b is refused:\n{}", r.all());
    assert!(
        r.err.contains("refused") && !r.out.contains("refused"),
        "F-51: a real refusal goes to stderr:\n{}",
        r.all()
    );
}

// ---- F-46 -------------------------------------------------------------------------------------

#[test]
fn f46_a_young_observed_prompt_keeps_its_call_when_the_detail_later_ages_it() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let worker = s.delegate(&pm, "worker+w");
    let p = s.home().join("fake-runner.json");
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
    doc["agents"][&worker]["open_prompt_age_secs"] = json!(660);
    doc["events"] = json!([{
        "kind": "permission_prompt", "session": worker, "age_secs": 120, "call": "call-x"
    }]);
    fs::write(&p, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    s.ok(&["tick", "--now", "2026-01-31T12:11:00Z"]);
    let rows = s.sql("SELECT payload_path FROM messages WHERE report_state = 'BLOCKED'");
    assert_eq!(rows.len(), 1, "{rows:?}");
    let body = fs::read_to_string(rows[0]["payload_path"].as_str().unwrap()).unwrap_or_default();
    assert!(
        body.contains("call-x") && !body.contains("permission-prompt"),
        "F-46: the row stores the observed call:\n{body}"
    );
}

// ---- F-07 / F-03 ------------------------------------------------------------------------------

#[test]
fn f07_spawn_of_a_key_with_a_double_dash_prints_key_1_only() {
    let s = live(SOLO);
    let r = s.run(&["spawn", "--role", "task-worker+a--b"]);
    let all = r.all();
    assert!(all.contains("refused KEY-1:"), "F-07:\n{all}");
    assert!(!all.contains("KEY-3: KEY-1"), "F-07: no doubled id:\n{all}");
    assert_eq!(r.code, 2, "{all}");
}

#[test]
fn f03_guard_refusal_names_a_command_a_session_may_run() {
    let s = live(SOLO);
    let r = s.as_session(
        "00000000-0000-4000-8000-000000000001",
        &["guard", "read", "x"],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(
        !r.all().contains("rolekit set"),
        "F-03: `set` is an operator verb; a session may not run it:\n{}",
        r.all()
    );
}

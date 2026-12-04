//! Round 2, lane 5 (lifecycle and spawn admission). Every test drives the `rolekit` binary:
//! the setup may use the library, the thing under test never does.
mod common;
use common::Box_;
use rolekit::runner::{Fake, Runner};
use serde_json::Value;
use std::path::Path;

const SOLO: &str = include_str!("../../../presets/solo.json");

/// Write `roster.json` from the built-in preset after `edit` changed it.
fn roster(b: &Box_, edit: impl FnOnce(&mut Value)) {
    let mut v: Value = serde_json::from_str(SOLO).unwrap();
    edit(&mut v);
    std::fs::write(
        b.path().join("roster.json"),
        serde_json::to_string_pretty(&v).unwrap(),
    )
    .unwrap();
}

/// A live fake session holding an active lease of `role` (scope `sandbox`).
fn hold(b: &Box_, role: &str) -> String {
    let id = Fake::persisted(b.path())
        .unwrap()
        .spawn(&[format!("role={role}")])
        .unwrap();
    b.db()
        .execute(
            "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at)
             VALUES(?1,1,'active',?2,'operator','operator','sandbox','2026-01-31T12:00:00Z')",
            [role, &id],
        )
        .unwrap();
    id
}

fn world(home: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(home.join("fake-runner.json")).unwrap()).unwrap()
}

/// Ids of the live agents in the fake world.
fn live(home: &Path) -> Vec<String> {
    world(home)["agents"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, a)| a["archived"] != Value::Bool(true))
        .map(|(k, _)| k.clone())
        .collect()
}

/// The newest live agent that is not `old`.
fn new_holder(home: &Path, old: &str) -> Value {
    let w = world(home);
    let (_, a) = w["agents"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, a)| k.as_str() != old && a["archived"] != Value::Bool(true))
        .next_back()
        .expect("a new live holder");
    a.clone()
}

fn pool(b: &Box_) {
    b.db()
        .execute(
            "INSERT INTO pools (name, provider, account, scope, allowed_scopes, wip_limit, active_wip, updated_at)
             VALUES ('default','default','acct-1','default','[\"default\"]',4,0,'2026-01-31T12:00:00Z')",
            [],
        )
        .unwrap();
}

fn event_count(b: &Box_, kind: &str) -> i64 {
    b.db()
        .query_row("SELECT count(*) FROM events WHERE kind = ?1", [kind], |r| {
            r.get(0)
        })
        .unwrap()
}

// N-09: `tick` rotates a holder whose runner reports a context above the budget. The cli runner
// reports the size of the inbox file; no fake world file exists.
#[test]
fn n09_tick_reads_the_context_size_from_the_runner() {
    let b = Box_::sandbox();
    roster(&b, |v| {
        v["roles"]["owner-desk"]["context_budget"] = 100.into();
    });
    let cli = [("ROLEKIT_RUNNER", "cli"), ("ROLEKIT_CLI_CMD", "sleep 60")];
    let adapter = rolekit::adapters::cli::CliAdapter::new_persistent(
        &b.path().join("cli-runner"),
        vec!["sleep".into(), "60".into()],
    )
    .unwrap();
    use rolekit::adapters::Adapter;
    let sid = adapter
        .spawn(&rolekit::adapters::SpawnSpec {
            role: "owner-desk".into(),
            labels: vec![
                "role=owner-desk".into(),
                "spawned_by_role=operator".into(),
                "scope=sandbox".into(),
            ],
            ..Default::default()
        })
        .unwrap();
    adapter.send(&sid, &"x".repeat(4000)).unwrap();
    b.db()
        .execute(
            "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at)
             VALUES('owner-desk',1,'active',?1,'operator','operator','sandbox','2026-01-31T12:00:00Z')",
            [&sid],
        )
        .unwrap();
    let r = b.run_at(common::T0, &["tick"], &cli);
    assert!(!b.path().join("fake-runner.json").exists());
    let top: i64 = b
        .db()
        .query_row(
            "SELECT max(generation) FROM leases WHERE role_key='owner-desk'",
            [],
            |x| x.get(0),
        )
        .unwrap();
    // Stop every child before the assertion can fail.
    let cleanup = b.run_at(common::T0, &["archive", "--role", "owner-desk"], &cli);
    assert_eq!(cleanup.code, 0, "{}{}", cleanup.out, cleanup.err);
    assert!(r.out.contains("ROTATED owner-desk"), "{}{}", r.out, r.err);
    assert_eq!(top, 2);
}

// F-63a: the new holder starts with the provider, model, options, preset and a prompt path.
#[test]
fn f63a_rotation_starts_the_new_holder_with_the_full_spec() {
    let b = Box_::sandbox();
    roster(&b, |v| {
        let r = &mut v["roles"]["owner-desk"];
        r["provider"] = "default".into();
        r["model"] = "model-1".into();
        r["options"] = serde_json::json!({"effort": "high"});
        r["permission_preset"] = "owner-desk".into();
    });
    let old = hold(&b, "owner-desk");
    let r = b.run(&["rotate", "--role", "owner-desk"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let spec = &new_holder(b.path(), &old)["spec"];
    assert_eq!(spec["provider"], "default", "{spec}");
    assert_eq!(spec["model"], "model-1", "{spec}");
    assert_eq!(spec["options"]["effort"], "high", "{spec}");
    assert_eq!(spec["preset"], "owner-desk", "{spec}");
    let prompt = spec["prompt_path"].as_str().unwrap();
    assert!(!prompt.is_empty() && Path::new(prompt).is_file(), "{spec}");
    assert!(
        std::fs::read_to_string(prompt)
            .unwrap()
            .contains("COLD START owner-desk generation 2")
    );
}

// N-11: a queued report reaches the new holder as the `deliver` text, once, with an event.
#[test]
fn n11_rotation_delivers_a_queued_row_with_payload_and_delivery_id() {
    let b = Box_::sandbox();
    let old = hold(&b, "owner-desk");
    b.db()
        .execute(
            "INSERT INTO messages(kind,from_role,to_role,scope,generation,status,payload_path,report_state,created_at)
             VALUES('report','task-worker+x','owner-desk','sandbox',1,'queued','/path/to/payload.md','DONE','2026-01-31T12:00:00Z')",
            [],
        )
        .unwrap();
    let r = b.run(&["rotate", "--role", "owner-desk"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let inbox: Vec<String> = new_holder(b.path(), &old)["inbox"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_string())
        .collect();
    let row = inbox
        .iter()
        .find(|t| t.contains("rolekit row 1 "))
        .unwrap_or_else(|| panic!("no deliver text: {inbox:?}"));
    assert!(row.contains("payload=/path/to/payload.md"), "{row}");
    assert!(row.contains("delivery=1-g2"), "{row}");
    assert!(row.contains("rolekit ack --id 1"), "{row}");
    assert_eq!(event_count(&b, "delivered"), 1);
    // `deliver` finds the row delivered and sends nothing more.
    let d = b.run(&["deliver"]);
    assert_eq!(d.code, 0, "{}{}", d.out, d.err);
    assert_eq!(event_count(&b, "delivered"), 1, "{}{}", d.out, d.err);
}

// F-64: a key whose lease is `rotating` refuses a spawn.
#[test]
fn f64_spawn_refuses_a_key_in_rotation() {
    let b = Box_::sandbox();
    pool(&b);
    let holder = Fake::persisted(b.path())
        .unwrap()
        .spawn(&["role=task-worker+x".into()])
        .unwrap();
    b.db()
        .execute(
            "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at)
             VALUES('task-worker+x',1,'rotating',?1,'operator','operator','default','2026-01-31T12:00:00Z')",
            [&holder],
        )
        .unwrap();
    let r = b.run(&["spawn", "--role", "task-worker+x"]);
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(r.out.contains("LSE-1"), "{}{}", r.out, r.err);
    assert_eq!(live(b.path()), vec![holder], "no second session");
}

// F-64: a store fault after the adapter spawn leaves no live session.
#[test]
fn f64_store_fault_after_spawn_leaves_no_live_session() {
    let b = Box_::sandbox();
    pool(&b);
    b.db()
        .execute_batch(
            "CREATE TRIGGER fault_lease BEFORE INSERT ON leases BEGIN SELECT RAISE(ABORT, 'injected fault'); END;",
        )
        .unwrap();
    let r = b.run(&["spawn", "--role", "task-worker+x"]);
    assert_ne!(r.code, 0, "{}{}", r.out, r.err);
    let w = b.path().join("fake-runner.json");
    assert!(!w.exists() || live(b.path()).is_empty(), "{}", r.err);
}

// F-63c: an unattended role whose preset names a roster role (not a preset) is refused.
#[test]
fn f63c_unattended_role_with_a_roster_role_as_preset_is_refused() {
    let b = Box_::sandbox();
    pool(&b);
    roster(&b, |v| {
        v["roles"]["task-worker"]["permission_preset"] = "owner-desk".into();
    });
    let r = b.run(&["spawn", "--role", "task-worker+x"]);
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(r.out.contains("SPN-5"), "{}{}", r.out, r.err);
}

// F-06: the pool binding of a spawned key carries a scope.
#[test]
fn f06_pool_leases_row_has_a_scope() {
    let b = Box_::sandbox();
    pool(&b);
    let r = b.run(&["spawn", "--role", "task-worker+x"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let scope: String = b
        .db()
        .query_row(
            "SELECT scope FROM pool_leases WHERE role_key='task-worker+x'",
            [],
            |x| x.get(0),
        )
        .expect("pool_leases has a scope column and a row");
    assert!(!scope.trim().is_empty());
}

// F-07: `rotate` parses its key as KEY-1 to KEY-3 do: an uppercase key is KEY-3.
#[test]
fn f07_rotate_names_key_3_for_an_uppercase_key() {
    let b = Box_::sandbox();
    let r = b.run(&["rotate", "--role", "Pm+x"]);
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(r.err.contains("KEY-3"), "{}", r.err);
}

// F-01 text: the LIF-1 refusal names no way to drop the session variable.
#[test]
fn f01_refusal_does_not_teach_dropping_the_session() {
    let b = Box_::sandbox();
    let holder = hold(&b, "owner-desk");
    for verb in ["rotate", "archive"] {
        let r = b.run_at(
            common::T0,
            &[verb, "--role", "owner-desk"],
            &[("ROLEKIT_SESSION", &holder)],
        );
        assert_eq!(r.code, 2, "{}{}", r.out, r.err);
        assert!(r.err.contains("LIF-1"), "{}", r.err);
        assert!(!r.err.contains("unset"), "{}", r.err);
    }
}

// F-04: a rotation and an archive write `events` rows.
#[test]
fn f04_rotate_and_archive_write_events() {
    let b = Box_::sandbox();
    hold(&b, "owner-desk");
    let r = b.run(&["rotate", "--role", "owner-desk"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(event_count(&b, "lease_rotated"), 1);
    let a = b.run(&["archive", "--role", "owner-desk"]);
    assert_eq!(a.code, 0, "{}{}", a.out, a.err);
    assert!(event_count(&b, "lease_archived") + event_count(&b, "lease_retired") >= 1);
}

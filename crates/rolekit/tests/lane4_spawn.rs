//! Council fix lane 4: spawn admission and roster (F-61 to F-65, F-23 spawn part, F-91 roster part).
mod common;
use common::Box_;
use serde_json::{Value, json};

const T: &str = "2026-01-31T12:00:00Z";

fn pool(b: &Box_, name: &str, provider: &str, limit: i64) {
    b.db()
        .execute(
            "INSERT INTO pools(name,provider,account,scope,allowed_scopes,wip_limit,active_wip,updated_at)
             VALUES(?1,?2,'test','default','[\"default\",\"sandbox\"]',?3,0,?4)",
            rusqlite::params![name, provider, limit, T],
        )
        .unwrap();
}

fn roster(b: &Box_, v: Value) {
    std::fs::write(b.path().join("roster.json"), v.to_string()).unwrap();
}

fn base_roster(model: &str, models: Value, preset: &str) -> Value {
    json!({
        "roles": {
            "worker": {"kind":"ephemeral","provider":"prov","model":model,"pool":"build",
                       "scope":"default","unattended":true,"permission_preset":preset}
        },
        "provider_model_map": {"prov": {"options": [], "models": models}}
    })
}

fn spawn(b: &Box_, role: &str) -> common::Run {
    b.run(&["spawn", "--role", role])
}

#[test]
fn f61_archive_frees_the_wip_slot() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 2);
    roster(&b, base_roster("", json!([]), "worker"));
    for k in ["worker+a", "worker+b"] {
        let r = spawn(&b, k);
        assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    }
    let r = spawn(&b, "worker+c");
    assert_eq!(r.code, 2, "limit reached: {}", r.out);
    for k in ["worker+a", "worker+b"] {
        let r = b.run(&["archive", "--role", k]);
        assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    }
    let r = spawn(&b, "worker+c");
    assert_eq!(r.code, 0, "after 2 archives: {}{}", r.out, r.err);
}

#[test]
fn f62_role_model_listed_in_the_map_is_admitted() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster(&b, base_roster("m1", json!(["m1"]), "worker"));
    let r = spawn(&b, "worker+x");
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    roster(&b, base_roster("zz", json!(["m1"]), "worker"));
    let r = spawn(&b, "worker+y");
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("SPN-3"), "{}", r.err);
}

#[test]
fn f62_sandbox_spawn_uses_the_roster_of_list() {
    let b = Box_::sandbox();
    pool(&b, "default", "default", 5);
    let r = spawn(&b, "task-worker+x");
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
}

#[test]
fn f62_both_presets_pass_their_own_spawn_rules() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
    for (file, caller_type, child) in [
        ("solo.json", "owner-desk", "task-worker+x"),
        ("six-roles.json", "chief-of-staff", "account-manager+x"),
    ] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let roles = &v["roles"];
        // every role names a provider, a pool, may_spawn, a parent for a child role
        for (name, r) in roles.as_object().unwrap() {
            assert!(r.get("provider").is_some(), "{file}:{name} has no provider");
            assert!(r.get("pool").is_some(), "{file}:{name} has no pool");
            assert!(
                r.get("may_spawn").is_some(),
                "{file}:{name} has no may_spawn"
            );
        }
        assert!(
            !roles[caller_type]["may_spawn"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            v["provider_model_map"].is_object(),
            "{file}: no provider_model_map"
        );
        let b = Box_::bare();
        std::fs::write(b.path().join("roster.json"), text).unwrap();
        let prov = roles[child.split('+').next().unwrap()]["provider"]
            .as_str()
            .unwrap();
        let pname = roles[child.split('+').next().unwrap()]["pool"]
            .as_str()
            .unwrap();
        assert_eq!(b.run(&["init", "--sandbox"]).code, 0);
        pool(&b, pname, prov, 5);
        let r = spawn(&b, child);
        assert_eq!(r.code, 0, "{file}: {}{}", r.out, r.err);
    }
}

#[test]
fn f63_unattended_role_with_unknown_preset_is_refused() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster(&b, base_roster("", json!([]), "ghost"));
    let r = spawn(&b, "worker+x");
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(r.err.contains("SPN-5"), "{}", r.err);
}

#[test]
fn f64_two_spawns_of_one_key_make_one_lease() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster(&b, base_roster("", json!([]), "worker"));
    let bin = env!("CARGO_BIN_EXE_rolekit");
    let kids: Vec<_> = (0..2)
        .map(|_| {
            std::process::Command::new(bin)
                .args(["spawn", "--role", "worker+x"])
                .env_clear()
                .env("HOME", b.user.path())
                .env("ROLEKIT_HOME", b.path())
                .env("ROLEKIT_NOW", T)
                .spawn()
                .unwrap()
        })
        .collect();
    for mut k in kids {
        let _ = k.wait();
    }
    let n: i64 = b
        .db()
        .query_row(
            "SELECT count(*) FROM leases WHERE role_key='worker+x' AND state='active'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "one active lease");
    let live = std::fs::read_to_string(b.path().join("fake-runner.json")).unwrap();
    let w: Value = serde_json::from_str(&live).unwrap();
    let live_n = w["agents"]
        .as_object()
        .unwrap()
        .values()
        .filter(|a| a["archived"] == false)
        .count();
    assert_eq!(live_n, 1, "one live session, no session without a lease");
}

#[test]
fn f64_pool_at_limit_minus_one_admits_one_of_two_keys() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 1);
    roster(&b, base_roster("", json!([]), "worker"));
    let bin = env!("CARGO_BIN_EXE_rolekit");
    let kids: Vec<_> = ["worker+a", "worker+b"]
        .iter()
        .map(|k| {
            std::process::Command::new(bin)
                .args(["spawn", "--role", k])
                .env_clear()
                .env("HOME", b.user.path())
                .env("ROLEKIT_HOME", b.path())
                .env("ROLEKIT_NOW", T)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut k in kids {
        let _ = k.wait();
    }
    let n: i64 = b
        .db()
        .query_row(
            "SELECT count(*) FROM leases WHERE state='active'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn f65_accepted_spawn_has_a_delivery_record_and_sender_generation() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster(&b, base_roster("", json!([]), "worker"));
    let r = spawn(&b, "worker+x");
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let db = b.db();
    let (id, generation): (i64, Option<i64>) = db
        .query_row(
            "SELECT id, generation FROM messages WHERE kind='delegate' AND to_role='worker+x'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let records: i64 = db
        .query_row(
            "SELECT count(*) FROM message_records WHERE message_id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(records >= 1, "a delivery record for the delegate row");
    // the sender is the operator: generation of the sender, not of the child (child gen is 1 here,
    // an operator has no lease: the row must carry no child generation)
    assert!(
        generation.is_none() || generation == Some(0),
        "sender generation, got {generation:?}"
    );
}

#[test]
fn f23_spawn_re_row_a_keeps_origin_a_with_a_newer_order_b() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    let mut ro = base_roster("", json!([]), "worker");
    ro["roles"]["pm"] = json!({"kind":"perennial","provider":"prov","pool":"build","may_spawn":["worker"],"area_required":false});
    roster(&b, ro);
    let sid = format!("{:08x}-1111-4111-8111-{:012x}", 1, 1);
    let sid = sid.as_str();
    let db = b.db();
    db.execute(
        "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope)
         VALUES('pm+p',3,'active',?1,'operator','operator','default')",
        [sid],
    )
    .unwrap();
    let ins = |orig: Option<&str>, at: &str| {
        db.execute(
            "INSERT INTO messages(idempotency_key,kind,from_role,to_role,reply_to_role,spawned_by_role,scope,generation,origin,door,decided,status,payload_path,due_at,created_at)
             VALUES(NULL,'delegate','operator','pm+p','operator','operator','default',3,?1,NULL,NULL,'acked',NULL,NULL,?2)",
            rusqlite::params![orig, at],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let oa = json!({"who":"o","at":T,"verbatim":"task A","source":"s"}).to_string();
    let ob = json!({"who":"o","at":T,"verbatim":"task B","source":"s"}).to_string();
    let row_a = ins(Some(&oa), "2026-01-31T11:00:00Z");
    ins(Some(&ob), "2026-01-31T11:30:00Z"); // a newer order with its own origin
    drop(db);
    let r = b.run_at(
        T,
        &["spawn", "--role", "worker+x", "--re", &row_a.to_string()],
        &[("ROLEKIT_SESSION", sid)],
    );
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let (o, g): (Option<String>, i64) = b
        .db()
        .query_row(
            "SELECT origin, generation FROM messages WHERE to_role='worker+x'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let o = o.unwrap_or_default();
    assert!(
        o.contains("task A") && !o.contains("task B"),
        "origin A, got {o}"
    );
    assert_eq!(
        g, 3,
        "the delegate row carries the sender generation (F-65)"
    );
    // a row that is not addressed to the caller is refused
    let r = b.run_at(
        T,
        &["spawn", "--role", "worker+y", "--re", "9999"],
        &[("ROLEKIT_SESSION", sid)],
    );
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
}

#[test]
fn f91_roster_with_a_desk_section_loads_everywhere() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    let mut ro = base_roster("", json!([]), "worker");
    ro["roles"]["owner"] = json!({"kind":"perennial"});
    ro["desk"] = json!({"owner_role":"worker","creators":["owner"],"projects":["p1"],
                        "caps":{"per_role":3}});
    roster(&b, ro);
    for args in [vec!["list"], vec!["tick"]] {
        let r = b.run(&args);
        assert_eq!(r.code, 0, "{args:?}: {}{}", r.out, r.err);
    }
    let r = b.run(&["report", "--status", "DONE"]);
    assert!(!r.err.contains("roster invalid"), "report: {}", r.err);
    let r = spawn(&b, "worker+x");
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
}

#[test]
fn f63_runner_receives_provider_model_options_preset_and_brief_path() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    let mut ro = base_roster("m1", json!(["m1"]), "worker");
    ro["provider_model_map"]["prov"]["options"] = json!(["effort"]);
    ro["roles"]["worker"]["options"] = json!({"effort": "high"});
    roster(&b, ro);
    let r = spawn(&b, "worker+x");
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let w: Value =
        serde_json::from_str(&std::fs::read_to_string(b.path().join("fake-runner.json")).unwrap())
            .unwrap();
    let spec = w["agents"].as_object().unwrap().values().next().unwrap()["spec"].clone();
    assert_eq!(spec["provider"], "prov", "{spec}");
    assert_eq!(spec["model"], "m1");
    assert_eq!(spec["options"]["effort"], "high");
    assert_eq!(spec["preset"], "worker");
    assert!(
        spec["prompt_path"]
            .as_str()
            .unwrap()
            .ends_with("worker_x-gen1.md"),
        "{spec}"
    );
}

#[test]
fn f04_pool_transitions_write_events_and_refusals_print_valid() {
    let b = Box_::sandbox();
    for args in [
        vec![
            "pool",
            "upsert",
            "p1",
            "--provider",
            "prov",
            "--scope",
            "default",
            "--allowed-scopes",
            "default",
            "--wip-limit",
            "2",
        ],
        vec!["pool", "close", "p1", "--until", "2026-01-31T15:00:00Z"],
        vec!["pool", "reopen", "p1"],
    ] {
        let r = b.run(&args);
        assert_eq!(r.code, 0, "{args:?}: {}{}", r.out, r.err);
    }
    let kinds = b.event_kinds();
    for k in ["pool-upsert", "pool-closed", "pool-reopened"] {
        assert!(kinds.iter().any(|x| x == k), "{k} in {kinds:?}");
    }
    roster(&b, base_roster("", json!([]), "ghost"));
    pool(&b, "build", "prov", 5);
    let r = spawn(&b, "worker+x");
    assert_eq!(r.code, 2);
    assert!(
        r.err.contains("SPN-5") && r.err.contains(". Valid: rolekit "),
        "{}",
        r.err
    );
}

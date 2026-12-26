//! Round 5, lane 3: spawn admission and lifecycle (H-02 scope, H-03 second site, H-05, H-06,
//! H-13, H-14). Each gate test drives the `rolekit` binary on a LIVE home (no `--sandbox`).
mod common;

use common::Box_;
use rolekit::runner::{Fake, Runner};
use rusqlite::params;
use serde_json::{Value, json};

const T: &str = "2026-01-31T12:00:00Z";
const CLIENT_A_TEXT: &str = "client-a verbatim must not cross the scope";
const CLIENT_B_TEXT: &str = "client-b origin stays in client-b";

fn live() -> Box_ {
    let b = Box_::bare();
    let r = b.run(&["init"]);
    assert_eq!(r.code, 0, "live init: {}{}", r.out, r.err);
    assert!(!b.path().join(".sandbox").exists(), "home must be live");
    b
}

fn write_roster(b: &Box_, doc: Value) {
    std::fs::write(b.path().join("roster.json"), doc.to_string()).unwrap();
}

fn insert_pool(b: &Box_, name: &str, scope: &str, allowed: &[&str], wip_limit: i64) {
    let allowed = serde_json::to_string(allowed).unwrap();
    b.db()
        .execute(
            "INSERT INTO pools(name,provider,account,scope,allowed_scopes,wip_limit,active_wip,updated_at)
             VALUES(?1,'prov','acct',?2,?3,?4,0,?5)",
            params![name, scope, allowed, wip_limit, T],
        )
        .unwrap();
}

fn fake_session(b: &Box_, role: &str, scope: &str) -> String {
    Fake::persisted(b.path())
        .unwrap()
        .spawn(&[format!("role={role}"), format!("scope={scope}")])
        .unwrap()
}

#[allow(clippy::too_many_arguments)]
fn insert_lease(
    b: &Box_,
    role: &str,
    generation: i64,
    state: &str,
    sid: &str,
    spawned_by: Option<&str>,
    reply_to: Option<&str>,
    scope: &str,
    done_when: Option<&str>,
) {
    b.db()
        .execute(
            "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,
                                reply_to_role,scope,done_when,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                role, generation, state, sid, spawned_by, reply_to, scope, done_when, T
            ],
        )
        .unwrap();
}

fn insert_origin_row(b: &Box_, to_role: &str, scope: &str, generation: i64, verbatim: &str) -> i64 {
    let origin = json!({"who":"operator","at":T,"verbatim":verbatim,"source":"test"}).to_string();
    let db = b.db();
    db.execute(
        "INSERT INTO messages(idempotency_key,kind,from_role,to_role,reply_to_role,spawned_by_role,
                              scope,generation,origin,door,decided,status,payload_path,due_at,created_at)
         VALUES(NULL,'delegate','operator',?1,'operator','operator',?2,?3,?4,NULL,NULL,'acked',NULL,NULL,?5)",
        params![to_role, scope, generation, origin, T],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn child_brief(b: &Box_, role: &str) -> String {
    let path: String = b
        .db()
        .query_row(
            "SELECT payload_path FROM messages WHERE kind='delegate' AND to_role=?1 ORDER BY id DESC LIMIT 1",
            [role],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::read_to_string(path).unwrap()
}

fn spawn_roster() -> Value {
    json!({
        "roles": {
            "pm": {"kind":"perennial","provider":"prov","model":"","pool":"pool-b",
                   "scope":"client-b","may_spawn":["worker"],"area_required":false},
            "worker": {"kind":"ephemeral","provider":"prov","model":"","pool":"pool-b",
                       "scope":"client-b","may_spawn":[],"unattended":true,
                       "permission_preset":"worker","area_required":true}
        },
        "provider_model_map": {"prov": {"options": [], "models": {}}}
    })
}

// ---------------------------------------------------------------- H-06 (high)

#[test]
fn h06_origin_is_scoped_on_spawn_and_re() {
    let b = live();
    write_roster(&b, spawn_roster());
    insert_pool(&b, "pool-b", "client-b", &["client-b"], 10);

    let old_sid = fake_session(&b, "pm+shared", "client-a");
    insert_lease(
        &b,
        "pm+shared",
        1,
        "active",
        &old_sid,
        Some("operator"),
        Some("operator"),
        "client-a",
        None,
    );
    let old_row = insert_origin_row(&b, "pm+shared", "client-a", 1, CLIENT_A_TEXT);
    b.db()
        .execute(
            "UPDATE leases SET state='retired' WHERE role_key='pm+shared' AND generation=1",
            [],
        )
        .unwrap();

    let sid = fake_session(&b, "pm+shared", "client-b");
    insert_lease(
        &b,
        "pm+shared",
        2,
        "active",
        &sid,
        Some("operator"),
        Some("operator"),
        "client-b",
        None,
    );

    // No --re: the client-a origin of the retired lease must not reach the client-b brief.
    let r = b.run_at(
        T,
        &["spawn", "--role", "worker+b"],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_eq!(r.code, 0, "spawn without --re: {}{}", r.out, r.err);
    let brief = child_brief(&b, "worker+b");
    assert!(
        !brief.contains(CLIENT_A_TEXT),
        "cross-scope origin leaked: {brief}"
    );

    // A client-b origin is still found and copied.
    let new_row = insert_origin_row(&b, "pm+shared", "client-b", 2, CLIENT_B_TEXT);
    let r = b.run_at(
        T,
        &["spawn", "--role", "worker+re", "--re", &new_row.to_string()],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_eq!(r.code, 0, "spawn with in-scope --re: {}{}", r.out, r.err);
    let brief = child_brief(&b, "worker+re");
    assert!(brief.contains(CLIENT_B_TEXT), "{brief}");
    assert!(!brief.contains(CLIENT_A_TEXT), "{brief}");

    // The old client-a row is not an order of this client-b lease.
    let r = b.run_at(
        T,
        &[
            "spawn",
            "--role",
            "worker+old",
            "--re",
            &old_row.to_string(),
        ],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_eq!(r.code, 2, "old-scope --re: {}{}", r.out, r.err);
    assert!(r.err.contains("ORG-2"), "{}", r.err);
    assert_eq!(
        b.db()
            .query_row(
                "SELECT count(*) FROM messages WHERE kind='delegate' AND to_role='worker+old'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap(),
        0,
        "a refused --re must start no child"
    );
}

// ---------------------------------------------------------------- H-02 scope part

#[test]
fn h02_pool_list_shows_only_pools_that_allow_the_caller_scope() {
    let b = live();
    insert_pool(&b, "pool-a", "client-a", &["client-a"], 5);
    insert_pool(&b, "pool-b", "client-b", &["client-b"], 5);
    let sid = fake_session(&b, "pm+b", "client-b");
    insert_lease(
        &b,
        "pm+b",
        1,
        "active",
        &sid,
        Some("operator"),
        Some("operator"),
        "client-b",
        None,
    );

    let r = b.run_at(T, &["pool", "list", "--json"], &[("ROLEKIT_SESSION", &sid)]);
    assert_eq!(r.code, 0, "pool list: {}{}", r.out, r.err);
    let pools: Value = serde_json::from_str(&r.out).unwrap();
    let names: Vec<&str> = pools
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["pool-b"], "client-a pool leaked: {}", r.out);
}

// ---------------------------------------------------------------- H-03 second site

#[test]
fn h03_spawn_cli_refuses_a_whitespace_only_session() {
    let b = live();
    write_roster(&b, spawn_roster());
    insert_pool(&b, "pool-b", "client-b", &["client-b"], 5);

    let r = b.run_at(
        T,
        &["spawn", "--role", "worker+b", "--scope", "client-b"],
        &[("ROLEKIT_SESSION", " ")],
    );
    assert_eq!(r.code, 2, "whitespace session: {}{}", r.out, r.err);
    assert!(r.err.contains("LSE-3"), "{}", r.err);
    assert_eq!(
        b.db()
            .query_row(
                "SELECT count(*) FROM leases WHERE role_key='worker+b'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap(),
        0,
        "a whitespace session must start no child"
    );
}

#[test]
fn h03_admit_spawn_refuses_a_whitespace_only_session() {
    use rolekit::spawn::admit::{SpawnRequest, admit_spawn};
    use rolekit::spawn::spec::SpawnRoster;

    let b = live();
    let runner = Fake::in_memory();
    let request = SpawnRequest {
        role_key: "worker+b".into(),
        caller_session: Some(" ".into()),
        scope: Some("client-b".into()),
        pool: None,
        brief_text: String::new(),
        operator_origin: None,
        re: None,
        reply_to: None,
        now_secs: rolekit::clock::parse_rfc3339(T).unwrap(),
        briefs_dir: b.path().join("briefs"),
    };
    let refusal = admit_spawn(&b.db(), &runner, &SpawnRoster::default_roster(), &request)
        .unwrap()
        .unwrap_err();
    assert_eq!(refusal.requirement, "LSE-3");
    assert!(runner.list(&[]).unwrap().is_empty());
}

// ---------------------------------------------------------------- H-05

fn is_uuid_shape(token: &str) -> bool {
    let b = token.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

#[test]
fn h05_tick_names_the_retired_role_not_the_session_id() {
    let b = live();
    let sid = fake_session(&b, "pm+x", "default");
    insert_lease(
        &b,
        "pm+x",
        7,
        "retired",
        &sid,
        Some("operator"),
        Some("operator"),
        "default",
        None,
    );

    let r = b.run_at(T, &["tick"], &[]);
    assert_eq!(r.code, 0, "tick: {}{}", r.out, r.err);
    assert!(
        r.out.contains("CLOSED pm+x generation 7"),
        "missing role close line: {}",
        r.out
    );
    assert!(!r.out.contains(&sid), "session id leaked: {}", r.out);
    assert!(
        !r.out.split_whitespace().any(is_uuid_shape),
        "UUID-shaped text in stdout: {}",
        r.out
    );
}

// ---------------------------------------------------------------- H-13

#[test]
fn h13_archive_lists_only_children_of_the_same_scope() {
    let b = live();
    let parent_sid = fake_session(&b, "pm+shared", "client-b");
    insert_lease(
        &b,
        "pm+shared",
        2,
        "active",
        &parent_sid,
        Some("operator"),
        Some("operator"),
        "client-b",
        None,
    );
    let child_sid = fake_session(&b, "worker+old", "client-a");
    insert_lease(
        &b,
        "worker+old",
        1,
        "active",
        &child_sid,
        Some("pm+shared"),
        Some("pm+shared"),
        "client-a",
        None,
    );

    let r = b.run_at(T, &["archive", "--role", "pm+shared"], &[]);
    assert_eq!(r.code, 0, "archive: {}{}", r.out, r.err);
    assert!(
        !r.out.lines().any(|l| l.starts_with("child ")),
        "a child of another scope was listed: {}",
        r.out
    );
    assert!(r.out.contains("ARCHIVED pm+shared"), "{}", r.out);
}

// ---------------------------------------------------------------- H-14

#[test]
fn h14_tick_runs_the_roster_done_when_not_the_lease_copy() {
    let b = live();
    write_roster(
        &b,
        json!({"roles": {
            "pm": {"kind": "perennial"},
            "worker": {"kind": "ephemeral", "done_when": "true"}
        }}),
    );
    let sid = fake_session(&b, "worker+w", "default");
    insert_lease(
        &b,
        "worker+w",
        1,
        "active",
        &sid,
        Some("pm+x"),
        Some("pm+x"),
        "default",
        Some("false"),
    );
    let payload = b.path().join("done.md");
    std::fs::write(&payload, "done").unwrap();
    let payload = payload.to_string_lossy().into_owned();
    let r = b.run_at(
        T,
        &["report", "--status", "DONE", "--payload", &payload],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_eq!(r.code, 0, "report: {}{}", r.out, r.err);

    let r = b.run_at(T, &["tick"], &[]);
    assert_eq!(r.code, 0, "tick: {}{}", r.out, r.err);
    assert!(r.out.contains("ARCHIVED worker+w"), "{}", r.out);
    assert_eq!(
        b.db()
            .query_row(
                "SELECT state FROM leases WHERE role_key='worker+w' AND generation=1",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
        "retired"
    );
}

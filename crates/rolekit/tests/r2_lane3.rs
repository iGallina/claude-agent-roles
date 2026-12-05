//! Round 2, lane 3 (ledger, leases, origin): each test drives the `rolekit` binary (a library call
//! passed five round-1 fixes that the binary did not meet). Offline: temp home, `fake` adapter,
//! injected clock.
#![allow(dead_code)]

#[path = "accept/mod_a.rs"]
mod mod_a;

use mod_a::{Run, Sandbox, T0, t0_plus};
use rolekit::runner::Fake;
use rusqlite::Connection;

fn conn(s: &Sandbox) -> Connection {
    Connection::open(s.store()).unwrap()
}

fn n(s: &Sandbox, sql: &str) -> i64 {
    conn(s).query_row(sql, [], |r| r.get(0)).unwrap()
}

fn events(s: &Sandbox) -> i64 {
    n(s, "SELECT COUNT(*) FROM events")
}

/// A sandbox with the drill roster, `pm+x` bound, and the `main` pool at `wip_limit`.
fn with_pool(wip_limit: &str) -> (Sandbox, String) {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    s.ok(&[
        "pool",
        "upsert",
        "main",
        "--provider",
        "provider-a",
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        wip_limit,
    ]);
    (s, pm)
}

fn delegate(s: &Sandbox, from: &str, role: &str) -> Run {
    let p = s.file(&format!("brief-{role}.md"), "do the task");
    s.as_session(from, &["delegate", "--role", role, "--payload", &p])
}

/// A lease row that the CLI cannot make: any state, scope and parent.
fn plant_lease(s: &Sandbox, key: &str, state: &str, by: Option<&str>, scope: &str) -> String {
    let sid = s.fake_spawn(&[&format!("role={key}")]);
    conn(s)
        .execute(
            "INSERT INTO leases (role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope, updated_at)
             VALUES (?1, 1, ?2, ?3, ?4, ?4, ?5, ?6)",
            rusqlite::params![key, state, sid, by, scope, T0],
        )
        .unwrap();
    sid
}

fn delegate_rows(s: &Sandbox) -> i64 {
    n(
        s,
        "SELECT COUNT(*) FROM messages WHERE kind='delegate' AND from_role <> 'operator'",
    )
}

// ---------------------------------------------------------------- F-26

#[test]
fn f26_wip_limit_one_three_delegates_start_one_session_and_two_refusals() {
    let (s, pm) = with_pool("1");
    assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
    for k in ["worker+b", "worker+c"] {
        let r = delegate(&s, &pm, k);
        assert_eq!(r.code, 2, "{k}\n{}", r.all());
        assert!(r.err.contains("SPN-6"), "{}", r.all());
    }
    assert_eq!(s.sessions(&["spawned_by_role=pm+x"]).len(), 1);
    assert_eq!(delegate_rows(&s), 1, "a refusal leaves no row");
    assert_eq!(
        n(&s, "SELECT COUNT(*) FROM pool_leases WHERE pool='main'"),
        1
    );
}

#[test]
fn f26_delegate_to_a_lease_of_another_scope_is_refused_and_leaves_no_row() {
    let (s, pm) = with_pool("5");
    plant_lease(&s, "worker+a", "active", Some("pm+x"), "other");
    let r = delegate(&s, &pm, "worker+a");
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(delegate_rows(&s), 0);
}

#[test]
fn f26_delegate_to_an_operator_bound_lease_with_no_parent_is_refused() {
    let (s, pm) = with_pool("5");
    s.bind("worker+a");
    let r = delegate(&s, &pm, "worker+a");
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(delegate_rows(&s), 0);
}

#[test]
fn f26_delegate_to_a_rotating_target_is_refused_and_starts_no_session() {
    let (s, pm) = with_pool("5");
    plant_lease(&s, "worker+a", "rotating", Some("pm+x"), "default");
    let before = s.sessions(&[]).len();
    let r = delegate(&s, &pm, "worker+a");
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(s.sessions(&[]).len(), before, "no new live session");
    assert_eq!(delegate_rows(&s), 0);
}

#[test]
fn f26_delegate_starts_the_child_from_a_full_spawn_spec() {
    let (s, pm) = with_pool("5");
    assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
    let ids = s.sessions(&["role=worker+a"]);
    assert_eq!(ids.len(), 1);
    let spec = Fake::persisted(s.home())
        .unwrap()
        .spawn_spec_of(&ids[0])
        .expect("the runner got a spawn spec, not labels only");
    assert_eq!(spec.role, "worker+a");
    assert_eq!(spec.provider, "provider-a", "the provider of the pool");
    for l in ["role=worker+a", "spawned_by_role=pm+x", "scope=default"] {
        assert!(
            spec.labels.iter().any(|x| x == l),
            "{l} in {:?}",
            spec.labels
        );
    }
    assert!(!spec.prompt_path.is_empty());
    assert_eq!(
        n(
            &s,
            "SELECT COUNT(*) FROM pool_leases WHERE role_key='worker+a'"
        ),
        1,
        "the child is bound to its pool"
    );
}

// ---------------------------------------------------------------- N-05

#[test]
fn n05_decided_shows_only_the_scope_of_the_caller() {
    let s = Sandbox::new();
    s.ledger_roster();
    let a = plant_lease(&s, "pm+a", "active", None, "client-a");
    let b = plant_lease(&s, "pm+b", "active", None, "client-b");
    let until = rolekit::clock::rfc3339(rolekit::clock::parse_rfc3339(T0).unwrap() + 3600);
    for (scope, who, undo) in [
        ("client-a", "pm+a", "git revert aaa"),
        ("client-b", "pm+b", "git revert bbb"),
    ] {
        let d = serde_json::json!({"rule": "r", "undo": undo, "override_until": until});
        conn(&s)
            .execute(
                "INSERT INTO messages (kind, from_role, scope, generation, door, decided, status, created_at)
                 VALUES ('ask', ?1, ?2, 1, 'two-way', ?3, 'closed', ?4)",
                rusqlite::params![who, scope, d.to_string(), T0],
            )
            .unwrap();
    }
    let rb = s.ok_as(&b, &["decided"]);
    assert!(rb.out.contains("bbb"), "{}", rb.all());
    assert!(
        !rb.out.contains("aaa"),
        "client-b sees client-a: {}",
        rb.all()
    );
    let ra = s.ok_as(&a, &["decided"]);
    assert!(
        ra.out.contains("aaa") && !ra.out.contains("bbb"),
        "{}",
        ra.all()
    );
    let op = s.ok(&["decided"]);
    assert!(
        op.out.contains("aaa") && op.out.contains("bbb"),
        "the operator sees all"
    );
}

// ---------------------------------------------------------------- F-27

#[test]
fn f27_a_retire_between_the_lease_read_and_the_claim_sends_nothing() {
    let s = Sandbox::new();
    s.ledger_roster();
    let w = s.bind("worker+a");
    let p = s.file("p.md", "do it");
    s.ok(&["send", "--to-role", "worker+a", "--payload", &p]);
    let r = s.run_env(
        &["deliver"],
        &[("ROLEKIT_FAULT_RETIRE_BEFORE_CLAIM", "worker+a")],
    );
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        s.inbox(&w).is_empty(),
        "a retired session got a row: {:?}",
        s.inbox(&w)
    );
    assert_eq!(
        n(&s, "SELECT COUNT(*) FROM messages WHERE status='delivered'"),
        0
    );
}

// ---------------------------------------------------------------- F-28 (D4)

#[test]
fn f28_answer_on_a_one_way_ask_is_refused_door_5() {
    let (s, pm) = with_pool("5");
    assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
    let w = s.sessions(&["role=worker+a"]).remove(0);
    let o = s.options("q.json", &[("deploy", "deploy", None)], 0);
    s.ok_as(&w, &["ask", "--options", &o]);
    s.ok(&["deliver"]);
    let id = n(&s, "SELECT id FROM messages WHERE kind='ask'").to_string();
    let p = s.file("a.md", "yes");
    let r = s.as_session(&pm, &["answer", "--id", &id, "--payload", &p]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(r.err.contains("DOOR-5"), "{}", r.all());
    assert_eq!(
        n(&s, "SELECT COUNT(*) FROM messages WHERE kind='answer'"),
        0
    );
    assert_eq!(
        n(
            &s,
            "SELECT COUNT(*) FROM messages WHERE kind='ask' AND status='closed'"
        ),
        0,
        "the ask stays open for DOOR-8"
    );
}

// ---------------------------------------------------------------- N-06

#[test]
fn n06_a_repeat_ask_with_a_changed_file_keeps_the_payload_and_the_approval_passes() {
    let (s, pm) = with_pool("5");
    assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
    let w = s.sessions(&["role=worker+a"]).remove(0);
    let o1 = s.options("q.json", &[("deploy", "deploy", None)], 0);
    s.ok_as(&w, &["ask", "--options", &o1, "--idempotency-key", "k"]);
    let path: String = conn(&s)
        .query_row(
            "SELECT payload_path FROM messages WHERE kind='ask'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let first = std::fs::read(&path).unwrap();
    let o2 = s.options("q2.json", &[("deploy later", "deploy", None)], 0);
    s.ok_as(&w, &["ask", "--options", &o2, "--idempotency-key", "k"]);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        first,
        "the payload keeps its bytes"
    );
    let origin = s.file(
        "approval.json",
        &serde_json::json!({"who": "owner", "at": T0, "verbatim": "ok", "source": "test://1"})
            .to_string(),
    );
    let id: i64 = n(&s, "SELECT id FROM messages WHERE kind='ask'");
    let r = s.run(&[
        "approval",
        "record",
        "--key",
        &format!("ASK-{id}"),
        "--origin",
        &origin,
    ]);
    assert_eq!(r.code, 0, "{}", r.all());
}

// ---------------------------------------------------------------- N-03

#[test]
fn n03_list_on_an_empty_home_exits_1_and_makes_no_store() {
    let s = Sandbox::bare();
    let r = s.run(&["list"]);
    assert_eq!(r.code, 1, "{}", r.all());
    assert!(!s.home().join("rolekit.db").exists(), "a store was made");
}

// ---------------------------------------------------------------- F-04

#[test]
fn f04_set_retire_sweep_mark_reversible_and_answer_write_one_events_row_each() {
    let (s, pm) = with_pool("5");
    // set: one row (the `bind` helper runs `set`).
    let e0 = events(&s);
    let _w = s.bind("worker+b");
    assert_eq!(events(&s) - e0, 1, "set");
    // mark-reversible
    assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
    let w = s.sessions(&["role=worker+a"]).remove(0);
    let o = s.options("u.json", &[("tune", "tune-the-cache", None)], 0);
    s.ok_as(&w, &["ask", "--options", &o]);
    let id: i64 = n(&s, "SELECT id FROM messages WHERE kind='ask'");
    let e1 = events(&s);
    s.ok(&["door", "mark-reversible", "--key", &format!("ASK-{id}")]);
    assert_eq!(events(&s) - e1, 1, "door mark-reversible");
    // sweep: a gone holder becomes vacant on the next command that sweeps.
    s.fake_archive(&w);
    let e2 = events(&s);
    s.ok(&["sweep"]); // G-03: `list` no longer vacates; `sweep` does
    assert_eq!(events(&s) - e2, 1, "sweep");
    // retire
    let e3 = events(&s);
    s.ok(&["retire", "worker+b"]);
    assert_eq!(events(&s) - e3, 1, "retire");
    // answer: a delivered ask with no door (the CLI makes none) takes one answer.
    conn(&s)
        .execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, created_at)
             VALUES ('ask', 'worker+q', 'pm+x', 'default', 1, 'delivered', ?1)",
            [T0],
        )
        .unwrap();
    let ask = n(&s, "SELECT MAX(id) FROM messages").to_string();
    let p = s.file("a.md", "yes");
    let max_ev = n(&s, "SELECT COALESCE(MAX(id), 0) FROM events");
    let r = s.as_session(&pm, &["answer", "--id", &ask, "--payload", &p]);
    assert_eq!(r.code, 0, "{}", r.all());
    let mut kinds: Vec<String> = conn(&s)
        .prepare("SELECT kind FROM events WHERE id > ?1 ORDER BY id")
        .unwrap()
        .query_map([max_ev], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    kinds.sort();
    assert_eq!(kinds, vec!["closed", "enqueued"], "answer");
}

// ---------------------------------------------------------------- F-14

#[test]
fn f14_the_fault_variable_counts_on_a_sandbox_home_only() {
    let fault = [("ROLEKIT_FAULT_BEFORE_DELIVERY_COMMIT", "1")];
    // Control: on a sandbox home the hook still fires (exit 70).
    let sb = Sandbox::new();
    sb.ledger_roster();
    sb.bind("worker+a");
    let p = sb.file("p.md", "x");
    sb.ok(&["send", "--to-role", "worker+a", "--payload", &p]);
    assert_eq!(sb.run_env(&["deliver"], &fault).code, 70);
    // A live home (no sandbox mark): the row is delivered and the exit is 0.
    let live = Sandbox::bare();
    live.ok(&["init"]);
    live.ledger_roster();
    let w = live.bind("worker+a");
    let p = live.file("p.md", "x");
    live.ok(&["send", "--to-role", "worker+a", "--payload", &p]);
    let r = live.run_env(&["deliver"], &fault);
    assert_eq!(r.code, 0, "{}", r.all());
    assert_eq!(live.inbox(&w).len(), 1, "the row reached the holder once");
}

// ---------------------------------------------------------------- F-07

#[test]
fn f07_send_to_an_uppercase_key_prints_key_3() {
    let s = Sandbox::new();
    s.ledger_roster();
    let p = s.file("p.md", "x");
    let r = s.run(&["send", "--to-role", "PM+x", "--payload", &p]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(r.err.contains("KEY-3"), "{}", r.all());
}

// ---------------------------------------------------------------- F-08: the plan names select one test

mod door {
    use super::*;

    #[test]
    fn no_answerer_routes_to_parent() {
        let (s, pm) = with_pool("5");
        assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
        let w = s.sessions(&["role=worker+a"]).remove(0);
        let o = s.options("q.json", &[("deploy", "deploy", None)], 0);
        s.ok_as(&w, &["ask", "--options", &o]);
        let quiet = s.ok(&["tick", "--now", &t0_plus(60)]);
        assert!(
            !quiet.out.contains("ALARM wait-unanswered"),
            "{}",
            quiet.all()
        );
        let r = s.ok(&["tick", "--now", &t0_plus(16 * 60)]);
        assert_eq!(
            r.out.matches("ALARM wait-unanswered").count(),
            1,
            "{}",
            r.all()
        );
        assert_eq!(
            n(&s, "SELECT COUNT(*) FROM messages WHERE kind='escalate'"),
            1
        );
        let again = s.ok(&["tick", "--now", &t0_plus(17 * 60)]);
        assert!(
            !again.out.contains("ALARM wait-unanswered"),
            "one alarm: {}",
            again.all()
        );
    }

    #[test]
    fn decided_list_until_override() {
        let s = Sandbox::new();
        s.ledger_roster();
        let until = rolekit::clock::rfc3339(rolekit::clock::parse_rfc3339(T0).unwrap() + 3600);
        let d = serde_json::json!({"rule": "r", "undo": "git revert zzz", "override_until": until});
        conn(&s)
            .execute(
                "INSERT INTO messages (kind, from_role, scope, generation, door, decided, status, created_at)
                 VALUES ('ask', 'pm+x', 'default', 1, 'two-way', ?1, 'closed', ?2)",
                rusqlite::params![d.to_string(), T0],
            )
            .unwrap();
        assert!(s.ok(&["decided"]).out.contains("git revert zzz"));
        s.set_now(&t0_plus(2 * 3600));
        assert!(
            !s.ok(&["decided"]).out.contains("zzz"),
            "past override_until"
        );
    }

    #[test]
    fn wait_prints_continue_line() {
        let (s, pm) = with_pool("5");
        assert_eq!(delegate(&s, &pm, "worker+a").code, 0);
        let w = s.sessions(&["role=worker+a"]).remove(0);
        let o = s.options("q.json", &[("deploy", "deploy", None)], 0);
        let r = s.ok_as(&w, &["ask", "--options", &o]);
        assert!(r.out.contains("WAIT ASK-"), "{}", r.all());
        assert!(
            r.out.contains(rolekit::origin::CONTINUE_LINE),
            "{}",
            r.all()
        );
    }
}

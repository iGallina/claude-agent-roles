//! #36: where an operator spawn sends its reports, on the shipped `six-roles` preset.
mod common;
use common::{Box_, Run};

const SIX: &str = include_str!("../../../presets/six-roles.json");

fn six() -> Box_ {
    let b = Box_::sandbox();
    std::fs::write(b.path().join("roster.json"), SIX).unwrap();
    let r = b.run(&[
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
        "20",
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    b
}

fn spawn(b: &Box_, key: &str) -> Run {
    b.run(&["spawn", "--role", key])
}

fn spawned(b: &Box_, key: &str) {
    let r = spawn(b, key);
    assert_eq!(r.code, 0, "{key}: {}{}", r.out, r.err);
}

fn lease(b: &Box_, key: &str, col: &str) -> String {
    b.db()
        .query_row(
            &format!("SELECT {col} FROM leases WHERE role_key = ?1 AND state = 'active'"),
            [key],
            |r| r.get(0),
        )
        .unwrap()
}

fn leases_of(b: &Box_, key: &str) -> i64 {
    b.db()
        .query_row(
            "SELECT COUNT(*) FROM leases WHERE role_key = ?1",
            [key],
            |r| r.get(0),
        )
        .unwrap()
}

/// The parent chain of a worker: each role's own parent is live before it.
fn chain_to_pm(b: &Box_, area: &str) {
    spawned(b, "chief-of-staff");
    spawned(b, &format!("account-manager+{area}"));
    spawned(b, &format!("project-manager+{area}"));
}

#[test]
fn no_live_parent_that_needs_an_area_refuses_and_names_the_parent_spawn() {
    let b = six();
    let r = spawn(&b, "task-worker+t1");
    assert_ne!(r.code, 0, "{}", r.out);
    assert!(
        r.err
            .contains("rolekit spawn --role project-manager+<area> --scope default"),
        "{}",
        r.err
    );
    assert_eq!(leases_of(&b, "task-worker+t1"), 0);
}

#[test]
fn a_parent_that_takes_a_bare_key_needs_no_live_holder() {
    let b = six();
    spawned(&b, "account-manager+checkout");
    assert_eq!(
        lease(&b, "account-manager+checkout", "reply_to_role"),
        "chief-of-staff"
    );
}

#[test]
fn the_report_of_an_operator_spawned_worker_reaches_the_live_parent() {
    let b = six();
    chain_to_pm(&b, "checkout");
    spawned(&b, "task-worker+t1");
    let payload = b.path().join("report.md");
    std::fs::write(&payload, "done").unwrap();
    let sid = lease(&b, "task-worker+t1", "holder_session_id");
    let r = b.run_at(
        common::T0,
        &[
            "report",
            "--status",
            "DONE",
            "--payload",
            payload.to_str().unwrap(),
        ],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let r = b.run(&["deliver"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let delivered: i64 = b
        .db()
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE kind = 'report'
             AND to_role = 'project-manager+checkout' AND status = 'delivered'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(delivered, 1, "{}{}", r.out, r.err);
}

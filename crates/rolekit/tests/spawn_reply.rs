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

#[test]
fn two_live_parents_refuse_until_reply_to_names_one() {
    let b = six();
    chain_to_pm(&b, "alpha");
    spawned(&b, "project-manager+beta");
    let r = spawn(&b, "task-worker+beta-fix");
    assert_ne!(r.code, 0, "{}", r.out);
    for want in [
        "project-manager+alpha",
        "project-manager+beta",
        "--reply-to <ROLE_KEY>",
    ] {
        assert!(r.err.contains(want), "{want}: {}", r.err);
    }
    assert_eq!(leases_of(&b, "task-worker+beta-fix"), 0);

    let r = b.run(&[
        "spawn",
        "--role",
        "task-worker+beta-fix",
        "--reply-to",
        "project-manager+beta",
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(
        lease(&b, "task-worker+beta-fix", "reply_to_role"),
        "project-manager+beta"
    );
}

#[test]
fn reply_to_takes_a_live_parent_key_only_and_from_the_operator_only() {
    let b = six();
    chain_to_pm(&b, "alpha");
    for bad in ["project-manager+ghost", "account-manager+alpha"] {
        let r = b.run(&["spawn", "--role", "task-worker+t1", "--reply-to", bad]);
        assert_ne!(r.code, 0, "{bad}: {}", r.out);
    }
    let sid = lease(&b, "project-manager+alpha", "holder_session_id");
    let r = b.run_at(
        common::T0,
        &[
            "spawn",
            "--role",
            "task-worker+t1",
            "--reply-to",
            "project-manager+alpha",
        ],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_ne!(r.code, 0, "{}", r.out);
    assert!(r.err.contains("--reply-to"), "{}", r.err);
    assert_eq!(leases_of(&b, "task-worker+t1"), 0);
}

/// The labels a spawn sends name the pool that admission chose, and its account when it has one.
#[test]
fn the_spawn_labels_name_the_pool_and_its_account() {
    let b = six();
    spawned(&b, "chief-of-staff");
    let r = spawn(&b, "account-manager+a");
    assert!(r.out.contains(" pool=default"), "{}", r.out);
    assert!(!r.out.contains("account="), "{}", r.out);
    let r = b.run(&[
        "pool",
        "upsert",
        "default",
        "--provider",
        "default",
        "--account",
        "acct-1",
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        "20",
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let r = spawn(&b, "account-manager+b");
    assert!(
        r.out.contains(" pool=default account=acct-1"),
        "{}{}",
        r.out,
        r.err
    );
}

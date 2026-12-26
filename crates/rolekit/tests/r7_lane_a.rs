//! rolekit v0.2.0 lane A at the process boundary: `set --parent`, `ingest`, the home timing table.
mod common;
use common::Box_;
use rolekit::runner::{Fake, Runner};

const CHILD: &str = "task-worker+fix-race";
const OWNER: &str = "owner-desk";

fn agent(b: &Box_) -> String {
    Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap()
}

fn set_child(b: &Box_) -> String {
    let id = agent(b);
    let r = b.run(&[
        "set", CHILD, &id, "--name", "W", "--desc", "d", "--parent", OWNER,
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    id
}

#[test]
fn set_parent_sets_the_owner_of_the_lease() {
    let b = Box_::sandbox();
    set_child(&b);
    let (reply, spawned): (String, String) = b
        .db()
        .query_row(
            "SELECT reply_to_role, spawned_by_role FROM leases WHERE role_key = ?1 AND state = 'active'",
            [CHILD],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((reply.as_str(), spawned.as_str()), (OWNER, OWNER));
}

#[test]
fn set_with_a_bad_parent_is_refused() {
    let b = Box_::sandbox();
    let id = agent(&b);
    let r = b.run(&[
        "set",
        CHILD,
        &id,
        "--name",
        "W",
        "--desc",
        "d",
        "--parent",
        "Not A Key",
    ]);
    assert_ne!(r.code, 0);
    assert_eq!(
        b.db()
            .query_row("SELECT COUNT(*) FROM leases", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn ingest_writes_one_row_and_a_repeat_writes_none() {
    let b = Box_::sandbox();
    set_child(&b);
    let args = [
        "ingest",
        "--generation",
        "1",
        "--from-role",
        CHILD,
        "--kind",
        "report",
        "--task",
        "t1",
        "--result",
        "DONE",
        "--key",
        "m1",
    ];
    let r = b.run(&args);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(r.out.starts_with("row "), "{}", r.out);
    assert_eq!(b.run(&args).out, r.out);
    let (kind, to, task, verdict, state): (String, String, String, String, String) = b
        .db()
        .query_row(
            "SELECT kind, to_role, task, verdict, report_state FROM messages",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (
            kind.as_str(),
            to.as_str(),
            task.as_str(),
            verdict.as_str(),
            state.as_str()
        ),
        ("report", OWNER, "t1", "DONE", "DONE")
    );
}

#[test]
fn ingest_is_an_operator_command() {
    let b = Box_::sandbox();
    let id = set_child(&b);
    let r = b.run_at(
        common::T0,
        &[
            "ingest",
            "--from-role",
            CHILD,
            "--kind",
            "notification",
            "--generation",
            "1",
        ],
        &[("ROLEKIT_SESSION", &id)],
    );
    assert_eq!(r.code, 2, "{}", r.err);
}

#[test]
fn ingest_refuses_an_unknown_kind() {
    let b = Box_::sandbox();
    set_child(&b);
    let r = b.run(&[
        "ingest",
        "--from-role",
        CHILD,
        "--kind",
        "nonsense",
        "--generation",
        "1",
    ]);
    assert_eq!(r.code, 2, "{}", r.err);
}

#[test]
fn a_home_table_makes_a_ride_row_wait() {
    let b = Box_::sandbox();
    set_child(&b);
    // The owner holds no lease: bind one so that delivery has a holder.
    let owner = agent(&b);
    let r = b.run(&["set", OWNER, &owner, "--name", "P", "--desc", "d"]);
    assert_eq!(r.code, 0, "{}", r.err);
    std::fs::write(
        b.path().join("wake-table.json"),
        r#"{"timing":{"notification":"ride"}}"#,
    )
    .unwrap();
    let r = b.run(&[
        "ingest",
        "--generation",
        "1",
        "--from-role",
        CHILD,
        "--kind",
        "notification",
        "--task",
        "t1",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(b.run(&["deliver"]).out.trim(), "delivered 0");
    std::fs::write(b.path().join("wake-table.json"), r#"{"timing":{}}"#).unwrap();
    assert_eq!(b.run(&["deliver"]).out.trim(), "delivered 1");
}

#[test]
fn state_holds_a_now_row_until_the_turn_ends() {
    let b = Box_::sandbox();
    set_child(&b);
    let owner = agent(&b);
    let r = b.run(&["set", OWNER, &owner, "--name", "P", "--desc", "d"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(
        b.run(&["state", OWNER, "running", "--generation", "1"])
            .code,
        0
    );
    let r = b.run(&[
        "ingest",
        "--generation",
        "1",
        "--from-role",
        CHILD,
        "--kind",
        "blocked",
        "--task",
        "t1",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(b.run(&["deliver"]).out.trim(), "delivered 0");
    assert_eq!(
        b.run(&["state", OWNER, "idle", "--generation", "1"]).code,
        0
    );
    assert_eq!(b.run(&["deliver"]).out.trim(), "delivered 1");
    assert_eq!(
        b.run(&["state", OWNER, "napping", "--generation", "1"])
            .code,
        1
    );
}

#[test]
fn a_session_report_takes_a_task_and_a_verdict() {
    let b = Box_::sandbox();
    let id = set_child(&b);
    let r = b.run_at(
        common::T0,
        &[
            "report",
            "--status",
            "DONE",
            "--task",
            "t1",
            "--verdict",
            "APPROVE",
        ],
        &[("ROLEKIT_SESSION", &id)],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let (task, verdict): (String, String) = b
        .db()
        .query_row("SELECT task, verdict FROM messages", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((task.as_str(), verdict.as_str()), ("t1", "APPROVE"));
}

#[test]
fn a_bad_home_table_is_one_alarm_and_the_neutral_table() {
    let b = Box_::sandbox();
    set_child(&b);
    let owner = agent(&b);
    let r = b.run(&["set", OWNER, &owner, "--name", "P", "--desc", "d"]);
    assert_eq!(r.code, 0, "{}", r.err);
    std::fs::write(b.path().join("wake-table.json"), "{typo").unwrap();
    let r = b.run(&[
        "ingest",
        "--from-role",
        CHILD,
        "--kind",
        "notification",
        "--generation",
        "1",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    let r = b.run(&["deliver"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(r.out.matches("ALARM wake-table").count(), 1, "{}", r.out);
    assert!(r.out.contains("delivered 1"), "{}", r.out);
    let r = b.run(&["tick"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(r.out.matches("ALARM wake-table").count(), 1, "{}", r.out);
}

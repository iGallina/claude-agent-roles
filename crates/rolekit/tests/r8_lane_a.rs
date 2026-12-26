//! Lane A round 3 through the CLI: `delegate` records its delivery; a turn-state word and an
//! ingested message name the generation of their sender.
mod common;
use common::Box_;
use rolekit::runner::{Fake, Runner};

const OWNER: &str = "owner-desk";
const CHILD: &str = "task-worker+t1";

fn bind(b: &Box_, key: &str, parent: Option<&str>) -> String {
    let id = Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap();
    let mut args = vec!["set", key, &id, "--name", "n", "--desc", "d"];
    if let Some(p) = parent {
        args.extend(["--parent", p]);
    }
    let r = b.run(&args);
    assert_eq!(r.code, 0, "{}", r.err);
    id
}

fn count(b: &Box_, sql: &str) -> i64 {
    b.db().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn delegate_records_the_delivery_of_a_started_child() {
    let b = Box_::sandbox();
    let owner = bind(&b, OWNER, None);
    let payload = b.path().join("order.md");
    std::fs::write(&payload, "do it").unwrap();
    let as_owner = [("ROLEKIT_SESSION", owner.as_str())];
    let r = b.run_at(
        common::T0,
        &[
            "delegate",
            "--role",
            CHILD,
            "--payload",
            payload.to_str().unwrap(),
        ],
        &as_owner,
    );
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(
        count(
            &b,
            "SELECT COUNT(*) FROM messages WHERE kind='delegate' AND status='delivered'"
        ),
        1
    );
    assert_eq!(
        count(
            &b,
            "SELECT COUNT(*) FROM message_records WHERE record='delivery' AND role_key='task-worker+t1' AND generation=1"
        ),
        1
    );
    // The child reports during its first turn: no second send of the brief, no false stall.
    let child = Fake::persisted(b.path())
        .unwrap()
        .list(&[format!("role={CHILD}")])
        .unwrap()
        .remove(0);
    let r = b.run_at(
        common::T0,
        &["report", "--status", "PARTIAL"],
        &[("ROLEKIT_SESSION", child.as_str())],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(
        b.run(&["state", CHILD, "idle", "--generation", "1"]).code,
        0
    );
    let r = b.run(&["deliver"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(b.run(&["tick"]).code, 0);
    assert_eq!(
        count(
            &b,
            "SELECT COUNT(*) FROM messages WHERE kind='stopped-no-report' AND from_role='task-worker+t1'"
        ),
        0
    );
}

#[test]
fn state_takes_the_generation_of_its_sender() {
    let b = Box_::sandbox();
    bind(&b, OWNER, None);
    let r = b.run(&["state", OWNER, "running"]);
    assert_eq!(r.code, 1, "no --generation: {}{}", r.out, r.err);
    let r = b.run(&["state", OWNER, "running", "--generation", "1"]);
    assert_eq!(r.code, 0, "{}", r.err);
    // A word of a generation that is not active changes nothing.
    let r = b.run(&["state", OWNER, "closed", "--generation", "7"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(r.out.contains("dropped"), "{}", r.out);
    let state: String = b
        .db()
        .query_row(
            "SELECT state FROM agent_state WHERE role_key='owner-desk'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "running");
}

#[test]
fn ingest_takes_the_generation_of_its_sender() {
    let b = Box_::sandbox();
    bind(&b, OWNER, None);
    bind(&b, CHILD, Some(OWNER));
    let r = b.run(&["ingest", "--from-role", CHILD, "--kind", "notification"]);
    assert_eq!(r.code, 1, "no --generation: {}{}", r.out, r.err);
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
}

//! Integration-7 follow-ups driven through the `rolekit` binary (N-03, F-04 duplicates, F-08).
mod common;
use common::*;
use rolekit::runner::{Fake, Runner};

#[test]
fn n03_list_on_an_empty_home_exits_1_and_makes_no_store() {
    let b = Box_::bare();
    let r = b.run(&["list"]);
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(!b.path().join("rolekit.db").exists(), "list made a store");
}

#[test]
fn f04_lease_events_are_written_once_each() {
    let b = Box_::sandbox();
    std::fs::write(
        b.path().join("roster.json"),
        r#"{"roles":{"am":{"kind":"perennial","area_required":true}}}"#,
    )
    .unwrap();
    let sid = Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap();
    let r = b.run(&[
        "set",
        "am+area-a",
        &sid,
        "--name",
        "AM",
        "--desc",
        "d",
        "--scope",
        "area-a",
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let r = b.run(&["retire", "am+area-a"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let kinds = b.event_kinds();
    for k in ["lease_bound", "lease_retired"] {
        let n = kinds.iter().filter(|x| x.as_str() == k).count();
        assert_eq!(n, 1, "{k} written {n} times: {kinds:?}");
    }
}

#[test]
fn spawn_refusal_prints_on_stderr_not_stdout() {
    let b = Box_::sandbox();
    // 4 workers on a pool of 1 slot: the second spawn is refused.
    std::fs::write(
        b.path().join("roster.json"),
        r#"{"roles":{"worker":{"kind":"ephemeral","provider":"prov","pool":"build","scope":"default","unattended":true,"permission_preset":"worker"}},
           "provider_model_map":{"prov":{"options":[],"models":[]}}}"#,
    )
    .unwrap();
    let r = b.run(&[
        "pool",
        "upsert",
        "build",
        "--provider",
        "prov",
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        "1",
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(b.run(&["spawn", "--role", "worker+a"]).code, 0);
    let r = b.run(&["spawn", "--role", "worker+b"]);
    assert_eq!(r.code, 2, "{}{}", r.out, r.err);
    assert!(r.out.trim().is_empty(), "refusal on stdout: {}", r.out);
    assert!(!r.err.trim().is_empty(), "no refusal on stderr");
}

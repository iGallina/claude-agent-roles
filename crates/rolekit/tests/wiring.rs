//! The integration glue through the real binary: one drill table, one `tick`, one store.
mod common;
use common::{Box_, T0, at};
use rolekit::runner::{Fake, Runner};

const FAKE: &[(&str, &str)] = &[("ROLEKIT_RUNNER", "fake")];

fn roster(b: &Box_) {
    std::fs::write(
        b.path().join("roster.json"),
        r#"{"roles":{"pm":{"kind":"perennial","parent":null,"may_spawn":["worker"]},
                     "worker":{"kind":"ephemeral","parent":"pm","may_spawn":[]}}}"#,
    )
    .unwrap();
}

/// `set` binds the lease; `delegate` starts the child and binds its lease. Returns (pm, worker).
fn pm_and_worker(b: &Box_) -> (String, String) {
    roster(b);
    let fake = Fake::persisted(b.path()).unwrap();
    let pm = fake.spawn(&["role=pm+x".into()]).unwrap();
    let r = b.run_at(
        T0,
        &["set", "pm+x", &pm, "--name", "pm", "--desc", "d"],
        FAKE,
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let brief = b.path().join("brief.md");
    std::fs::write(&brief, "do it").unwrap();
    let r = b.run_at(
        T0,
        &[
            "delegate",
            "--role",
            "worker+a",
            "--payload",
            brief.to_str().unwrap(),
        ],
        &[("ROLEKIT_RUNNER", "fake"), ("ROLEKIT_SESSION", &pm)],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let w = Fake::persisted(b.path())
        .unwrap()
        .list(&[
            "role=worker+a".into(),
            "spawned_by_role=pm+x".into(),
            "scope=default".into(),
        ])
        .unwrap();
    assert_eq!(w.len(), 1);
    (pm, w[0].clone())
}

#[test]
fn an_unknown_drill_lists_every_drill_name() {
    let b = Box_::sandbox();
    let r = b.run(&["drill", "nope"]);
    assert_eq!(r.code, 1);
    for name in [
        "blind-reader",
        "lost-reply",
        "replace-holder",
        "spawn-gates",
        "adapter",
    ] {
        assert!(r.err.contains(name), "{}", r.err);
    }
}

#[test]
fn tick_runs_the_ledger_and_the_lifecycle_part() {
    let b = Box_::sandbox();
    let (_pm, w) = pm_and_worker(&b);
    Fake::persisted(b.path()).unwrap().archive(&w).unwrap();
    let r = b.run_at(T0, &["tick", "--now", &at(60)], FAKE);
    assert_eq!(r.code, 0, "{}", r.err);
    // Lifecycle (LIF-7): the gone holder makes the lease vacant, with one alarm.
    assert!(r.lines().contains(&"ALARM worker+a vacant"), "{}", r.out);
    // Ledger (MSG-5): one stopped-no-report row to the parent.
    let n: i64 = b
        .db()
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE kind = 'stopped-no-report' AND to_role = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let r = b.run_at(T0, &["tick", "--now", &at(120)], FAKE);
    assert!(!r.out.contains("vacant"), "one alarm only: {}", r.out);
}

#[test]
fn ledger_events_land_in_the_events_table() {
    let b = Box_::sandbox();
    roster(&b);
    let p = b.path().join("p.md");
    std::fs::write(&p, "x").unwrap();
    let r = b.run_at(
        T0,
        &[
            "send",
            "--to-role",
            "pm+y",
            "--payload",
            p.to_str().unwrap(),
            "--scope",
            "default",
        ],
        FAKE,
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let r = b.run_at(T0, &["deliver"], FAKE);
    assert!(r.out.contains("ALARM no-holder pm+y"), "{}", r.out);
    assert!(b.event_kinds().contains(&"alarm_raised".to_string()));
}

#[test]
fn retire_retires_the_lease_that_set_bound() {
    let b = Box_::sandbox();
    let (_pm, _w) = pm_and_worker(&b);
    let r = b.run_at(T0, &["retire", "pm+x"], FAKE);
    assert_eq!(r.code, 0, "{}", r.err);
    let state: String = b
        .db()
        .query_row(
            "SELECT state FROM leases WHERE role_key = 'pm+x' ORDER BY generation DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "retired");
}

#[test]
fn delegate_without_a_may_spawn_edge_is_refused_and_starts_nothing() {
    let b = Box_::sandbox();
    let (_pm, w) = pm_and_worker(&b);
    let brief = b.path().join("brief2.md");
    std::fs::write(&brief, "do it").unwrap();
    let r = b.run_at(
        T0,
        &[
            "delegate",
            "--role",
            "worker+b",
            "--payload",
            brief.to_str().unwrap(),
        ],
        &[("ROLEKIT_RUNNER", "fake"), ("ROLEKIT_SESSION", &w)],
    );
    assert_eq!(r.code, 2, "SPN-1: {}", r.err);
    assert!(r.err.contains("SPN-1"), "{}", r.err);
    let started = Fake::persisted(b.path())
        .unwrap()
        .list(&["role=worker+b".into()])
        .unwrap();
    assert!(started.is_empty(), "{started:?}");
}

#[test]
fn set_refuses_a_key_whose_lease_holder_is_live() {
    let b = Box_::sandbox();
    std::fs::write(
        b.path().join("roster.json"),
        r#"{"roles":{"am":{"kind":"perennial","may_spawn":["pm"]},
                     "pm":{"kind":"perennial","parent":"am","may_spawn":[]}}}"#,
    )
    .unwrap();
    let fake = Fake::persisted(b.path()).unwrap();
    let am = fake.spawn(&["role=am+x".into()]).unwrap();
    let r = b.run_at(
        T0,
        &["set", "am+x", &am, "--name", "am", "--desc", "d"],
        FAKE,
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let brief = b.path().join("brief.md");
    std::fs::write(&brief, "do it").unwrap();
    let r = b.run_at(
        T0,
        &[
            "delegate",
            "--role",
            "pm+y",
            "--payload",
            brief.to_str().unwrap(),
        ],
        &[("ROLEKIT_RUNNER", "fake"), ("ROLEKIT_SESSION", &am)],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let y = Fake::persisted(b.path())
        .unwrap()
        .list(&["role=pm+y".into()])
        .unwrap()
        .pop()
        .unwrap();
    let other = Fake::persisted(b.path())
        .unwrap()
        .spawn(&["role=other".into()])
        .unwrap();
    let r = b.run_at(
        T0,
        &["set", "pm+y", &other, "--name", "p", "--desc", "d"],
        FAKE,
    );
    assert_eq!(r.code, 2, "LSE-1: {}", r.err);
    let holder: String = b
        .db()
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key = 'pm+y' AND state = 'active'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(holder, y);
}

/// STO-1: the desk view writes to the one store; no second SQLite file appears.
#[test]
fn desk_view_uses_the_one_store() {
    let b = Box_::sandbox();
    let r = b.run_at(T0, &["desk", "view", "--scope", "client-a"], FAKE);
    assert_eq!(r.code, 0, "{}", r.err);
    let mut sqlite = vec![];
    let mut dirs = vec![b.path().to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if std::fs::read(&p).is_ok_and(|t| t.starts_with(b"SQLite format 3\0")) {
                sqlite.push(p);
            }
        }
    }
    assert_eq!(sqlite, vec![b.path().join("rolekit.db")]);
    let n: i64 = b
        .db()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'desk_view_row'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

/// `delegate` sends the pool that admission chose and its account, like `spawn`.
#[test]
fn delegate_labels_the_child_with_its_pool_and_account() {
    let b = Box_::sandbox();
    std::fs::write(
        b.path().join("roster.json"),
        r#"{"roles":{"pm":{"kind":"perennial","parent":null,"may_spawn":["worker"]},
                     "worker":{"kind":"ephemeral","parent":"pm","may_spawn":[],"provider":"prov","pool":"pool-a"}}}"#,
    )
    .unwrap();
    let r = b.run(&[
        "pool",
        "upsert",
        "pool-a",
        "--provider",
        "prov",
        "--account",
        "acct-1",
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        "2",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    let pm = Fake::persisted(b.path())
        .unwrap()
        .spawn(&["role=pm+x".into()])
        .unwrap();
    let r = b.run_at(
        T0,
        &["set", "pm+x", &pm, "--name", "pm", "--desc", "d"],
        FAKE,
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let brief = b.path().join("brief.md");
    std::fs::write(&brief, "do it").unwrap();
    let r = b.run_at(
        T0,
        &[
            "delegate",
            "--role",
            "worker+a",
            "--payload",
            brief.to_str().unwrap(),
        ],
        &[("ROLEKIT_RUNNER", "fake"), ("ROLEKIT_SESSION", &pm)],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let w = Fake::persisted(b.path())
        .unwrap()
        .list(&["pool=pool-a".into(), "account=acct-1".into()])
        .unwrap();
    assert_eq!(w.len(), 1, "{}", r.out);
}

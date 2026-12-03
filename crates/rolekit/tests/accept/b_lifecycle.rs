use super::drill;

fn replacement() -> String {
    drill("replace-holder")
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_1_lse_3_replace_holder_drill() {
    let trace = replacement();
    assert!(trace.contains("ack as generation 1 exits 2"));
    assert!(trace.contains("the row status did not change"));
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_1_session_cannot_rotate_or_archive() {
    let s = super::Sandbox::new();
    let holder = s.bind("pm+review", "am");
    let query = "SELECT * FROM leases ORDER BY role_key,generation";
    let before = s.sql(query);
    for verb in ["rotate", "archive"] {
        let result = s
            .command(&[verb, "--role", "pm+review"])
            .env("ROLEKIT_SESSION", &holder)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let reason = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(reason.contains("LIF-1"), "{reason}");
        assert_eq!(s.sql(query), before);
    }
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_2_cold_rotation_delivers_pending_report() {
    let trace = replacement();
    for outcome in [
        "holder B at generation 2",
        "zero send calls to A",
        "the report reached B",
    ] {
        assert!(trace.contains(outcome), "{trace}");
    }
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_4_concurrent_rotations_leave_one_active_lease() {
    let s = super::Sandbox::new();
    let old = s.bind("pm+review", "am");
    let gate = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let rotate = || {
            gate.wait();
            s.run(&["rotate", "--role", "pm+review"])
        };
        let a = scope.spawn(rotate);
        let b = scope.spawn(rotate);
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert!(results.iter().any(|r| r.status.success()), "{results:?}");
    for result in &results {
        assert!(matches!(result.status.code(), Some(0 | 2)), "{result:?}");
    }
    let holder =
        s.sql("SELECT holder_session_id FROM leases WHERE role_key='pm+review' AND state='active'");
    assert_eq!(holder.lines().count(), 1, "{holder}");
    assert_ne!(holder, old);
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_5_closer_preserves_active_holder() {
    assert!(replacement().contains("the closer archived nothing"));
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_6_archive_lists_both_children_first() {
    let trace = replacement();
    let archived = trace.find("pm+x is archived").expect("archived parent");
    for child in [
        "child worker+one generation 1",
        "child worker+two generation 1",
    ] {
        assert!(trace[..archived].contains(child), "{trace}");
    }
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_7_missing_holder_raises_one_alarm_over_two_ticks() {
    use rolekit::runner::{Fake, Runner};
    let s = super::Sandbox::new();
    let holder = s.bind("pm+review", "am");
    Fake::persisted(&s.home())
        .unwrap()
        .archive(&holder)
        .unwrap();
    let alarms = |output: String| {
        output
            .lines()
            .filter(|line| {
                line.starts_with("ALARM ") && line.split_whitespace().any(|s| s == "pm+review")
            })
            .count()
    };
    assert_eq!(alarms(s.success(&["tick"])), 1);
    assert_eq!(
        s.sql("SELECT state FROM leases WHERE role_key='pm+review' AND generation=1"),
        "vacant"
    );
    assert_eq!(alarms(s.success(&["tick"])), 0);
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_3_healthy_holder_can_rotate_without_a_note() {
    use std::time::{Duration, Instant};
    let sandbox = super::Sandbox::new();
    sandbox.bind("pm+review", "am");
    let mut child = sandbox
        .command(&["rotate", "--role", "pm+review"])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("rotation waited for an optional note");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        sandbox.sql("SELECT generation FROM leases WHERE role_key='pm+review' AND state='active'"),
        "2"
    );
}

#[test]
#[ignore = "pending: lifecycle"]
fn lif_8_context_budget_and_ephemeral_done_when() {
    let sandbox = super::Sandbox::new();
    let role = sandbox.bind("pm+review", "am");
    sandbox.bind("worker+build", "pm+review");
    let home = sandbox.home();
    std::fs::write(home.join("roster.json"), r#"{"roles":{"pm":{"kind":"perennial","context_budget":100},"worker":{"kind":"ephemeral","done_when":"test -f accepted"}}}"#).unwrap();
    let path = home.join("fake-runner.json");
    let mut world: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    world["agents"][&role]["context_used"] = 100.into();
    std::fs::write(&path, world.to_string()).unwrap();
    sandbox.sql("INSERT INTO messages(kind,from_role,to_role,scope,generation,status,payload_path,created_at)
                VALUES('report','worker+build','pm+review','sandbox',1,'queued','build.md','2026-01-31T12:00:00Z')");
    sandbox.success(&["tick"]);
    let active = "SELECT role_key,generation FROM leases WHERE state='active' ORDER BY role_key";
    assert_eq!(sandbox.sql(active), "pm+review|1\nworker+build|1");
    world = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    world["agents"][&role]["context_used"] = 101.into();
    std::fs::write(path, world.to_string()).unwrap();
    std::fs::write(home.parent().unwrap().join("accepted"), "").unwrap();
    sandbox.success(&["tick"]);
    assert_eq!(sandbox.sql(active), "pm+review|2");
    assert_eq!(
        sandbox.sql("SELECT state FROM leases WHERE role_key='worker+build'"),
        "retired"
    );
}

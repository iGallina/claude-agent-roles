//! The binary: `rolekit doctor`, `rolekit status` and `rolekit drill adapter --fixture paseo`
//! on a sandbox home, with the fake runner and no daemon.
use std::process::Command;

fn run(home: &std::path::Path, user: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(args)
        .env_clear()
        .env("HOME", user)
        .env("ROLEKIT_HOME", home)
        .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z")
        .output()
        .unwrap();
    (
        o.status.code().unwrap(),
        String::from_utf8_lossy(&o.stdout).into(),
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

fn has_id(s: &str) -> bool {
    rolekit::doctor::contains_session_id(s)
}

#[test]
fn drill_adapter_fixture_paseo_passes_steps_1_to_3() {
    let (h, u) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert_eq!(run(h.path(), u.path(), &["init", "--sandbox"]).0, 0);
    let (code, out, err) = run(
        h.path(),
        u.path(),
        &["drill", "adapter", "--fixture", "paseo"],
    );
    assert_eq!(code, 0, "{out}\n{err}");
    for want in [
        "step 1: ok   turn failure gives a rotation",
        "step 1: ok   manual archive gives a vacant lease and one alarm",
        "step 1: ok   old permission prompt gives one BLOCKED row",
        "step 1: ok   unsupported model gives a spawn refusal",
        "step 1: ok   zero send calls to a retired session (0)",
        "step 2: ok   conformance on fake",
        "step 2: ok   conformance on cli",
        "step 3: ok",
        "step 4: ok",
    ] {
        assert!(out.contains(want), "missing {want:?} in\n{out}");
    }
    assert!(!has_id(&out), "the drill printed a session id:\n{out}");
}

#[test]
fn doctor_on_a_sandbox_home_lists_no_session_id_and_six_levels() {
    let (h, u) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (code, out, err) = run(h.path(), u.path(), &["doctor"]);
    assert_eq!(code, 0, "{err}");
    assert!(!has_id(&out), "{out}");
    for v in ["spawn", "send", "report", "rotate", "archive", "gate"] {
        assert!(out.contains(&format!("  {v:<8}")), "{v} missing in\n{out}");
    }
    assert!(
        out.contains("literal session ids outside leases: 0"),
        "{out}"
    );
    assert!(
        out.contains("rolekit controls only what passes through rolekit."),
        "{out}"
    );
}

#[test]
fn doctor_flags_an_id_in_a_stray_file_without_printing_it() {
    let (h, u) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(h.path().join("notes.txt"), rolekit::runner::fake_id(1)).unwrap();
    let (code, out, _) = run(h.path(), u.path(), &["doctor"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("literal session ids outside leases: 1 (notes.txt)"),
        "{out}"
    );
    assert!(!has_id(&out));
}

#[test]
fn status_prints_the_desk_counters() {
    let (h, u) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert_eq!(run(h.path(), u.path(), &["init", "--sandbox"]).0, 0);
    let (code, out, _) = run(h.path(), u.path(), &["status"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("defects 0")
            && out.contains("misses 0")
            && out.contains("two_way_reached_owner 0"),
        "{out}"
    );
}

#[test]
fn drill_with_another_fixture_is_a_usage_error() {
    let (h, u) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert_eq!(run(h.path(), u.path(), &["init", "--sandbox"]).0, 0);
    assert_eq!(
        run(
            h.path(),
            u.path(),
            &["drill", "adapter", "--fixture", "other"]
        )
        .0,
        1
    );
}

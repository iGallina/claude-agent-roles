//! Council lane 8: core CLI refusals (F-02, F-03, F-15, F-05, F-13, F-14).
mod common;
use common::Box_;

const DRILLS: &[&str] = &[
    "blind-reader",
    "lost-reply",
    "replace-holder",
    "spawn-gates",
    "closed-pool",
    "adapter",
    "desk-flood",
    "door-replay",
    "bad-summarizer",
];

fn listing(b: &Box_) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(b.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn f02_each_drill_refuses_a_home_without_a_sandbox_mark() {
    let b = Box_::bare();
    assert_eq!(
        b.run(&["init"]).code,
        0,
        "plain init makes a home with no mark"
    );
    let before = listing(&b);
    for d in DRILLS {
        let r = b.run(&["drill", d]);
        assert_eq!(r.code, 2, "{d}: {}", r.err);
        assert!(r.err.contains("GEN-2"), "{d}: {}", r.err);
        assert_eq!(listing(&b), before, "{d} wrote into the home");
    }
}

#[test]
fn f03_unset_home_refusal_names_gen1_and_a_valid_command() {
    let b = Box_::bare();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_rolekit"));
    let o = c
        .arg("list")
        .env_clear()
        .env("HOME", b.user.path())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2));
    assert!(err.contains("GEN-1"), "{err}");
    assert!(err.contains("Valid:"), "{err}");
}

fn build(cwd: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .arg("build")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .output()
        .unwrap();
    (
        o.status.code().unwrap(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn f15_build_with_no_roles_dir_and_no_out_refuses_and_leaves_the_file() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("PROTOCOL.md"), "mine\n").unwrap();
    let (code, _, err) = build(d.path(), &[]);
    assert_ne!(code, 0, "{err}");
    assert_eq!(
        std::fs::read_to_string(d.path().join("PROTOCOL.md")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_dir(d.path()).unwrap().count(),
        1,
        "wrote files"
    );
}

#[test]
fn f15_build_out_never_replaces_a_file_without_a_generated_note() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("PROTOCOL.md"), "mine\n").unwrap();
    let (code, _, err) = build(d.path(), &["--out", out.to_str().unwrap()]);
    assert_ne!(code, 0, "{err}");
    assert_eq!(
        std::fs::read_to_string(out.join("PROTOCOL.md")).unwrap(),
        "mine\n"
    );
}

#[test]
fn f15_build_out_on_an_empty_directory_writes_the_embedded_sources() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    let (code, _, err) = build(d.path(), &["--out", out.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.join("PROTOCOL.md").is_file());
}

#[test]
fn f19_build_roster_lists_the_roles_of_the_roster() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    let solo = concat!(env!("CARGO_MANIFEST_DIR"), "/../../presets/solo.json");
    let (code, stdout, err) = build(
        d.path(),
        &["--roster", solo, "--out", out.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{err}");
    let p = std::fs::read_to_string(out.join("PROTOCOL.md")).unwrap();
    let from = p.find("| Order | Role |").unwrap();
    let block: Vec<&str> = p[from..]
        .lines()
        .take_while(|l| l.starts_with('|'))
        .filter(|l| l.contains('`'))
        .collect();
    assert_eq!(block.len(), 3, "{p}");
    assert!(stdout.contains("3 role"), "{stdout}");
}

const KEY: &str = "task-worker+fix-race";

fn set_holder(b: &Box_) -> String {
    use rolekit::runner::{Fake, Runner};
    let id = Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap();
    let r = b.run(&["set", KEY, &id, "--name", "W", "--desc", "d"]);
    assert_eq!(r.code, 0, "{}", r.err);
    id
}

#[test]
fn f05_set_writes_a_lease_and_no_assignments_file() {
    let b = Box_::sandbox();
    let id = set_holder(&b);
    assert!(!b.path().join("assignments.json").exists());
    let conn = rusqlite::Connection::open(b.path().join("rolekit.db")).unwrap();
    let (state, holder): (String, String) = conn
        .query_row(
            "SELECT state, holder_session_id FROM leases WHERE role_key = ?1",
            [KEY],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((state.as_str(), holder.as_str()), ("active", id.as_str()));
    assert_eq!(b.run(&["resolve", KEY]).out, format!("{id}\n"));
    assert!(b.run(&["list"]).out.contains(KEY));
}

#[test]
fn f05_a_session_cannot_resolve() {
    let b = Box_::sandbox();
    let id = set_holder(&b);
    let r = b.run_at(common::T0, &["resolve", KEY], &[("ROLEKIT_SESSION", &id)]);
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("STO-5"), "{}", r.err);
    assert!(!r.out.contains(&id), "{}", r.out);
}

#[test]
fn f05_set_labels_the_session_with_the_whole_role_key() {
    let b = Box_::sandbox();
    let id = set_holder(&b);
    use rolekit::runner::{Fake, Runner};
    let labels = Fake::persisted(b.path())
        .unwrap()
        .list(&[format!("role={KEY}")])
        .unwrap();
    assert_eq!(labels, vec![id]);
}

#[test]
fn f14_a_home_with_no_sandbox_mark_ignores_rolekit_now() {
    let b = Box_::bare();
    assert_eq!(b.run(&["init"]).code, 0);
    use rolekit::runner::{Fake, Runner};
    let id = Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap();
    let r = b.run_at(
        "2020-01-01T00:00:00Z",
        &["set", KEY, &id, "--name", "W", "--desc", "d"],
        &[],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    let l = b.run(&["list", "--json"]);
    let j: serde_json::Value = serde_json::from_str(&l.out).unwrap();
    let at = j["entries"][0]["set_at"].as_str().unwrap();
    assert!(!at.starts_with("2020"), "ROLEKIT_NOW stamped the row: {at}");
}

#[test]
fn f14_a_session_cannot_set_the_tick_clock() {
    let b = Box_::sandbox();
    let sid = ["00000001", "0000", "0000", "0000", "000000000001"].join("-");
    let r = b.run_at(
        common::T0,
        &["tick", "--now", "2030-01-01T00:00:00Z"],
        &[("ROLEKIT_SESSION", &sid)],
    );
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("GEN-5"), "{}", r.err);
}

#[test]
fn f13_tick_now_twice_is_exit_1() {
    let b = Box_::sandbox();
    let r = b.run(&[
        "tick",
        "--now",
        "2026-01-31T12:00:00Z",
        "--now",
        "2026-01-31T13:00:00Z",
    ]);
    assert_eq!(r.code, 1, "{}", r.err);
}

#[test]
fn f01_interim_a_session_cannot_set_retire_or_sweep() {
    let b = Box_::sandbox();
    let id = set_holder(&b);
    let s = [("ROLEKIT_SESSION", id.as_str())];
    for args in [
        vec![
            "set",
            "task-worker+other",
            id.as_str(),
            "--name",
            "n",
            "--desc",
            "d",
        ],
        vec!["retire", KEY],
        vec!["sweep"],
    ] {
        let r = b.run_at(common::T0, &args, &s);
        assert_eq!(r.code, 2, "{args:?}: {}", r.err);
        assert!(r.err.contains("GEN-6"), "{args:?}: {}", r.err);
    }
    // The operator still can.
    assert_eq!(b.run(&["retire", KEY]).code, 0);
}

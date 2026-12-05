//! The ledger commands through the real binary: the drill, and refusals that store nothing.
use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str], session: Option<&str>) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
    c.args(args)
        .env_clear()
        .env("HOME", home.join("user"))
        .env("ROLEKIT_HOME", home.join("h"))
        .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z");
    if let Some(s) = session {
        c.env("ROLEKIT_SESSION", s);
    }
    c.output().unwrap()
}

#[test]
fn drill_lost_reply_exits_zero() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(
        run(d.path(), &["init", "--sandbox"], None).status.code(),
        Some(0)
    );
    let o = run(d.path(), &["drill", "lost-reply"], None);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stdout).contains("lost-reply: ok"));
}

#[test]
fn a_session_id_as_target_exits_two_and_stores_no_row() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(
        run(d.path(), &["init", "--sandbox"], None).status.code(),
        Some(0)
    );
    let p = d.path().join("p.txt");
    std::fs::write(&p, "x").unwrap();
    let o = run(
        d.path(),
        &[
            "send",
            "--to-role",
            &rolekit::runner::fake_id(7),
            "--payload",
            p.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(
        o.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("VRB-3"));
    let conn = rusqlite::Connection::open(d.path().join("h").join("rolekit.db")).unwrap();
    let n: i64 = conn
        .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn a_session_verb_without_a_lease_is_refused() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(
        run(d.path(), &["init", "--sandbox"], None).status.code(),
        Some(0)
    );
    let o = run(
        d.path(),
        &["report", "--status", "DONE"],
        Some(rolekit::runner::fake_id(7).as_str()),
    );
    assert_eq!(o.status.code(), Some(2));
    let o = run(d.path(), &["report", "--status", "DONE"], None);
    assert_eq!(o.status.code(), Some(2), "operator has no report verb");
}

#[test]
fn status_prints_both_counters() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(
        run(d.path(), &["init", "--sandbox"], None).status.code(),
        Some(0)
    );
    let o = run(d.path(), &["status"], None);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("hops_per_ask") && out.contains("two_way_reached_owner"));
}

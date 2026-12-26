//! The live `paseo send` has a time limit, says so when it passes, and keeps the text out of the
//! error.
use rolekit::adapters::paseo::{Daemon, ShellDaemon};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

/// A `paseo` that lists no agent and runs `send` as `script` says.
fn paseo(dir: &std::path::Path, script: &str) -> String {
    let at = dir.join("paseo");
    let body = format!("#!/bin/sh\n[ \"$1\" = ls ] && echo '[]' && exit 0\n{script}\n");
    std::fs::write(&at, body).unwrap();
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    at.display().to_string()
}

#[test]
fn a_send_past_its_limit_is_killed_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = ShellDaemon::new(&paseo(dir.path(), "sleep 30"))
        .with_send_timeout(Duration::from_millis(200));
    let from = Instant::now();
    let e = daemon.message("s1", "private words").unwrap_err();
    assert!(e.msg.contains(rolekit::runner::TIMED_OUT), "{}", e.msg);
    assert!(!e.msg.contains("private words"), "{}", e.msg);
    assert!(from.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_failed_send_keeps_the_error_and_not_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = ShellDaemon::new(&paseo(dir.path(), "echo 'daemon down' >&2; exit 1"));
    let e = daemon.message("s1", "private words").unwrap_err();
    assert!(e.msg.ends_with("daemon down"), "{}", e.msg);
    assert!(!e.msg.contains("private words"), "{}", e.msg);
    assert!(!e.msg.contains(rolekit::runner::TIMED_OUT), "{}", e.msg);
}

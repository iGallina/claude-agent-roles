//! The guard at the process seam: the binary refuses before it opens a file.
use std::process::{Command, Output};

fn rolekit(args: &[&str], home: Option<&std::path::Path>, user_home: &std::path::Path) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
    c.args(args).env_clear().env("HOME", user_home);
    if let Some(h) = home {
        c.env("ROLEKIT_HOME", h);
    }
    c.output().unwrap()
}

#[test]
fn unset_home_refuses_and_writes_nothing() {
    let user = tempfile::tempdir().unwrap();
    let out = rolekit(&["list"], None, user.path());
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(std::fs::read_dir(user.path()).unwrap().count(), 0);
}

#[test]
fn default_homes_refuse_and_write_nothing() {
    let user = tempfile::tempdir().unwrap();
    for dir in [
        user.path().to_path_buf(),
        user.path().join(".paseo"),
        user.path().join(".rolekit"),
    ] {
        let out = rolekit(&["list"], Some(&dir), user.path());
        assert_eq!(out.status.code(), Some(7), "{}", dir.display());
    }
    assert_eq!(std::fs::read_dir(user.path()).unwrap().count(), 0);
}

#[test]
fn help_and_version_need_no_home() {
    let user = tempfile::tempdir().unwrap();
    for a in ["--help", "--version"] {
        assert_eq!(
            rolekit(&[a], None, user.path()).status.code(),
            Some(0),
            "{a}"
        );
    }
}

#[test]
fn a_valid_sandbox_passes_the_guard() {
    let user = tempfile::tempdir().unwrap();
    let sandbox = tempfile::tempdir().unwrap();
    let out = rolekit(&["nope"], Some(sandbox.path()), user.path());
    // Past the guard: the command itself is unknown (64), not an isolation refusal (7).
    assert_eq!(out.status.code(), Some(64));
}

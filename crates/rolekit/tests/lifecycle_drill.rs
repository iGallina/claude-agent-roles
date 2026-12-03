//! `rolekit drill replace-holder` on the built binary, in a sandbox home.
use std::process::Command;

fn drill(args: &[&str]) -> (i32, String) {
    let (home, user) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(args)
            .env_clear()
            .env("HOME", user.path())
            .env("ROLEKIT_HOME", home.path())
            .output()
            .unwrap()
    };
    assert!(run(&["init", "--sandbox"]).status.success());
    let o = run(args);
    (
        o.status.code().unwrap(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
    )
}

#[test]
fn replace_holder_passes_and_prints_every_step() {
    let (code, out) = drill(&["drill", "replace-holder"]);
    assert_eq!(code, 0, "{out}");
    for n in 1..=7 {
        assert!(out.contains(&format!("step {n}:")), "{out}");
    }
    assert!(
        out.trim_end().ends_with("drill replace-holder: ok"),
        "{out}"
    );
}

#[test]
fn an_unknown_drill_is_a_usage_error() {
    assert_eq!(drill(&["drill", "nope"]).0, 1);
}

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

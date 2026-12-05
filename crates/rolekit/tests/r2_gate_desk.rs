//! GEN-6 on the desk verbs that only the operator runs: `answer`, `probe-moot`, `resolve`.
//! Binary tests on a live home (no sandbox mark), offline.
use std::process::Command;

struct Env {
    home: tempfile::TempDir,
    cfg: tempfile::TempDir,
}

impl Env {
    fn new(sandbox: bool) -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
        };
        let r = e.run(if sandbox {
            &["init", "--sandbox"]
        } else {
            &["init"]
        });
        assert_eq!(r.0, 0, "{}", r.1);
        e
    }

    /// (exit code, stderr)
    fn run(&self, args: &[&str]) -> (i32, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(args)
            .env_clear()
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("HOME", self.cfg.path().join("no-home"))
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .output()
            .unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stderr).into(),
        )
    }
}

const VERBS: &[&[&str]] = &[
    &["desk", "answer", "--key", "k1", "--choice", "1"],
    &["desk", "probe-moot", "--key", "k1"],
    &["desk", "resolve", "--key", "k1"],
    &[
        "desk", "advisor", "record", "--slice", "p:c", "--item", "k1", "--agreed",
    ],
    &["desk", "advisor", "promote", "--slice", "p:c"],
];

#[test]
fn gen6_desk_operator_verbs_refuse_without_a_token() {
    let e = Env::new(false);
    for args in VERBS {
        let (code, err) = e.run(args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains("GEN-6"), "{args:?}: {err}");
        assert!(err.contains("rolekit operator init"), "{args:?}: {err}");
    }
}

#[test]
fn gen6_desk_operator_verbs_pass_the_gate_with_a_token() {
    let e = Env::new(false);
    assert_eq!(e.run(&["operator", "init"]).0, 0);
    for args in VERBS {
        let (_, err) = e.run(args);
        assert!(!err.contains("GEN-6"), "{args:?}: {err}");
    }
}

#[test]
fn gen6_desk_operator_verbs_keep_the_sandbox_operator() {
    let e = Env::new(true);
    for args in VERBS {
        let (_, err) = e.run(args);
        assert!(!err.contains("GEN-6"), "{args:?}: {err}");
    }
}

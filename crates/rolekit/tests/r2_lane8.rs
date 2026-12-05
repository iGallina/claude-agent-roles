//! Round 2 Lane 8 binary tests (F-01, GEN-6): the operator is a sandbox home or the holder of
//! the operator token file. Every test drives the `rolekit` binary offline.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

struct Run {
    code: i32,
    out: String,
    err: String,
}

struct Env {
    home: tempfile::TempDir,
    cfg: tempfile::TempDir,
}

impl Env {
    /// A home made by `init` (live) or `init --sandbox`.
    fn new(sandbox: bool) -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
        };
        let r = if sandbox {
            e.run(&["init", "--sandbox"])
        } else {
            e.run(&["init"])
        };
        assert_eq!(r.code, 0, "{}", r.err);
        e
    }

    fn token(&self) -> std::path::PathBuf {
        self.cfg.path().join("rolekit").join("operator-token")
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("HOME", self.cfg.path().join("no-home"))
            .env("XDG_CONFIG_HOME", self.cfg.path());
        c
    }

    fn run(&self, args: &[&str]) -> Run {
        let o = self.cmd(args).output().unwrap();
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into(),
            err: String::from_utf8_lossy(&o.stderr).into(),
        }
    }

    fn run_with(&self, args: &[&str], k: &str, v: &str) -> Run {
        let o = self.cmd(args).env(k, v).output().unwrap();
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into(),
            err: String::from_utf8_lossy(&o.stderr).into(),
        }
    }
}

const OPERATOR_COMMANDS: &[&[&str]] = &[
    &["approval", "record", "--key", "ASK-1", "--origin", "/x"],
    &["rotate", "--role", "pm+x"],
    &["archive", "--role", "pm+x"],
    &["retire", "pm+x"],
    &["resolve", "pm+x"],
    &["set", "pm+x", "agent-1", "--name", "n", "--desc", "d"],
    &["sweep"],
    &["desk", "close", "--scope", "s"],
    &["outward", "approve", "--id", "1"],
    &["pool", "reopen", "--provider", "p"],
    &["door", "mark-reversible", "--key", "ASK-1"],
];

fn denied(r: &Run, args: &[&str]) {
    assert_eq!(r.code, 2, "{args:?}: {}{}", r.out, r.err);
    assert!(r.err.contains("GEN-6"), "{args:?}: {}", r.err);
    assert!(
        r.err.contains("rolekit operator init"),
        "{args:?}: {}",
        r.err
    );
}

#[test]
fn f01_live_home_without_token_refuses_every_operator_command() {
    let e = Env::new(false);
    for args in OPERATOR_COMMANDS {
        denied(&e.run(args), args);
    }
}

#[test]
fn f01_session_that_unsets_the_variable_gets_no_authority() {
    // The caller holds no token: dropping ROLEKIT_SESSION leaves it with nothing.
    let e = Env::new(false);
    let r = e.run(&["rotate", "--role", "pm+x"]);
    denied(&r, &["rotate"]);
}

#[test]
fn f01_sandbox_home_keeps_the_operator_without_a_token() {
    let e = Env::new(true);
    let r = e.run(&["sweep"]);
    assert_eq!(r.code, 0, "{}", r.err);
    for args in OPERATOR_COMMANDS {
        let r = e.run(args);
        assert!(!r.err.contains("operator init"), "{args:?}: {}", r.err);
    }
}

#[test]
fn f01_live_home_with_token_0600_is_operator() {
    let e = Env::new(false);
    let r = e.run(&["operator", "init"]);
    assert_eq!(r.code, 0, "{}", r.err);
    let mode = std::fs::metadata(e.token()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let r = e.run(&["sweep"]);
    assert_eq!(r.code, 0, "{}", r.err);
    for args in OPERATOR_COMMANDS {
        let r = e.run(args);
        assert!(!r.err.contains("operator init"), "{args:?}: {}", r.err);
    }
}

#[test]
fn f01_token_file_with_group_or_other_bits_is_refused() {
    let e = Env::new(false);
    assert_eq!(e.run(&["operator", "init"]).code, 0);
    std::fs::set_permissions(e.token(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let r = e.run(&["sweep"]);
    denied(&r, &["sweep"]);
    assert!(r.err.contains("644"), "{}", r.err);
}

#[test]
fn f01_operator_init_prints_the_path_never_the_token_and_never_overwrites() {
    let e = Env::new(false);
    let r = e.run(&["operator", "init"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(r.out.contains(e.token().to_str().unwrap()), "{}", r.out);
    let token = std::fs::read_to_string(e.token()).unwrap();
    assert!(token.trim().len() >= 64);
    assert!(!r.out.contains(token.trim()) && !r.err.contains(token.trim()));
    let r2 = e.run(&["operator", "init"]);
    assert_eq!(r2.code, 2, "{}{}", r2.out, r2.err);
    assert!(r2.err.contains("GEN-6"), "{}", r2.err);
    assert_eq!(std::fs::read_to_string(e.token()).unwrap(), token);
}

#[test]
fn f01_a_session_cannot_create_the_token() {
    let e = Env::new(false);
    let r = e.run_with(&["operator", "init"], "ROLEKIT_SESSION", "agent-1");
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(!Path::new(&e.token()).exists());
}

#[test]
fn f01_token_override_honoured_outside_a_sandbox_and_never_inside_the_home() {
    let e = Env::new(false);
    let other = tempfile::tempdir().unwrap();
    let file = other.path().join("tok");
    let f = file.to_str().unwrap();
    let r = e.run_with(&["operator", "init"], "ROLEKIT_OPERATOR_TOKEN_FILE", f);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(file.exists() && !e.token().exists());
    let r = e.run_with(&["sweep"], "ROLEKIT_OPERATOR_TOKEN_FILE", f);
    assert_eq!(r.code, 0, "{}", r.err);
    // A token inside ROLEKIT_HOME is no proof: the sandbox could read it.
    let inside = e.home.path().join("tok");
    let r = e.run_with(
        &["operator", "init"],
        "ROLEKIT_OPERATOR_TOKEN_FILE",
        inside.to_str().unwrap(),
    );
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(!inside.exists());
}

#[test]
fn f01_a_session_with_a_token_present_stays_a_session() {
    let e = Env::new(false);
    assert_eq!(e.run(&["operator", "init"]).code, 0);
    let r = e.run_with(&["sweep"], "ROLEKIT_SESSION", "agent-1");
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("GEN-6"), "{}", r.err);
}

//! The CLI process with the fake runner: set, resolve, retire, list, whoami, sweep, the clock and the store.
use rolekit::runner::{Fake, Runner};
use std::path::Path;
use std::process::{Command, Output};

struct Sandbox {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
}

struct Run {
    code: i32,
    out: String,
    err: String,
}

impl Sandbox {
    fn new() -> Sandbox {
        Sandbox {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
        }
    }
    fn home(&self) -> &Path {
        self.home.path()
    }
    fn agent(&self, labels: &[&str]) -> String {
        let l: Vec<String> = labels.iter().map(|s| s.to_string()).collect();
        Fake::persisted(self.home()).unwrap().spawn(&l).unwrap()
    }
    fn raw(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home())
            .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z");
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().unwrap()
    }
    fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let o = self.raw(args, env);
        Run {
            code: o.status.code().unwrap(),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }
    fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }
    fn state(&self) -> serde_json::Value {
        serde_json::from_str(
            &std::fs::read_to_string(self.home().join("assignments.json")).unwrap(),
        )
        .unwrap()
    }
}

const WORKER: &str = "task-worker/fix-race";

fn set_args<'a>(key: &'a str, id: &'a str) -> Vec<&'a str> {
    vec!["set", key, id, "--name", "Worker A", "--desc", "fix a race"]
}

#[test]
fn set_then_resolve_then_retire() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    let r = s.run(&set_args(WORKER, &a));
    assert_eq!(r.code, 0, "{}", r.err);
    let e = &s.state()["entries"][WORKER];
    assert_eq!(
        (e["id"].as_str(), e["kind"].as_str(), e["set_at"].as_str()),
        (
            Some(a.as_str()),
            Some("ephemeral"),
            Some("2026-01-31T12:00:00Z")
        )
    );
    assert_eq!(s.run(&["resolve", WORKER]).out, format!("{a}\n"));
    let r = s.run(&["retire", WORKER]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(s.run(&["resolve", WORKER]).code, 2);
    assert_eq!(s.state()["history"][0]["key"], WORKER);
    assert_eq!(
        s.state()["history"][0]["retired_at"],
        "2026-01-31T12:00:00Z"
    );
}

#[test]
fn unknown_role_is_exit_5_and_writes_nothing() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args("janitor", &a)).code, 5);
    assert!(!s.home().join("assignments.json").exists());
}

#[test]
fn a_second_holder_is_exit_3() {
    let s = Sandbox::new();
    let (a, b) = (s.agent(&[]), s.agent(&[]));
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 0);
    assert_eq!(s.run(&set_args(WORKER, &b)).code, 3);
}

#[test]
fn one_session_holds_one_key() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 0);
    assert_eq!(s.run(&set_args("task-worker/other", &a)).code, 3);
}

#[test]
fn key_shape_follows_the_roster_kind() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args("task-worker", &a)).code, 5); // ephemeral needs /<task>
    assert_eq!(s.run(&set_args("owner-desk/x", &a)).code, 5); // perennial takes no task
    assert_eq!(s.run(&set_args("owner-desk+x", &a)).code, 5); // no area for this role
    assert_eq!(s.run(&set_args("Owner-Desk", &a)).code, 5); // invalid key
}

#[test]
fn area_required_role_from_a_roster_file() {
    let s = Sandbox::new();
    std::fs::write(
        s.home().join("roster.json"),
        r#"{"roles":{"project-manager":{"kind":"perennial","area_required":true}}}"#,
    )
    .unwrap();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args("project-manager", &a)).code, 5);
    assert_eq!(s.run(&set_args("project-manager+project-x", &a)).code, 0);
    assert_eq!(
        s.run(&["resolve", "project-manager+project-x"]).out,
        format!("{a}\n")
    );
    assert_eq!(s.run(&["retire", "project-manager"]).code, 5); // would match every area
}

#[test]
fn set_needs_a_live_full_id() {
    let s = Sandbox::new();
    assert_eq!(
        s.run(&["set", WORKER, "abc", "--name", "n", "--desc", "d"])
            .code,
        64
    );
    let gone = rolekit::runner::fake_id(77);
    assert_eq!(s.run(&set_args(WORKER, &gone)).code, 4);
    let a = s.agent(&[]);
    Fake::persisted(s.home()).unwrap().archive(&a).unwrap();
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 4);
}

#[test]
fn sweep_moves_archived_ephemeral_entries_to_history() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 0);
    Fake::persisted(s.home()).unwrap().archive(&a).unwrap();
    assert_eq!(s.run(&["sweep"]).out, "swept 1\n");
    assert_eq!(s.run(&["sweep"]).out, "swept 0\n");
    assert!(s.state()["entries"].as_object().unwrap().is_empty());
}

#[test]
fn whoami_reads_the_session_variable() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 0);
    assert_eq!(s.run(&["whoami"]).code, 2);
    let r = s.run_env(&["whoami"], &[("ROLEKIT_SESSION", &a)]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(r.out.starts_with(&format!("key: {WORKER}\n")), "{}", r.out);
}

#[test]
fn list_prints_status_and_json() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 0);
    assert!(s.run(&["list"]).out.contains("live"));
    let j: serde_json::Value = serde_json::from_str(&s.run(&["list", "--json"]).out).unwrap();
    assert_eq!(j["entries"][0]["status"], "live");
}

#[test]
fn a_bad_clock_value_is_an_error_not_a_fallback() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    let r = s.run_env(&set_args(WORKER, &a), &[("ROLEKIT_NOW", "yesterday")]);
    assert_eq!(r.code, 1);
    assert!(r.err.contains("ROLEKIT_NOW"));
}

#[test]
fn a_corrupt_store_is_reported_and_left_untouched() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    std::fs::write(s.home().join("assignments.json"), "{not json").unwrap();
    let r = s.run(&set_args(WORKER, &a));
    assert_eq!(r.code, 4);
    assert!(r.err.contains("corrupt"));
    assert_eq!(
        std::fs::read_to_string(s.home().join("assignments.json")).unwrap(),
        "{not json"
    );
}

#[test]
fn a_crash_between_temp_file_and_rename_keeps_the_old_state() {
    let s = Sandbox::new();
    let (a, b) = (s.agent(&[]), s.agent(&[]));
    assert_eq!(s.run(&set_args(WORKER, &a)).code, 0);
    let before = std::fs::read_to_string(s.home().join("assignments.json")).unwrap();
    let r = s.run_env(
        &set_args("task-worker/other", &b),
        &[("ROLEKIT_FAULT_AFTER_TEMP", "1")],
    );
    assert_eq!(r.code, 70);
    assert_eq!(
        std::fs::read_to_string(s.home().join("assignments.json")).unwrap(),
        before
    );
}

#[test]
fn only_the_fake_adapter_exists() {
    let s = Sandbox::new();
    let r = s.run_env(&["list"], &[("ROLEKIT_RUNNER", "paseo")]);
    assert_eq!(r.code, 4);
    assert!(r.err.contains("fake"));
}

#[test]
fn concurrent_sets_for_one_key_leave_one_holder() {
    let s = Sandbox::new();
    let ids: Vec<String> = (0..4).map(|_| s.agent(&[])).collect();
    let kids: Vec<_> = ids
        .iter()
        .map(|id| {
            let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
            c.args(set_args(WORKER, id))
                .env_clear()
                .env("HOME", s.user.path())
                .env("ROLEKIT_HOME", s.home())
                .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z")
                .spawn()
                .unwrap()
        })
        .collect();
    let codes: Vec<i32> = kids
        .into_iter()
        .map(|mut k| k.wait().unwrap().code().unwrap())
        .collect();
    assert_eq!(codes.iter().filter(|c| **c == 0).count(), 1, "{codes:?}");
    assert!(
        codes.iter().filter(|c| **c != 0).all(|c| *c == 3),
        "{codes:?}"
    );
}

#[test]
fn usage_errors_are_64() {
    let s = Sandbox::new();
    assert_eq!(s.run(&["resolve"]).code, 64);
    assert_eq!(s.run(&["list", "--bogus"]).code, 64);
    assert_eq!(s.run(&["frobnicate"]).code, 64);
}

mod cli {
    use super::*;

    #[test]
    fn version_prints_sha() {
        // `version` needs no home. The SHA is hex, taken from git at build time.
        let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .arg("version")
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
        let out = String::from_utf8_lossy(&o.stdout);
        let words: Vec<&str> = out.split_whitespace().collect();
        assert_eq!(words[0], "rolekit");
        assert_eq!(words[1], env!("CARGO_PKG_VERSION"));
        assert!(
            words[2].len() >= 7 && words[2].bytes().all(|c| c.is_ascii_hexdigit()),
            "{out}"
        );
    }

    #[test]
    fn exit_codes_0_2_1() {
        let s = Sandbox::new();
        assert_eq!(s.run(&["init", "--sandbox"]).code, 0);
        let reg = [
            "monitor",
            "register",
            "m",
            "--scope",
            "default",
            "--interval",
            "300",
            "--late-after",
            "3",
        ];
        assert_eq!(s.run(&reg).code, 0);
        // A rule refuses: exit 2, the requirement ID and the valid command in the message.
        let r = s.run(&["beat", "ghost", "--ok", "--count", "0", "--proof", "p"]);
        assert_eq!(r.code, 2);
        assert!(
            r.err.contains("MON-10") && r.err.contains("rolekit monitor register"),
            "{}",
            r.err
        );
        // Any other error: exit 1.
        assert_eq!(
            s.run(&["beat", "m", "--ok", "--count", "x", "--proof", "p"])
                .code,
            1
        );
        assert_eq!(
            s.run_env(&["tick"], &[("ROLEKIT_NOW", "not a time")]).code,
            1
        );
    }
}

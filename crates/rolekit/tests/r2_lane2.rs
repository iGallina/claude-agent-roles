//! Round 2 Lane 2 binary tests (F-05, F-30, F-03, F-07, F-04 refusals).
//! Every test drives the `rolekit` binary offline with a temp `ROLEKIT_HOME`, `fake` runner,
//! and injected `ROLEKIT_NOW`.
use rolekit::runner::{Fake, Runner};
use std::path::Path;
use std::process::Command;

const T0: &str = "2026-01-31T12:00:00Z";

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
        let s = Sandbox {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
        };
        let r = s.run(&["init", "--sandbox"]);
        assert_eq!(r.code, 0, "{}", r.err);
        s
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn agent(&self, labels: &[&str]) -> String {
        let l: Vec<String> = labels.iter().map(|x| x.to_string()).collect();
        Fake::persisted(self.home()).unwrap().spawn(&l).unwrap()
    }

    fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", T0);
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }

    fn as_session(&self, sid: &str, args: &[&str]) -> Run {
        self.run_env(args, &[("ROLEKIT_SESSION", sid)])
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home().join("rolekit.db")).unwrap()
    }

    fn write_am_roster(&self) {
        let roster = serde_json::json!({
            "roles": {
                "am": {"kind": "perennial", "area_required": true},
                "task-worker": {"kind": "ephemeral", "area_required": true}
            }
        });
        std::fs::write(
            self.home().join("roster.json"),
            serde_json::to_vec_pretty(&roster).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn f05_session_cannot_list_holders_or_session_ids() {
    let s = Sandbox::new();
    s.write_am_roster();
    let a = s.agent(&[]);
    let b = s.agent(&[]);
    assert_eq!(
        s.run(&[
            "set",
            "am+client-a",
            &a,
            "--name",
            "AM A",
            "--desc",
            "client a",
            "--scope",
            "client-a",
        ])
        .code,
        0
    );
    assert_eq!(
        s.run(&[
            "set",
            "am+client-b",
            &b,
            "--name",
            "AM B",
            "--desc",
            "client b",
            "--scope",
            "client-b",
        ])
        .code,
        0
    );

    for args in [
        &["list"][..],
        &["list", "--json"][..],
        &["list", "--all", "--json"][..],
    ] {
        let r = s.as_session(&a, args);
        assert_eq!(r.code, 2, "{args:?}: out={} err={}", r.out, r.err);
        assert!(r.err.contains("STO-5"), "{args:?}: {}", r.err);
        assert!(r.err.contains("Valid:"), "{args:?}: {}", r.err);
        assert!(!r.out.contains(&a), "{args:?} leaked own id: {}", r.out);
        assert!(!r.out.contains(&b), "{args:?} leaked other id: {}", r.out);
        assert!(
            !r.out.contains("client-b"),
            "{args:?} leaked other scope: {}",
            r.out
        );
    }

    // Operator can still list.
    let op = s.run(&["list", "--json", "--all"]);
    assert_eq!(op.code, 0, "{}", op.err);
    assert!(op.out.contains(&a));
    assert!(op.out.contains(&b));
}

#[test]
fn f30_set_records_scope_on_lease_and_holder() {
    let s = Sandbox::new();
    s.write_am_roster();
    let a = s.agent(&[]);
    let r = s.run(&[
        "set",
        "am+client-a",
        &a,
        "--name",
        "AM A",
        "--desc",
        "account manager",
        "--scope",
        "client-a",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);

    let db = s.db();
    let lease_scope: String = db
        .query_row(
            "SELECT scope FROM leases WHERE role_key = 'am+client-a' AND state = 'active'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(lease_scope, "client-a");

    let holder_scope: String = db
        .query_row(
            "SELECT scope FROM holders WHERE role_key = 'am+client-a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(holder_scope, "client-a");

    // Empty --scope is refused with STO-2.
    let b = s.agent(&[]);
    let bad = s.run(&[
        "set",
        "am+client-b",
        &b,
        "--name",
        "AM B",
        "--desc",
        "bad scope",
        "--scope",
        "",
    ]);
    assert_eq!(bad.code, 2, "{}", bad.err);
    assert!(bad.err.contains("STO-2"), "{}", bad.err);
    assert!(bad.err.contains("Valid:"), "{}", bad.err);
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM leases WHERE role_key = 'am+client-b'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn f03_resolve_missing_arg_prints_expected_1_got_0() {
    let s = Sandbox::new();
    let r = s.run(&["resolve"]);
    assert_eq!(r.code, 1, "{}", r.err);
    assert!(
        r.err.contains("expected 1 argument(s), got 0"),
        "swapped args in error message: {}",
        r.err
    );
}

#[test]
fn f03_resolve_session_refusal_names_a_session_command() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(
        s.run(&[
            "set",
            "task-worker+fix-race",
            &a,
            "--name",
            "Worker",
            "--desc",
            "d",
        ])
        .code,
        0
    );

    let r = s.as_session(&a, &["resolve", "task-worker+fix-race"]);
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("STO-5"), "{}", r.err);
    assert!(r.err.contains("Valid:"), "{}", r.err);
    assert!(
        !r.err.contains("send --to-role"),
        "refusal suggested operator-only send: {}",
        r.err
    );
    assert!(
        r.err.contains("rolekit report")
            || r.err.contains("rolekit delegate")
            || r.err.contains("rolekit pending")
            || r.err.contains("rolekit ask"),
        "refusal did not name a session command: {}",
        r.err
    );
}

#[test]
fn f07_retire_refuses_session_uuid_target() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    assert_eq!(
        s.run(&[
            "set",
            "task-worker+fix-race",
            &a,
            "--name",
            "Worker",
            "--desc",
            "d",
        ])
        .code,
        0
    );

    let r = s.run(&["retire", &a]);
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("VRB-3"), "{}", r.err);
    assert!(r.err.contains("Valid:"), "{}", r.err);

    // The active lease was not touched.
    let res = s.run(&["resolve", "task-worker+fix-race"]);
    assert_eq!(res.code, 0, "{}", res.err);
    assert_eq!(res.out, format!("{a}\n"));
}

#[test]
fn f03_and_f04_core_cli_refusals_use_helper_and_log_refused_events_without_session_id() {
    let s = Sandbox::new();
    let a = s.agent(&[]);
    let b = s.agent(&[]);
    assert_eq!(
        s.run(&[
            "set",
            "task-worker+fix-race",
            &a,
            "--name",
            "Worker",
            "--desc",
            "d",
        ])
        .code,
        0
    );

    let cases: Vec<(&str, Run)> = vec![
        (
            "KEY-4",
            s.run(&["set", "janitor", &b, "--name", "J", "--desc", "d"]),
        ),
        (
            "LSE-1",
            s.run(&[
                "set",
                "task-worker+fix-race",
                &b,
                "--name",
                "W2",
                "--desc",
                "d",
            ]),
        ),
        (
            "LSE-1",
            s.run(&[
                "set",
                "task-worker+other",
                &a,
                "--name",
                "W3",
                "--desc",
                "d",
            ]),
        ),
        ("GEN-6", s.as_session(&a, &["sweep"])),
        ("GEN-6", s.run(&["whoami"])),
    ];

    for (req, r) in &cases {
        assert_eq!(r.code, 2, "{req}: {}", r.err);
        assert!(
            r.err.contains(&format!("refused {req}")),
            "{req}: {}",
            r.err
        );
        assert!(r.err.contains("Valid:"), "{req}: {}", r.err);
        assert!(
            !r.err.contains("without ROLEKIT_SESSION"),
            "{req} hinted at unsetting ROLEKIT_SESSION: {}",
            r.err
        );
    }

    let db = s.db();
    let refused_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind = 'refused'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        refused_count >= cases.len() as i64,
        "expected at least {} refused events, got {refused_count}",
        cases.len()
    );

    let mut st = db.prepare("SELECT detail_json FROM events").unwrap();
    let details: Vec<String> = st
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    for d in &details {
        assert!(!d.contains(&a), "STO-5: session id leaked in event: {d}");
        assert!(!d.contains(&b), "STO-5: session id leaked in event: {d}");
    }
}

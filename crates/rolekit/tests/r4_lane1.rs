//! Round 4, lane 1 (operator proof and core CLI). Each test drives the `rolekit` binary on a LIVE
//! home (no `--sandbox`) where the finding is about the operator proof: a sandbox home returns Ok
//! before the check. Offline: temp home, `fake` adapter, injected clock.
#![allow(dead_code)]

#[path = "accept/mod_a.rs"]
mod mod_a;

use mod_a::{Sandbox, T0, t0_plus};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Out {
    code: i32,
    out: String,
    err: String,
}

impl Out {
    fn all(&self) -> String {
        format!(
            "exit {}\n--- out\n{}--- err\n{}",
            self.code, self.out, self.err
        )
    }
}

/// A live home: made by `rolekit init`, no sandbox mark, no operator token unless a test makes one.
struct Live {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cfg: tempfile::TempDir,
}

impl Live {
    fn bare() -> Live {
        Live {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
        }
    }
    /// A live home with its store, and no token.
    fn new() -> Live {
        let l = Live::bare();
        let r = l.run(&["init"], &[]);
        assert_eq!(r.code, 0, "{}", r.all());
        l
    }
    fn token(&self) -> PathBuf {
        self.cfg.path().join("rolekit").join("operator-token")
    }
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Out {
        self.run_in(Some(self.home.path()), args, env)
    }
    fn run_in(&self, home: Option<&Path>, args: &[&str], env: &[(&str, &str)]) -> Out {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", T0);
        if let Some(h) = home {
            c.env("ROLEKIT_HOME", h);
        }
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        Out {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home.path().join("rolekit.db")).unwrap()
    }
}

const SID: &str = "agent-session-1";

fn forged_token(dir: &Path) -> PathBuf {
    let p = dir.join("forged");
    std::fs::write(&p, "0".repeat(64)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    p
}

// ---------------------------------------------------------------- F-01 (D8)

#[test]
fn f01_a_forged_token_file_is_no_proof_and_the_real_one_is() {
    let l = Live::new();
    let forged = forged_token(l.user.path());
    let env = [("ROLEKIT_OPERATOR_TOKEN_FILE", forged.to_str().unwrap())];
    for args in [
        vec!["sweep"],
        vec!["rotate", "--role", "pm+x"],
        vec!["approval", "record", "--key", "k", "--origin", "o"],
    ] {
        let r = l.run(&args, &env);
        assert_eq!(r.code, 2, "{args:?}\n{}", r.all());
        assert!(r.err.contains("GEN-6"), "{args:?}\n{}", r.all());
    }
    // The file that `operator init` made is the proof.
    let real = l.user.path().join("real-token");
    let renv = [("ROLEKIT_OPERATOR_TOKEN_FILE", real.to_str().unwrap())];
    let r = l.run(&["operator", "init"], &renv);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(!r.out.contains(&std::fs::read_to_string(&real).unwrap()));
    let r = l.run(&["sweep"], &renv);
    assert_eq!(r.code, 0, "{}", r.all());
}

#[test]
fn f01_the_store_holds_a_hash_and_not_the_token() {
    let l = Live::new();
    let real = l.user.path().join("real-token");
    let renv = [("ROLEKIT_OPERATOR_TOKEN_FILE", real.to_str().unwrap())];
    assert_eq!(l.run(&["operator", "init"], &renv).code, 0);
    let token = std::fs::read_to_string(&real).unwrap();
    let dump = std::fs::read(l.home.path().join("rolekit.db")).unwrap();
    let hay = String::from_utf8_lossy(&dump);
    assert!(!hay.contains(token.trim()), "the token is in the store");
    // A rewritten file of 64 hex (same shape, mode 0600) no longer matches the stored hash.
    std::fs::write(&real, "1".repeat(64)).unwrap();
    let r = l.run(&["sweep"], &renv);
    assert_eq!(r.code, 2, "{}", r.all());
}

// ---------------------------------------------------------------- G-01

#[test]
fn g01_init_sandbox_on_a_live_home_is_refused_and_a_session_cannot_init() {
    let l = Live::new();
    let r = l.run(&["init", "--sandbox"], &[]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(!l.home.path().join(".sandbox").exists());
    let r = l.run(&["init"], &[("ROLEKIT_SESSION", SID)]);
    assert_eq!(r.code, 2, "{}", r.all());
    // A session cannot make a sandbox of a new home either.
    let n = Live::bare();
    let r = n.run(&["init", "--sandbox"], &[("ROLEKIT_SESSION", SID)]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(!n.home.path().join(".sandbox").exists());
}

#[test]
fn g01_init_of_an_existing_live_home_needs_the_proof() {
    let l = Live::new();
    let r = l.run(&["init"], &[]);
    assert_eq!(r.code, 2, "{}", r.all());
}

// ---------------------------------------------------------------- F-05

#[test]
fn f05_a_read_or_a_spawn_with_no_token_and_no_session_is_refused() {
    let l = Live::new();
    for args in [
        vec!["list", "--all", "--json"],
        vec!["spawn", "--role", "task-worker+x"],
        vec!["desk", "view", "--scope", "a"],
        vec!["desk", "advisor", "rule", "r1", "--direction", "tighten"],
        vec!["status"],
        vec!["pool", "list"],
    ] {
        let r = l.run(&args, &[]);
        assert_eq!(r.code, 2, "{args:?}\n{}", r.all());
        assert!(r.err.contains("GEN-6"), "{args:?}\n{}", r.all());
    }
}

#[test]
fn f05_the_closed_list_needs_no_proof() {
    let l = Live::new();
    for args in [vec!["tick"], vec!["doctor"]] {
        let r = l.run(&args, &[]);
        assert_ne!(r.code, 2, "{args:?}\n{}", r.all());
    }
}

#[test]
fn f05_a_session_cannot_run_the_monitor_registration() {
    let s = Sandbox::new();
    let sid = SID;
    for args in [
        vec![
            "monitor",
            "register",
            "m",
            "--scope",
            "a",
            "--interval",
            "60",
            "--late-after",
            "10",
        ],
        vec!["monitor", "require-canary", "m"],
    ] {
        let r = s.as_session(sid, &args);
        assert_eq!(r.code, 2, "{args:?}\n{}", r.all());
        assert!(r.err.contains("GEN-6"), "{args:?}\n{}", r.all());
    }
}

// ---------------------------------------------------------------- G-02

#[test]
fn g02_operator_init_needs_the_home_and_a_token_outside_it() {
    let l = Live::new();
    let r = l.run_in(None, &["operator", "init"], &[]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert!(r.err.contains("GEN-1"), "{}", r.all());
    assert!(!l.token().exists());
    // A home with no store: the token needs the store to hold its hash.
    let n = Live::bare();
    let r = n.run(&["operator", "init"], &[]);
    assert_eq!(r.code, 1, "{}", r.all());
    assert!(!n.token().exists());
}

#[test]
fn g02_a_token_path_inside_the_home_is_refused_through_a_link_and_a_missing_directory() {
    let base = tempfile::tempdir().unwrap();
    let home = base.path().join("home");
    let link = base.path().join("link");
    std::os::unix::fs::symlink(base.path(), &link).unwrap();
    let l = Live::bare();
    let run = |args: &[&str], env: &[(&str, &str)]| l.run_in(Some(&home), args, env);
    assert_eq!(run(&["init"], &[]).code, 0);
    for tok in [
        link.join("home").join("missing").join("token"),
        home.join("missing").join("token"),
        home.join("token"),
    ] {
        let r = run(
            &["operator", "init"],
            &[("ROLEKIT_OPERATOR_TOKEN_FILE", tok.to_str().unwrap())],
        );
        assert_eq!(r.code, 2, "{}\n{}", tok.display(), r.all());
        assert!(!tok.exists(), "{}", tok.display());
        assert!(!home.join("missing").exists(), "{}", tok.display());
    }
}

// ---------------------------------------------------------------- G-03

#[test]
fn g03_list_does_not_hide_an_archived_child_from_the_tick() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let w = s.delegate(&pm, "worker+a");
    s.fake_archive(&w);
    s.ok(&["list"]);
    s.ok(&["resolve", "pm+x"]);
    let r = s.ok(&["tick", "--now", &t0_plus(60)]);
    let rows = s.sql("SELECT * FROM messages WHERE kind = 'stopped-no-report'");
    assert_eq!(rows.len(), 1, "{rows:?}\n{}", r.all());
    assert_eq!(rows[0]["to_role"], "pm+x");
    let alarms: Vec<String> = r
        .lines("ALARM")
        .into_iter()
        .filter(|l| l.contains("vacant"))
        .collect();
    assert_eq!(alarms.len(), 1, "{}", r.all());
    assert!(alarms[0].contains("worker+a"), "{alarms:?}");
}

// ---------------------------------------------------------------- F-04

fn refused_rows(s: &Sandbox) -> i64 {
    rusqlite::Connection::open(s.store())
        .unwrap()
        .query_row(
            "SELECT count(*) FROM events WHERE kind = 'refused'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn f04_each_exit_2_adds_exactly_one_refused_row() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let p = s.file("a.md", "yes");
    // answer on a one-way ask.
    let conn = rusqlite::Connection::open(s.store()).unwrap();
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, door, created_at)
         VALUES ('ask', 'worker+q', 'pm+x', 'default', 1, 'delivered', 'one-way', ?1)",
        [T0],
    )
    .unwrap();
    let ask = conn
        .query_row("SELECT MAX(id) FROM messages", [], |r| r.get::<_, i64>(0))
        .unwrap()
        .to_string();
    drop(conn);
    let before = refused_rows(&s);
    let r = s.as_session(&pm, &["answer", "--id", &ask, "--payload", &p]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(refused_rows(&s) - before, 1, "answer on a one-way ask");
    // rotate by a session.
    let before = refused_rows(&s);
    let r = s.as_session(&pm, &["rotate", "--role", "pm+x"]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(refused_rows(&s) - before, 1, "rotate by a session");
    // outward approve by a session.
    let before = refused_rows(&s);
    let r = s.as_session(
        &pm,
        &["outward", "approve", "--id", "1", "--source-rev", "r"],
    );
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(refused_rows(&s) - before, 1, "outward approve by a session");
    // desk check-turn refusal (a free-text question to the owner).
    let q = s.file("q.txt", "Should we ship?");
    let before = refused_rows(&s);
    let r = s.run(&["desk", "check-turn", "--payload", &q]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(refused_rows(&s) - before, 1, "desk check-turn");
    // A site that wrote its own row still adds exactly 1 (the `retire` of an unknown key).
    let before = refused_rows(&s);
    let r = s.run(&["retire", "pm+nobody"]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(refused_rows(&s) - before, 1, "a site with its own row");
}

// ---------------------------------------------------------------- N-03

#[test]
fn n03_a_command_on_a_home_with_no_store_exits_1_and_makes_no_store() {
    for args in [
        vec!["status"],
        vec!["pool", "list"],
        vec!["rotate", "--role", "pm+x"],
        vec!["pending"],
        vec!["list"],
    ] {
        let l = Live::bare();
        let r = l.run(&args, &[]);
        assert_eq!(r.code, 1, "{args:?}\n{}", r.all());
        assert!(r.err.contains("rolekit init"), "{args:?}\n{}", r.all());
        assert!(!l.home.path().join("rolekit.db").exists(), "{args:?}");
    }
}

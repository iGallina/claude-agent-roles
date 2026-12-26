//! PM ruling (lane B round 3): `spawn` and `delegate` are reserve, run, commit. The wrapper
//! never runs inside the store's write transaction, two spawns of one key cannot both pass, and a
//! crash between reserve and commit leaves a reservation that expires.
mod common;
use common::{Box_, T0};
use rolekit::runner::{Fake, Runner};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const OWNER: &str = "owner-desk";
const OTHER: &str = "task-worker+other";

fn write_exec(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Stand-in `paseo`: lists agents from `agents.json`, accepts `send`, forces `archive`.
fn paseo_bin(dir: &Path) -> String {
    let bin = dir.join("paseo-stand-in");
    write_exec(
        &bin,
        &format!(
            "case \"$1\" in\n\
             --version) echo 0.22.2;;\n\
             ls) cat '{d}/agents.json' 2>/dev/null || echo '[]';;\n\
             send) echo ok;;\n\
             archive) if [ \"$2\" != --force ]; then echo 'AGENT_RUNNING' >&2; exit 1; fi\n\
                      echo \"$3\" >> '{d}/archived.log';;\n\
             inspect) echo '{{\"Status\":\"idle\"}}';;\n\
             *) echo '{{}}';;\n\
             esac\n",
            d = dir.display()
        ),
    );
    bin.to_str().unwrap().to_string()
}

/// Stand-in wrapper that signals `started.flag`, waits up to 8 s for `release.flag` (if `gate`),
/// then records a new agent carrying the `rolekit_session` label and prints its id.
fn wrapper_bin(dir: &Path, name: &str, gate: bool, exit_code: i32) -> String {
    let bin = dir.join(name);
    let wait = if gate {
        format!(
            "touch '{d}/started.flag'\n\
             i=0\n\
             while [ ! -f '{d}/release.flag' ] && [ $i -lt 160 ]; do\n\
               sleep 0.05\n\
               i=$((i+1))\n\
             done\n",
            d = dir.display()
        )
    } else {
        String::new()
    };
    let finish = if exit_code != 0 {
        format!("echo 'wrapper failed' >&2\nexit {exit_code}\n")
    } else {
        format!(
            "sid=''\n\
             for a in \"$@\"; do\n\
               case \"$a\" in rolekit_session=*) sid=\"$a\";; esac\n\
             done\n\
             id=\"agent-$$\"\n\
             printf '[{{\"id\":\"%s\",\"status\":\"running\",\"labels\":[\"%s\"]}}]' \"$id\" \"$sid\" > '{d}/agents.json'\n\
             echo \"$id\"\n",
            d = dir.display()
        )
    };
    write_exec(&bin, &format!("{wait}{finish}"));
    bin.to_str().unwrap().to_string()
}

fn wait_for(path: &Path, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

struct World {
    b: Box_,
    paseo: String,
    owner: String,
    other: String,
    payload: String,
}

fn world(wip_limit: i64) -> World {
    let b = Box_::sandbox();
    let fake = Fake::persisted(b.path()).unwrap();
    let owner = fake.spawn(&[]).unwrap();
    let other = fake.spawn(&[]).unwrap();
    assert_eq!(
        b.run(&["set", OWNER, &owner, "--name", "n", "--desc", "d"])
            .code,
        0
    );
    assert_eq!(
        b.run(&[
            "set", OTHER, &other, "--name", "n", "--desc", "d", "--parent", OWNER
        ])
        .code,
        0
    );
    let limit = wip_limit.to_string();
    let r = b.run(&[
        "pool",
        "upsert",
        "default",
        "--provider",
        "default",
        "--scope",
        "default",
        "--wip-limit",
        &limit,
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
    let payload_path = b.path().join("brief.md");
    fs::write(&payload_path, "do the bounded work").unwrap();
    let paseo = paseo_bin(b.path());
    World {
        b,
        paseo,
        owner,
        other,
        payload: payload_path.to_str().unwrap().to_string(),
    }
}

impl World {
    fn spawn_bg(
        &self,
        now: &str,
        args: &[&str],
        wrapper: &str,
        session: Option<&str>,
    ) -> std::process::Child {
        let wrap_json = serde_json::to_string(&[wrapper]).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("HOME", self.b.user.path())
            .env("XDG_CONFIG_HOME", self.b.cfg.path())
            .env("ROLEKIT_HOME", self.b.home.path())
            .env("ROLEKIT_NOW", now)
            .env("ROLEKIT_RUNNER", "paseo")
            .env("ROLEKIT_PASEO_BIN", &self.paseo)
            .env("ROLEKIT_SPAWN_COMMAND", wrap_json)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(s) = session {
            c.env("ROLEKIT_SESSION", s);
        }
        c.spawn().unwrap()
    }

    fn run_with_wrapper(
        &self,
        now: &str,
        args: &[&str],
        wrapper: &str,
        session: Option<&str>,
    ) -> common::Run {
        let wrap_json = serde_json::to_string(&[wrapper]).unwrap();
        let mut env = vec![
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", self.paseo.as_str()),
            ("ROLEKIT_SPAWN_COMMAND", wrap_json.as_str()),
        ];
        if let Some(s) = session {
            env.push(("ROLEKIT_SESSION", s));
        }
        self.b.run_at(now, args, &env)
    }

    fn active_lease_count(&self, role_key: &str) -> i64 {
        self.b
            .db()
            .query_row(
                "SELECT COUNT(*) FROM leases WHERE role_key = ?1 AND state = 'active'",
                [role_key],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn delegate_message_count(&self, to_role: &str) -> i64 {
        self.b
            .db()
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE kind = 'delegate' AND to_role = ?1",
                [to_role],
                |r| r.get(0),
            )
            .unwrap()
    }
}

#[test]
fn another_session_writes_while_a_slow_spawn_wrapper_runs() {
    let w = world(4);
    let slow = wrapper_bin(w.b.path(), "slow-wrap", true, 0);
    let fast = wrapper_bin(w.b.path(), "fast-wrap", false, 0);

    let child = w.spawn_bg(T0, &["spawn", "--role", "task-worker+slow"], &slow, None);
    assert!(
        wait_for(&w.b.path().join("started.flag"), Duration::from_secs(5)),
        "slow wrapper never started"
    );

    // Another session writes to the store while the wrapper is still running.
    let start = Instant::now();
    let rep = w.b.run_at(
        T0,
        &["report", "--status", "DONE"],
        &[("ROLEKIT_SESSION", w.other.as_str())],
    );
    assert_eq!(rep.code, 0, "other session write failed: {}", rep.err);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "other session waited on write lock: {:?}",
        start.elapsed()
    );

    // A second spawn of the same key is refused while the first is in flight.
    let second = w.run_with_wrapper(T0, &["spawn", "--role", "task-worker+slow"], &fast, None);
    assert_eq!(
        second.code, 2,
        "expected refusal: {}{}",
        second.out, second.err
    );
    assert!(second.err.contains("LSE-1"), "{}", second.err);

    // Release the first wrapper and confirm it commits cleanly.
    fs::write(w.b.path().join("release.flag"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "first spawn failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(w.active_lease_count("task-worker+slow"), 1);
}

#[test]
fn another_session_writes_while_a_slow_delegate_wrapper_runs() {
    let w = world(4);
    let slow = wrapper_bin(w.b.path(), "slow-wrap", true, 0);
    let fast = wrapper_bin(w.b.path(), "fast-wrap", false, 0);

    let child = w.spawn_bg(
        T0,
        &[
            "delegate",
            "--role",
            "task-worker+slow",
            "--payload",
            &w.payload,
        ],
        &slow,
        Some(&w.owner),
    );
    assert!(
        wait_for(&w.b.path().join("started.flag"), Duration::from_secs(5)),
        "slow wrapper never started"
    );

    // Another session writes to the store while the delegate wrapper runs.
    let start = Instant::now();
    let rep = w.b.run_at(
        T0,
        &["report", "--status", "DONE"],
        &[("ROLEKIT_SESSION", w.other.as_str())],
    );
    assert_eq!(rep.code, 0, "other session write failed: {}", rep.err);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "other session waited on write lock: {:?}",
        start.elapsed()
    );

    // A second delegate to the same key is refused while the first is in flight.
    let second = w.run_with_wrapper(
        T0,
        &[
            "delegate",
            "--role",
            "task-worker+slow",
            "--payload",
            &w.payload,
        ],
        &fast,
        Some(&w.owner),
    );
    assert_eq!(
        second.code, 2,
        "expected refusal: {}{}",
        second.out, second.err
    );
    assert!(second.err.contains("LSE-1"), "{}", second.err);

    // Release the first wrapper and confirm the lease and delivered message commit.
    fs::write(w.b.path().join("release.flag"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "first delegate failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(w.active_lease_count("task-worker+slow"), 1);
    assert_eq!(w.delegate_message_count("task-worker+slow"), 1);
}

#[test]
fn a_crash_between_reserve_and_commit_leaves_a_reservation_that_expires() {
    let w = world(4);
    let hang = wrapper_bin(w.b.path(), "hang-wrap", true, 1);
    let fast = wrapper_bin(w.b.path(), "fast-wrap", false, 0);

    // 1. Spawn crashes mid-wrapper.
    let mut child = w.spawn_bg(T0, &["spawn", "--role", "task-worker+crash"], &hang, None);
    assert!(wait_for(
        &w.b.path().join("started.flag"),
        Duration::from_secs(5)
    ));
    child.kill().unwrap();
    let _ = child.wait();
    fs::write(w.b.path().join("release.flag"), "").unwrap();

    // Before expiry: refused by LSE-1.
    let blocked = w.run_with_wrapper(
        &common::at(10),
        &["spawn", "--role", "task-worker+crash"],
        &fast,
        None,
    );
    assert_eq!(blocked.code, 2, "{}{}", blocked.out, blocked.err);
    assert!(blocked.err.contains("LSE-1"), "{}", blocked.err);

    // After expiry: reservation is cleared and the spawn succeeds.
    let after = w.run_with_wrapper(
        &common::at(300),
        &["spawn", "--role", "task-worker+crash"],
        &fast,
        None,
    );
    assert_eq!(after.code, 0, "{}{}", after.out, after.err);
    assert_eq!(w.active_lease_count("task-worker+crash"), 1);

    // 2. Delegate crashes mid-wrapper: no orphan message row, reservation blocks then expires.
    let _ = fs::remove_file(w.b.path().join("started.flag"));
    let _ = fs::remove_file(w.b.path().join("release.flag"));
    let mut del = w.spawn_bg(
        T0,
        &[
            "delegate",
            "--role",
            "task-worker+dcrash",
            "--payload",
            &w.payload,
        ],
        &hang,
        Some(&w.owner),
    );
    assert!(wait_for(
        &w.b.path().join("started.flag"),
        Duration::from_secs(5)
    ));
    del.kill().unwrap();
    let _ = del.wait();
    fs::write(w.b.path().join("release.flag"), "").unwrap();

    assert_eq!(w.delegate_message_count("task-worker+dcrash"), 0);
    let blocked = w.run_with_wrapper(
        &common::at(10),
        &[
            "delegate",
            "--role",
            "task-worker+dcrash",
            "--payload",
            &w.payload,
        ],
        &fast,
        Some(&w.owner),
    );
    assert_eq!(blocked.code, 2, "{}{}", blocked.out, blocked.err);
    assert!(blocked.err.contains("LSE-1"), "{}", blocked.err);

    let after = w.run_with_wrapper(
        &common::at(300),
        &[
            "delegate",
            "--role",
            "task-worker+dcrash",
            "--payload",
            &w.payload,
        ],
        &fast,
        Some(&w.owner),
    );
    assert_eq!(after.code, 0, "{}{}", after.out, after.err);
    assert_eq!(w.active_lease_count("task-worker+dcrash"), 1);
    assert_eq!(w.delegate_message_count("task-worker+dcrash"), 1);
}

#[test]
fn a_pool_wip_limit_counts_an_in_flight_reservation() {
    let w = world(1);
    let slow = wrapper_bin(w.b.path(), "slow-wrap", true, 0);
    let fast = wrapper_bin(w.b.path(), "fast-wrap", false, 0);

    let child = w.spawn_bg(T0, &["spawn", "--role", "task-worker+one"], &slow, None);
    assert!(wait_for(
        &w.b.path().join("started.flag"),
        Duration::from_secs(5)
    ));

    let second = w.run_with_wrapper(T0, &["spawn", "--role", "task-worker+two"], &fast, None);
    assert_eq!(second.code, 2, "{}{}", second.out, second.err);
    assert!(second.err.contains("SPN-6"), "{}", second.err);

    fs::write(w.b.path().join("release.flag"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(w.active_lease_count("task-worker+one"), 1);
    assert_eq!(w.active_lease_count("task-worker+two"), 0);
}

#[test]
fn a_failed_wrapper_releases_its_reservation_at_once() {
    let w = world(4);
    let fail_wrap = wrapper_bin(w.b.path(), "fail-wrap", false, 1);
    let ok_wrap = wrapper_bin(w.b.path(), "ok-wrap", false, 0);

    // Spawn failure frees the reservation at T0.
    let r1 = w.run_with_wrapper(
        T0,
        &["spawn", "--role", "task-worker+retry"],
        &fail_wrap,
        None,
    );
    assert_ne!(r1.code, 0);
    let r2 = w.run_with_wrapper(
        T0,
        &["spawn", "--role", "task-worker+retry"],
        &ok_wrap,
        None,
    );
    assert_eq!(r2.code, 0, "{}{}", r2.out, r2.err);

    // Delegate failure leaves no message row and frees the reservation at T0.
    let d1 = w.run_with_wrapper(
        T0,
        &[
            "delegate",
            "--role",
            "task-worker+dretry",
            "--payload",
            &w.payload,
        ],
        &fail_wrap,
        Some(&w.owner),
    );
    assert_ne!(d1.code, 0);
    assert_eq!(w.delegate_message_count("task-worker+dretry"), 0);
    let d2 = w.run_with_wrapper(
        T0,
        &[
            "delegate",
            "--role",
            "task-worker+dretry",
            "--payload",
            &w.payload,
        ],
        &ok_wrap,
        Some(&w.owner),
    );
    assert_eq!(d2.code, 0, "{}{}", d2.out, d2.err);
    assert_eq!(w.delegate_message_count("task-worker+dretry"), 1);
}

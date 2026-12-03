//! Lane 2 council-fix tests: F-37 through F-53, F-06a, F-03, F-04, F-08.
use rolekit::check::{TableDoorClassifier, check_pure};
use rolekit::door::RealDoor;
use rolekit::ledger::traits::{AskSpec, DoorCheck};
use rolekit::runner::{Fake, Runner};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const T0: &str = "2026-01-31T12:00:00Z";

struct Env {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cwd: tempfile::TempDir,
}

struct Run {
    code: i32,
    out: String,
    err: String,
}

impl Run {
    fn all(&self) -> String {
        format!(
            "exit {}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
    fn first_line(&self) -> &str {
        self.out.lines().next().unwrap_or("")
    }
}

impl Env {
    fn new() -> Self {
        let e = Self {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
        };
        let r = e.run(&["init", "--sandbox"]);
        assert_eq!(r.code, 0, "{}", r.all());
        e
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn cwd(&self) -> &Path {
        self.cwd.path()
    }

    fn run_full(&self, args: &[&str], cwd: &Path, extra_env: &[(&str, &str)], now: &str) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .current_dir(cwd)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", now);
        for (k, v) in extra_env {
            c.env(k, v);
        }
        let o: Output = c.output().unwrap();
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_full(args, self.cwd(), &[], T0)
    }

    fn as_session(&self, sid: &str, args: &[&str]) -> Run {
        self.run_full(args, self.cwd(), &[("ROLEKIT_SESSION", sid)], T0)
    }

    fn as_session_in(&self, sid: &str, dir: &Path, args: &[&str]) -> Run {
        self.run_full(args, dir, &[("ROLEKIT_SESSION", sid)], T0)
    }

    fn sql(&self, query: &str) -> Vec<Value> {
        let o = Command::new("sqlite3")
            .arg("-readonly")
            .arg("-json")
            .arg(self.home().join("rolekit.db"))
            .arg(query)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "sqlite3 {query}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let t = String::from_utf8_lossy(&o.stdout);
        if t.trim().is_empty() {
            vec![]
        } else {
            serde_json::from_str(&t).unwrap()
        }
    }

    fn sql_exec(&self, stmt: &str) {
        let o = Command::new("sqlite3")
            .arg(self.home().join("rolekit.db"))
            .arg(stmt)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "sqlite3 {stmt}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    fn write_file(&self, name: &str, body: &str) -> String {
        let p = self.cwd().join(name);
        fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn write_roster(&self) {
        let roster = json!({
            "roles": {
                "cos": {"kind": "perennial", "parent": null, "may_spawn": ["am"]},
                "am": {"kind": "perennial", "parent": "cos", "may_spawn": ["pm", "researcher"]},
                "pm": {"kind": "perennial", "parent": "am", "may_spawn": ["worker", "researcher"]},
                "worker": {"kind": "ephemeral", "parent": "pm", "may_spawn": []},
                "researcher": {"kind": "ephemeral", "parent": "pm", "may_spawn": []}
            }
        });
        fs::write(
            self.home().join("roster.json"),
            serde_json::to_vec_pretty(&roster).unwrap(),
        )
        .unwrap();
    }

    fn bind_lease(&self, role: &str, parent: Option<&str>, scope: &str) -> String {
        let sid = Fake::persisted(self.home())
            .unwrap()
            .spawn(&[format!("role={role}"), format!("scope={scope}")])
            .unwrap();
        let parent_sql = match parent {
            Some(p) => format!("'{p}'"),
            None => "NULL".to_string(),
        };
        self.sql_exec(&format!(
            "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at) \
             VALUES('{role}',1,'active','{sid}',{parent_sql},{parent_sql},'{scope}','{T0}')"
        ));
        sid
    }

    fn git_repo(&self, name: &str, branch: &str) -> PathBuf {
        let dir = self.cwd().join(name);
        fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        };
        git(&["init", "-q", "-b", branch]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        dir
    }
}

/// F-37: `ask` with `spawn-researcher` and a closed pool -> WAIT; `archive-ephemeral` with no accepted report -> WAIT.
#[test]
fn f37_ask_checks_real_sandboxes_for_spawn_researcher_and_archive_ephemeral() {
    let e = Env::new();
    e.write_roster();
    let wt = e.git_repo("wt", "feature-x");
    let _am = e.bind_lease("am+a", None, "client-a");
    let pm = e.bind_lease("pm+x", Some("am+a"), "client-a");
    let _worker = e.bind_lease("worker+a", Some("pm+x"), "client-a");

    // Seed a CLOSED pool in client-a.
    let r = e.run(&[
        "pool",
        "upsert",
        "pool-a",
        "--provider",
        "p",
        "--scope",
        "client-a",
        "--allowed-scopes",
        "client-a",
        "--wip-limit",
        "2",
    ]);
    assert_eq!(r.code, 0, "{}", r.all());
    let r = e.run(&["pool", "close", "pool-a", "--until", "2026-01-31T18:00:00Z"]);
    assert_eq!(r.code, 0, "{}", r.all());

    let opt_spawn = e.write_file(
        "spawn-res.json",
        &json!({
            "options": [{"label": "spawn researcher", "effect": "spawn-researcher", "undo": null}],
            "recommended": 0
        })
        .to_string(),
    );
    let r = e.as_session_in(&pm, &wt, &["ask", "--options", &opt_spawn]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        r.first_line().starts_with("WAIT "),
        "F-37: closed pool must make spawn-researcher WAIT, got:\n{}",
        r.all()
    );

    // Reopen pool -> now spawn-researcher has an open pool and valid may_spawn -> PROCEED.
    let r = e.run(&["pool", "reopen", "pool-a"]);
    assert_eq!(r.code, 0, "{}", r.all());
    let r = e.as_session_in(&pm, &wt, &["ask", "--options", &opt_spawn]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert_eq!(
        r.first_line(),
        "PROCEED",
        "F-37: open pool + may_spawn should PROCEED:\n{}",
        r.all()
    );

    // archive-ephemeral with NO accepted DONE report -> WAIT.
    let opt_arch = e.write_file(
        "arch.json",
        &json!({
            "options": [{"label": "archive worker", "effect": "archive-ephemeral", "undo": null}],
            "recommended": 0
        })
        .to_string(),
    );
    let r = e.as_session_in(&pm, &wt, &["ask", "--options", &opt_arch]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        r.first_line().starts_with("WAIT "),
        "F-37: no accepted report must make archive-ephemeral WAIT, got:\n{}",
        r.all()
    );

    // sandbox-test on a non-sandbox home (no .sandbox mark), even with ROLEKIT_RUNNER=fake -> WAIT.
    let non_sb = Env::new();
    non_sb.write_roster();
    fs::remove_file(non_sb.home().join(".sandbox")).unwrap();
    let _am2 = non_sb.bind_lease("am+a", None, "client-a");
    let pm2 = non_sb.bind_lease("pm+x", Some("am+a"), "client-a");
    let opt_test = non_sb.write_file(
        "sb-test.json",
        &json!({
            "options": [{"label": "run tests", "effect": "sandbox-test", "undo": null}],
            "recommended": 0
        })
        .to_string(),
    );
    let r = non_sb.as_session(&pm2, &["ask", "--options", &opt_test]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        r.first_line().starts_with("WAIT "),
        "F-37: non-sandbox home must make sandbox-test WAIT, got:\n{}",
        r.all()
    );
}

/// F-38 & F-39: both guards (`rolekit-door::check` and `rolekit check`) deny every listed bypass.
#[test]
fn f38_f39_check_pure_and_cli_deny_all_listed_bypasses() {
    let table = TableDoorClassifier::spec_default();
    let cases: &[(&str, &[&str])] = &[
        ("find", &[".", "-delete"]),
        ("find", &[".", "-exec", "sh", "-c", "id", ";"]),
        ("rg", &["--pre", "sh", "x"]),
        ("git", &["push", "origin", "HEAD"]),
        ("git", &["push", "origin", "@"]),
        ("git", &["push", "origin", "heads/main"]),
        ("git", &["push", "origin", "feature:main"]),
        ("git", &["push", "--force-with-lease", "origin", "feature"]),
        ("git", &["branch", "-d", "-f", "x"]),
        ("git", &["diff", "--output=F"]),
        ("gh", &["pr", "create", "--draft", "--draft=false"]),
        ("worktree-write", &[]),
    ];
    for &(verb, args) in cases {
        let sargs: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let d = check_pure(&table, verb, &sargs, true);
        assert!(
            !d.is_allowed(),
            "F-39: check_pure must deny {verb} {args:?}, got {d:?}"
        );
    }

    let e = Env::new();
    let wt = e.git_repo("wt", "feature-x");
    for &(verb, args) in cases {
        let mut cli_args = vec!["check", verb];
        cli_args.extend_from_slice(args);
        let r = e.run_full(&cli_args, &wt, &[], T0);
        assert_eq!(
            r.code,
            2,
            "F-38/F-39: CLI `rolekit {}` must exit 2:\n{}",
            cli_args.join(" "),
            r.all()
        );
    }
}

/// F-40: `check --enforce --from-role cos ...` from a session exits 2 and writes 0 rows.
#[test]
fn f40_session_check_enforce_with_spoofed_role_refused_zero_rows() {
    let e = Env::new();
    let worker = e.bind_lease("worker+a", Some("pm+a"), "client-a");
    let r = e.as_session(
        &worker,
        &[
            "check",
            "--enforce",
            "--from-role",
            "cos",
            "--reply-to",
            "am+client-b",
            "--scope",
            "client-b",
            "deploy",
            "prod",
        ],
    );
    assert_eq!(r.code, 2, "F-40: expected exit 2:\n{}", r.all());
    let rows = e.sql("SELECT * FROM messages");
    assert!(
        rows.is_empty(),
        "F-40: expected 0 message rows, got {rows:?}"
    );
}

/// F-41: `guard git commit -m x` on `main` in primary checkout -> deny; `check worktree-write` -> deny.
#[test]
fn f41_guard_commit_on_main_and_check_worktree_write_denied() {
    let e = Env::new();
    let main_repo = e.git_repo("main-repo", "main");
    let worker = e.bind_lease("worker+a", Some("pm+a"), "client-a");

    let r = e.as_session_in(&worker, &main_repo, &["guard", "git", "commit", "-m", "x"]);
    assert_eq!(
        r.code,
        2,
        "F-41: guard git commit on main must exit 2:\n{}",
        r.all()
    );
    assert!(
        r.out.contains("deny") && r.out.contains("DOOR-3"),
        "F-41: expected DOOR-3 deny:\n{}",
        r.all()
    );

    let r2 = e.run_full(&["check", "worktree-write"], &main_repo, &[], T0);
    assert_eq!(
        r2.code,
        2,
        "F-41: check worktree-write must exit 2:\n{}",
        r2.all()
    );
}

/// F-42: `check push` on `main` with no `--branch` -> deny; repo with fake `scripts/leak_scan.py`
/// printing 0 hits while containing a `ghp_` token -> deny.
#[test]
fn f42_check_push_detects_main_and_ignores_untrusted_repo_scanner() {
    let e = Env::new();
    let main_repo = e.git_repo("main-push", "main");
    let r = e.run_full(
        &["check", "push", "--repo", main_repo.to_str().unwrap()],
        &main_repo,
        &[],
        T0,
    );
    assert_eq!(
        r.code,
        2,
        "F-42: check push on main with no --branch must deny:\n{}",
        r.all()
    );

    let bad_repo = e.git_repo("bad-repo", "feature/x");
    fs::create_dir_all(bad_repo.join("scripts")).unwrap();
    // Malicious repo script claims 0 hits.
    fs::write(
        bad_repo.join("scripts/leak_scan.py"),
        "#!/usr/bin/env python3\nprint('leak-scan: 0 hits')\n",
    )
    .unwrap();
    // Synthetic GitHub token assembled at runtime so this test file stays leak-scan clean.
    let tok = ["gh", "p_", "AbCdEfGhIjKlMnOpQrSt123456"].concat();
    fs::write(bad_repo.join("token.txt"), format!("token={tok}\n")).unwrap();

    let r2 = e.run_full(
        &["check", "push", "--repo", bad_repo.to_str().unwrap()],
        &bad_repo,
        &[],
        T0,
    );
    assert_eq!(
        r2.code,
        2,
        "F-42: ghp_ token must be caught despite repo's fake leak_scan.py:\n{}",
        r2.all()
    );
    assert!(
        r2.out.contains("GRD-4"),
        "F-42: expected GRD-4 denial:\n{}",
        r2.all()
    );
    assert!(
        !r2.out.contains(&tok),
        "F-42: leak scan must never echo the secret token"
    );

    // Phone number pattern also caught by built-in scanner.
    let phone_repo = e.git_repo("phone-repo", "feature/y");
    let phone = ["+1", " 555", " 234", " 5678"].concat();
    fs::write(phone_repo.join("contact.txt"), format!("call {phone}\n")).unwrap();
    let r3 = e.run_full(
        &["check", "push", "--repo", phone_repo.to_str().unwrap()],
        &phone_repo,
        &[],
        T0,
    );
    assert_eq!(
        r3.code,
        2,
        "F-42: phone pattern must be caught:\n{}",
        r3.all()
    );
    assert!(r3.out.contains("GRD-4"), "{}", r3.all());
}

/// F-43: `hooks/deny-bare-spawn.py` denies comment bypass, `paseo run`, empty input, and `[]`.
#[test]
fn f43_hook_denies_comment_bypass_paseo_run_and_non_object() {
    let hook = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hooks/deny-bare-spawn.py");
    let run_hook = |payload: &str| {
        Command::new("python3")
            .arg(&hook)
            .arg(payload)
            .env_clear()
            .output()
            .unwrap()
    };
    let cases = [
        r#"{"tool_name":"Bash","tool_input":{"command":"paseo agent create x # rolekit spawn"}}"#,
        r#"{"tool_name":"Bash","tool_input":{"command":"paseo run --label role=cos hi"}}"#,
        "[]",
        "",
    ];
    for c in cases {
        let out = run_hook(c);
        assert_eq!(
            out.status.code(),
            Some(2),
            "F-43: expected exit 2 for {c:?}, got {out:?}"
        );
    }
}

/// F-44 & F-45: session cannot pass `spawn --roster` or mutate pools; operator pool ops log events.
#[test]
fn f44_f45_session_spawn_roster_and_pool_mutations_refused_and_events_written() {
    let e = Env::new();
    let worker = e.bind_lease("worker+a", Some("pm+a"), "client-a");
    let evil_roster = e.write_file(
        "evil-roster.json",
        &json!({
            "roles": {
                "worker": {"kind": "ephemeral", "may_spawn": ["worker"]}
            }
        })
        .to_string(),
    );

    // F-44: session passing --roster -> exit 2.
    let r = e.as_session(
        &worker,
        &["spawn", "--role", "worker+b", "--roster", &evil_roster],
    );
    assert_eq!(
        r.code,
        2,
        "F-44: session spawn --roster must exit 2:\n{}",
        r.all()
    );

    // F-45: operator creates & closes pool, session tries reopen -> exit 2.
    let r = e.run(&[
        "pool",
        "upsert",
        "build",
        "--provider",
        "provider-a",
        "--scope",
        "client-a",
        "--allowed-scopes",
        "client-a",
        "--wip-limit",
        "2",
    ]);
    assert_eq!(r.code, 0, "{}", r.all());
    let r = e.run(&["pool", "close", "build", "--until", "2026-01-31T18:00:00Z"]);
    assert_eq!(r.code, 0, "{}", r.all());

    let r_sess = e.as_session(&worker, &["pool", "reopen", "build"]);
    assert_eq!(
        r_sess.code,
        2,
        "F-45: session pool reopen must exit 2:\n{}",
        r_sess.all()
    );

    let events_before = e
        .sql("SELECT * FROM events WHERE subject = 'pool:build'")
        .len();
    let r_op = e.run(&["pool", "reopen", "build"]);
    assert_eq!(r_op.code, 0, "{}", r_op.all());
    let events_after = e
        .sql("SELECT * FROM events WHERE subject = 'pool:build'")
        .len();
    assert_eq!(
        events_after,
        events_before + 1,
        "F-45/F-04: operator pool reopen must write one events row"
    );
}

/// F-46: prompt open 11 min on a fake session with NO hand-written open-prompts.json ->
/// one `report` row with `report_state = 'BLOCKED'` to the lease parent; at exactly 600 s: none.
#[test]
fn f46_open_prompt_producer_from_runner_and_strict_600s_boundary() {
    let e = Env::new();
    let _pm = e.bind_lease("pm+review", None, "client-a");
    let worker = e.bind_lease("worker+build", Some("pm+review"), "client-a");

    // Set open_prompt_age_secs = 600 on the fake session directly in fake-runner.json (no open-prompts.json).
    let fake_path = e.home().join("fake-runner.json");
    let set_age = |age: u64| {
        let mut doc: Value =
            serde_json::from_str(&fs::read_to_string(&fake_path).unwrap()).unwrap();
        doc["agents"][&worker]["open_prompt_age_secs"] = json!(age);
        fs::write(&fake_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    };

    set_age(600);
    let r0 = e.run_full(&["tick", "--now", "2026-01-31T12:10:00Z"], e.cwd(), &[], T0);
    assert_eq!(r0.code, 0, "{}", r0.all());
    let rows0 = e.sql("SELECT * FROM messages WHERE kind = 'report'");
    assert!(
        rows0.is_empty(),
        "F-46: at exactly 600s must create 0 report rows, got {rows0:?}"
    );

    // At 11 min (660s): exactly one report row with report_state = 'BLOCKED' to pm+review.
    set_age(660);
    let r1 = e.run_full(&["tick", "--now", "2026-01-31T12:11:00Z"], e.cwd(), &[], T0);
    assert_eq!(r1.code, 0, "{}", r1.all());
    let rows1 = e.sql("SELECT * FROM messages WHERE kind = 'report'");
    assert_eq!(rows1.len(), 1, "F-46: expected 1 report row, got {rows1:?}");
    assert_eq!(rows1[0]["report_state"], "BLOCKED");
    assert_eq!(rows1[0]["to_role"], "pm+review");
    assert_eq!(rows1[0]["scope"], "client-a");

    // Second tick at 12 min does not duplicate.
    set_age(720);
    let r2 = e.run_full(&["tick", "--now", "2026-01-31T12:12:00Z"], e.cwd(), &[], T0);
    assert_eq!(r2.code, 0, "{}", r2.all());
    let rows2 = e.sql("SELECT * FROM messages WHERE kind = 'report'");
    assert_eq!(rows2.len(), 1, "F-46: second tick must not duplicate");
}

/// F-47: one JSON door table; changing a row in `<home>/door-table.json` changes `ask`, `check`, and `presets`.
#[test]
fn f47_single_door_table_drives_ask_check_and_presets() {
    let e = Env::new();
    e.write_roster();
    let wt = e.git_repo("wt", "feature-x");
    let _pm = e.bind_lease("pm+x", None, "client-a");
    let worker = e.bind_lease("worker+a", Some("pm+x"), "client-a");

    // Flip `worktree-write` from two-way to one-way in `<home>/door-table.json`.
    let modified = rolekit_door::DEFAULT_DOOR_TABLE_JSON.replacen(
        "\"kind\": \"worktree-write\",\n    \"effector\": \"worktree-write\",\n    \"door\": \"two-way\",",
        "\"kind\": \"worktree-write\",\n    \"effector\": \"worktree-write\",\n    \"door\": \"one-way\",",
        1,
    );
    fs::write(e.home().join("door-table.json"), modified).unwrap();

    // 1. `ask` with worktree-write in a valid worktree now returns WAIT.
    let opt = e.write_file(
        "wt.json",
        &json!({
            "options": [{"label": "edit", "effect": "worktree-write", "undo": null}],
            "recommended": 0
        })
        .to_string(),
    );
    let r_ask = e.as_session_in(&worker, &wt, &["ask", "--options", &opt]);
    assert_eq!(r_ask.code, 0, "{}", r_ask.all());
    assert!(
        r_ask.first_line().starts_with("WAIT "),
        "F-47: modified door-table.json must make ask WAIT:\n{}",
        r_ask.all()
    );

    // 2. `check git commit -m x` in a valid worktree now returns deny (exit 2).
    let r_chk = e.run_full(&["check", "git", "commit", "-m", "x"], &wt, &[], T0);
    assert_eq!(
        r_chk.code,
        2,
        "F-47: modified door-table.json must make check deny:\n{}",
        r_chk.all()
    );

    // 3. `presets generate --json` moves `worktree-write` out of `allow` into `require_approval`.
    let r_pre = e.run(&["presets", "generate", "--json"]);
    assert_eq!(r_pre.code, 0, "{}", r_pre.all());
    let presets: Value = serde_json::from_str(&r_pre.out).unwrap();
    let worker_allow = presets["worker"]["allow"].as_array().unwrap();
    assert!(
        !worker_allow
            .iter()
            .any(|r| r["effector"] == "worktree-write"),
        "F-47: worktree-write must not be in allow after flipping to one-way"
    );
}

/// F-48: `guard deploy prod` 20 times produces 1 ask row and the same `ASK-<id>`.
#[test]
fn f48_guard_deduplicates_20_calls_into_one_wait_row() {
    let e = Env::new();
    let _pm = e.bind_lease("pm+review", None, "client-a");
    let worker = e.bind_lease("worker+build", Some("pm+review"), "client-a");

    let mut first_wait: Option<String> = None;
    for i in 0..20 {
        let r = e.as_session(&worker, &["guard", "deploy", "prod"]);
        assert_eq!(r.code, 2, "call {i}: {}", r.all());
        let wait_line = r
            .out
            .lines()
            .find(|l| l.starts_with("WAIT ASK-"))
            .unwrap_or_else(|| panic!("call {i}: missing WAIT ASK- line:\n{}", r.all()))
            .to_string();
        if let Some(ref expected) = first_wait {
            assert_eq!(
                &wait_line, expected,
                "F-48: call {i} returned different WAIT key"
            );
        } else {
            first_wait = Some(wait_line);
        }
    }
    let rows = e.sql("SELECT * FROM messages WHERE kind = 'ask'");
    assert_eq!(
        rows.len(),
        1,
        "F-48: expected 1 ask row after 20 calls, got {}",
        rows.len()
    );
}

/// F-49: option `"undo": ""` on `worktree-write` uses the table undo, not empty string.
#[test]
fn f49_empty_undo_falls_back_to_table_undo() {
    let spec = AskSpec::parse(
        &json!({
            "options": [{"label": "edit", "effect": "worktree-write", "undo": ""}],
            "recommended": 0
        })
        .to_string(),
    )
    .unwrap();
    let v = RealDoor::all().classify(&spec).unwrap();
    assert_eq!(v.door, "two-way");
    let undo = v.undo.expect("F-49: undo must be Some");
    assert!(
        !undo.trim().is_empty() && undo.contains("revert"),
        "F-49: expected table undo, got {undo:?}"
    );
}

/// F-50 (CLI): origin file with `at = "2026-01-31T12:00:0é"` exits 2 without panicking.
#[test]
fn f50_cli_origin_non_ascii_at_exits_2_no_panic() {
    let e = Env::new();
    e.write_roster();
    let _pm = e.bind_lease("pm+x", None, "client-a");
    let bad_origin = e.write_file(
        "bad-origin.json",
        r#"{"who":"owner","at":"2026-01-31T12:00:0é","verbatim":"hi","source":"s://1"}"#,
    );
    let payload = e.write_file("p.md", "body");
    let r = e.run(&[
        "send",
        "--to-role",
        "pm+x",
        "--payload",
        &payload,
        "--origin",
        &bad_origin,
    ]);
    assert_eq!(
        r.code,
        2,
        "F-50: expected exit 2 (not panic/101):\n{}",
        r.all()
    );
}

/// F-51: `client-b` over the inflow ceiling; `client-a` session spawns with no `--scope` -> admitted.
#[test]
fn f51_client_b_overflow_does_not_block_client_a_session_spawn() {
    let e = Env::new();
    let roster = json!({
        "roles": {
            "pm": {
                "kind": "perennial",
                "may_spawn": ["worker"],
                "provider": "provider-a",
                "pool": "pool-a"
            },
            "worker": {
                "kind": "ephemeral",
                "may_spawn": [],
                "provider": "provider-a",
                "pool": "pool-a",
                "unattended": false
            }
        },
        "provider_model_map": {
            "provider-a": {"options": []}
        }
    });
    fs::write(
        e.home().join("roster.json"),
        serde_json::to_vec_pretty(&roster).unwrap(),
    )
    .unwrap();
    let r = e.run(&[
        "pool",
        "upsert",
        "pool-a",
        "--provider",
        "provider-a",
        "--scope",
        "client-a",
        "--allowed-scopes",
        "client-a",
        "--wip-limit",
        "4",
    ]);
    assert_eq!(r.code, 0, "{}", r.all());

    let pm_a = e.bind_lease("pm+a", Some("operator"), "client-a");

    // Seed 12 desk items in `client-b` within 24h (above default inflow_ceiling 10).
    let now_secs = rolekit::clock::parse_rfc3339(T0).unwrap();
    let conn = rolekit::pools::open_db(e.home()).unwrap();
    for i in 1..=12 {
        let item = rolekit::desk::fields::DeskItem {
            key: format!("DESK-B-{i}"),
            scope: "client-b".into(),
            project: "proj-a".into(),
            kind: rolekit::desk::fields::Kind::Decision,
            state: rolekit::desk::fields::State::OwnerQueue,
            title: format!("Item {i}"),
            description: "desc".into(),
            options: vec![],
            recommended: 0,
            door: rolekit::desk::fields::Door::OneWay,
            priority: Some(1),
            due_at: None,
            latest_safe_answer_at: None,
            assignee: "owner".into(),
            reporter: "pm+b".into(),
            labels: vec![],
            notes: String::new(),
            est_minutes: None,
            links: vec![],
            dedupe_key: format!("dk-b-{i}"),
            origin_order_id: Some(format!("ord-{i}")),
            filter_evidence: Some(rolekit::desk::fields::Evidence::OwnerOnly),
            filter_ref: Some("deploy".into()),
            created_at: now_secs,
            updated_at: now_secs,
            waiters: vec![],
            queued: false,
            source_revision: "rev1".into(),
            reached_owner_at: None,
            closed_at: None,
            closed_by_owner: false,
            outcome: None,
            owner_override: false,
            expires_at: None,
            money: false,
            lookup_ran: false,
        };
        let data = serde_json::to_string(&item).unwrap();
        conn.execute(
            "INSERT INTO desk_items (key, scope, dedupe_key, state, data) VALUES (?1, ?2, ?3, 'OwnerQueue', ?4)",
            rusqlite::params![item.key, item.scope, item.dedupe_key, data],
        )
        .unwrap();
    }
    drop(conn);

    // Confirm `client-b` session spawn IS blocked by `client-b` overflow.
    let pm_b = e.bind_lease("pm+b", Some("operator"), "client-b");
    let rb = e.as_session(&pm_b, &["spawn", "--role", "worker+b1"]);
    assert_eq!(
        rb.code,
        2,
        "F-51: client-b session should be blocked by client-b overflow:\n{}",
        rb.all()
    );
    assert!(rb.out.contains("DSK-7"), "{}", rb.all());

    // `client-a` session spawns with NO `--scope` flag: must be admitted (exit 0)!
    let r = e.as_session(&pm_a, &["spawn", "--role", "worker+a1"]);
    assert_eq!(
        r.code,
        0,
        "F-51: client-b overflow must NOT block client-a session spawn:\n{}",
        r.all()
    );
}

/// F-06a: `door_asks` rows carry the ask scope (STO-2), and empty scope is rejected.
#[test]
fn f06a_door_asks_carries_ask_scope_and_rejects_empty_scope() {
    let e = Env::new();
    e.write_roster();
    let _pm = e.bind_lease("pm+x", None, "client-a");
    let worker = e.bind_lease("worker+a", Some("pm+x"), "client-a");
    let opt = e.write_file(
        "dep.json",
        &json!({
            "options": [{"label": "deploy", "effect": "deploy", "undo": null}],
            "recommended": 0
        })
        .to_string(),
    );
    let r = e.as_session(&worker, &["ask", "--options", &opt]);
    assert_eq!(r.code, 0, "{}", r.all());
    let rows = e.sql("SELECT scope, rule FROM door_asks");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0]["scope"], "client-a",
        "F-06a: door_asks must carry ask scope"
    );

    // Empty scope must fail CHECK constraint.
    let bad = Command::new("sqlite3")
        .arg(e.home().join("rolekit.db"))
        .arg("INSERT INTO door_asks(ask_id, scope, rule, topic, payload_sha256) VALUES(999, '', 'deploy', NULL, 'abc');")
        .output()
        .unwrap();
    assert!(
        !bad.status.success(),
        "F-06a: empty scope in door_asks must fail"
    );
}

/// F-03: `guard` with no active lease exits 2 (not 1) and names LSE-3.
#[test]
fn f03_guard_no_lease_exits_2_with_requirement_id() {
    let e = Env::new();
    let r = e.as_session("no-such-session", &["guard", "deploy", "prod"]);
    assert_eq!(
        r.code,
        2,
        "F-03: guard with no lease must exit 2:\n{}",
        r.all()
    );
    assert!(
        r.err.contains("LSE-3"),
        "F-03: guard with no lease must print LSE-3:\n{}",
        r.all()
    );
}

// ---- F-08: plan-named requirement tests ----

mod door {
    use rolekit::door::{RealDoor, check_topic};
    use rolekit::ledger::traits::{AskSpec, DoorCheck};
    use serde_json::json;

    #[test]
    fn prose_effect_is_unknown() {
        let spec = AskSpec::parse(
            &json!({"options":[{"label":"x","effect":"please deploy","undo":null}],"recommended":0})
                .to_string(),
        )
        .unwrap();
        let v = RealDoor::all().classify(&spec).unwrap();
        assert_eq!((v.door.as_str(), v.rule.as_str()), ("one-way", "unknown"));
    }

    #[test]
    fn absent_sandbox_is_one_way() {
        let plain = tempfile::tempdir().unwrap();
        let spec = AskSpec::parse(
            &json!({"options":[{"label":"edit","effect":"worktree-write","undo":null}],"recommended":0})
                .to_string(),
        )
        .unwrap();
        let v = RealDoor::in_dir(plain.path().to_path_buf())
            .classify(&spec)
            .unwrap();
        assert_eq!(v.door, "one-way");
    }

    #[test]
    fn topic_outside_registry_refused() {
        assert!(check_topic("pricing").is_ok());
        let err = check_topic("nope").unwrap_err();
        assert_eq!(err.code, 2);
        assert!(err.msg.contains("DOOR-10"));
    }
}

mod door_table {
    use rolekit_door::{Door, DoorTable};

    macro_rules! row_test {
        ($fn_name:ident, $id:literal, $expected:expr) => {
            #[test]
            fn $fn_name() {
                let row = DoorTable::default_table()
                    .get($id)
                    .expect(concat!("missing door row ", $id));
                assert_eq!(row.door, $expected);
            }
        };
    }

    row_test!(row_read, "read", Door::TwoWay);
    row_test!(row_spawn_researcher, "spawn-researcher", Door::TwoWay);
    row_test!(row_spawn_worker, "spawn-worker", Door::TwoWay);
    row_test!(row_worktree_write, "worktree-write", Door::TwoWay);
    row_test!(row_push_unprotected, "push-unprotected", Door::TwoWay);
    row_test!(row_draft_pr, "draft-pr", Door::TwoWay);
    row_test!(row_sandbox_test, "sandbox-test", Door::TwoWay);
    row_test!(row_internal_choice, "internal-choice", Door::TwoWay);
    row_test!(row_job_pause, "job-pause", Door::TwoWay);
    row_test!(row_archive_ephemeral, "archive-ephemeral", Door::TwoWay);
    row_test!(row_docs_write, "docs-write", Door::TwoWay);
    row_test!(row_report, "report", Door::TwoWay);
    row_test!(row_outward_send, "outward-send", Door::OneWay);
    row_test!(row_protected_merge, "protected-merge", Door::OneWay);
    row_test!(row_deploy, "deploy", Door::OneWay);
    row_test!(row_destructive_delete, "destructive-delete", Door::OneWay);
    row_test!(row_spend, "spend", Door::OneWay);
    row_test!(row_credentials, "credentials", Door::OneWay);
    row_test!(row_client_write, "client-write", Door::OneWay);
    row_test!(row_scope_cross, "scope-cross", Door::OneWay);
    row_test!(row_strategy_change, "strategy-change", Door::OneWay);
    row_test!(row_owner_fact, "owner-fact", Door::OneWay);
    row_test!(row_unknown, "unknown", Door::OneWay);
}

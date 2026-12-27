//! Lane 5 regression tests (F-66 to F-78, F-109, F-08).
//! Each test maps to a finding of the lane 5 fix round (adapters, runner, doctor).
use rolekit::adapters::cli::{self, CliAdapter};
use rolekit::adapters::paseo::{
    self, Daemon, LeaseRef, LeaseState, PaseoAdapter, Replay, ShellDaemon,
};
use rolekit::adapters::{
    Adapter, Capabilities, FakeAdapter, Inspected, Level, Listed, Obs, SpawnSpec, Verb, conformance,
};
use rolekit::error::Res;
use rolekit::runner::{Agent, Fake, Runner, fake_id};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rolekit")
}

fn run_cli(
    home: &Path,
    user: &Path,
    extra_env: &[(&str, &str)],
    args: &[&str],
) -> (i32, String, String) {
    let mut cmd = Command::new(bin());
    cmd.args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", user)
        .env("ROLEKIT_HOME", home)
        .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let o = cmd.output().expect("spawn rolekit");
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into(),
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

fn init_sandbox(home: &Path, user: &Path) {
    let (code, out, err) = run_cli(home, user, &[], &["init", "--sandbox"]);
    assert_eq!(code, 0, "init --sandbox failed:\n{out}\n{err}");
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).expect("write script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

fn wait_for_file(path: &Path, timeout: Duration) -> Option<String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(s) = fs::read_to_string(path)
            && !s.is_empty()
        {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    None
}

// F-66: ROLEKIT_RUNNER=cli rolekit spawn --role worker+x starts a live child with ROLEKIT_SESSION and a lease.
#[test]
fn f66_cli_runner_spawn_creates_live_child_with_rolekit_session_and_lease() {
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    init_sandbox(home.path(), user.path());

    let seen = home.path().join("child-session.txt");
    let script_path = home.path().join("child.sh");
    write_exec(
        &script_path,
        &format!(
            "#!/bin/sh\nprintf %s \"$ROLEKIT_SESSION\" > \"{}\"\nsleep 30\n",
            seen.display()
        ),
    );
    let cli_cmd = script_path.display().to_string();

    // Seed an open pool for the solo roster's provider (`default`).
    let conn = rolekit::db::open(home.path()).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    conn.execute(
        "INSERT INTO pools (name, provider, account, scope, allowed_scopes, wip_limit, active_wip, updated_at)
         VALUES ('default', 'default', 'acct-1', 'default', '[\"default\"]', 4, 0, '2026-01-31T12:00:00Z')",
        [],
    )
    .unwrap();
    drop(conn);

    let (code, out, err) = run_cli(
        home.path(),
        user.path(),
        &[("ROLEKIT_RUNNER", "cli"), ("ROLEKIT_CLI_CMD", &cli_cmd)],
        &["spawn", "--role", "task-worker+x"],
    );
    assert_eq!(code, 0, "F-66: spawn with cli runner failed:\n{out}\n{err}");

    let child_sid = wait_for_file(&seen, Duration::from_secs(3))
        .expect("F-66: spawned child never wrote ROLEKIT_SESSION");
    assert!(
        rolekit::key::is_agent_id(&child_sid),
        "F-66: ROLEKIT_SESSION is not a session id: {child_sid:?}"
    );

    // Lease exists in SQLite for worker+x holding child_sid.
    let conn = rolekit::db::open(home.path()).unwrap();
    let holder: String = conn
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key = 'task-worker+x' AND state = 'active'",
            [],
            |r| r.get(0),
        )
        .expect("F-66: active lease for task-worker+x must exist");
    assert_eq!(holder, child_sid);

    // Clean up child via archive so no background process lingers.
    let (acode, aout, aerr) = run_cli(
        home.path(),
        user.path(),
        &[("ROLEKIT_RUNNER", "cli"), ("ROLEKIT_CLI_CMD", &cli_cmd)],
        &["archive", "--role", "task-worker+x"],
    );
    assert_eq!(acode, 0, "cleanup archive failed:\n{aout}\n{aerr}");
}

// F-67: Contract test on recorded paseo 0.18.2 output: argv has --env ROLEKIT_SESSION=, options, preset,
// --no-wait (no -d), ls -g, and inspect returns context, turn health, and prompt age.
#[test]
fn f67_paseo_shell_daemon_contract_argv_and_inspect() {
    let dir = tempfile::tempdir().unwrap();
    let argv_log = dir.path().join("argv.log");
    let ls_log = dir.path().join("ls.log");
    let prompt_file = dir.path().join("brief.md");
    fs::write(&prompt_file, "work on task").unwrap();

    let fake_paseo = dir.path().join("paseo");
    let sid = fake_id(42);
    write_exec(
        &fake_paseo,
        &format!(
            r#"#!/bin/sh
case "$1" in
  --version)
    echo "0.18.2"
    ;;
  run)
    for a in "$@"; do
      printf '%s\n' "$a" >> "{argv}"
    done
    echo "{sid}"
    ;;
  ls)
    printf '%s\n' "$*" >> "{ls}"
    printf '[{{"id":"{sid}","labels":{{"role":"task-worker+x","spawned_by_role":"pm+a","scope":"alpha"}}}}]\n'
    ;;
  inspect)
    printf '{{"id":"{sid}","status":"idle","context_size":42000,"turn_healthy":false,"open_prompt_age_secs":720,"labels":{{"role":"task-worker+x","spawned_by_role":"pm+a","scope":"alpha"}}}}\n'
    ;;
  *)
    echo "unexpected subcommand: $*" >&2
    exit 1
    ;;
esac
"#,
            argv = argv_log.display(),
            ls = ls_log.display(),
            sid = sid,
        ),
    );

    let daemon = ShellDaemon::new(fake_paseo.to_str().unwrap());
    let adapter = PaseoAdapter::new(daemon, BTreeMap::new()).expect("0.18.2 accepted");

    let mut options = BTreeMap::new();
    options.insert("thinking".to_string(), "high".to_string());
    options.insert("cwd".to_string(), "/tmp/work".to_string());
    let spec = SpawnSpec {
        role: "task-worker+x".into(),
        provider: "claude".into(),
        model: "sonnet".into(),
        options,
        preset: "plan".into(),
        labels: vec![
            "role=worker+x".into(),
            "spawned_by_role=pm+a".into(),
            "scope=alpha".into(),
        ],
        prompt_path: prompt_file.display().to_string(),
    };
    let got_id = adapter.spawn(&spec).expect("paseo spawn");
    assert_ne!(got_id, sid, "the session id is not the paseo agent id");

    let argv: Vec<String> = fs::read_to_string(&argv_log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert!(
        !argv.iter().any(|a| a == "-d"),
        "F-67: paseo 0.18.2 run has no -d flag: {argv:?}"
    );
    assert!(
        argv.iter().any(|a| a == "--no-wait"),
        "F-67: paseo run must pass --no-wait: {argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--env" && w[1] == format!("ROLEKIT_SESSION={got_id}")),
        "F-67: paseo run must pass --env ROLEKIT_SESSION=<id>: {argv:?}"
    );
    assert!(
        !argv.windows(2).any(|w| w[0] == "--mode" && w[1] == "plan"),
        "F-67: the rolekit preset name must not go to --mode: {argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--thinking" && w[1] == "high"),
        "F-67: paseo run must pass options (--thinking high): {argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--cwd" && w[1] == "/tmp/work"),
        "F-67: paseo run must pass options (--cwd /tmp/work): {argv:?}"
    );

    let listed = adapter.list().expect("paseo list");
    assert_eq!(listed.len(), 1);
    let ls_args = fs::read_to_string(&ls_log).unwrap();
    assert!(
        ls_args.contains("-g"),
        "F-67: paseo ls must pass -g: {ls_args:?}"
    );

    let info = adapter.inspect(&sid).expect("paseo inspect");
    assert_eq!(info.state, Agent::Live);
    assert_eq!(info.context_size, 42000, "F-67: context_size from inspect");
    assert!(!info.turn_healthy, "F-67: turn_healthy from inspect");
    assert_eq!(
        info.open_prompt_age_secs,
        Some(720),
        "F-67: open_prompt_age_secs from inspect"
    );
}

// F-68: doctor reads SQL leases, open desk items, recursive stray ids (briefs/ + store rows),
// and active runner capabilities (with cli: no enforced claim).
#[test]
fn f68_doctor_reads_leases_desk_stray_ids_and_active_runner_caps() {
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    init_sandbox(home.path(), user.path());

    let conn = rolekit::db::open(home.path()).unwrap();
    rolekit::db::migrate(&conn).unwrap();

    // 1. Seed a lease with NO live session.
    conn.execute(
        "INSERT INTO leases (role_key, generation, state, holder_session_id, scope)
         VALUES ('pm+ghost', 1, 'active', ?1, 'default')",
        [fake_id(77)],
    )
    .unwrap();

    // 2. Seed a live session with NO lease in the fake runner.
    let fake = Fake::persisted(home.path()).unwrap();
    let _orphan = fake
        .spawn(&[
            "role=worker+orphan".into(),
            "spawned_by_role=operator".into(),
            "scope=default".into(),
        ])
        .unwrap();

    // 3. Seed a stray session id inside briefs/ and inside a messages row.
    fs::create_dir_all(home.path().join("briefs")).unwrap();
    fs::write(
        home.path().join("briefs/worker_x-gen1.md"),
        format!("leaked {}", fake_id(88)),
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, payload_path, created_at)
         VALUES ('report', 'worker+x', 'pm+a', 'default', 1, 'queued', ?1, '2026-01-31T10:00:00Z')",
        [format!("/tmp/{}.md", fake_id(89))],
    )
    .unwrap();

    // 4. Seed one open desk item (created 2h before ROLEKIT_NOW = 2026-01-31T12:00:00Z).
    let created_2h_ago = rolekit::clock::parse_rfc3339("2026-01-31T10:00:00Z").unwrap();
    conn.execute(
        "INSERT INTO desk_items (key, scope, dedupe_key, state, data)
         VALUES ('DESK-1', 'default', 'k1', 'Open', ?1)",
        [format!(
            r#"{{"key":"DESK-1","created_at":{created_2h_ago}}}"#
        )],
    )
    .unwrap();

    let (code, out, err) = run_cli(home.path(), user.path(), &[], &["doctor"]);
    assert_eq!(code, 0, "doctor failed:\n{out}\n{err}");
    assert!(
        out.contains("leases with no session: 1 (pm+ghost)"),
        "F-68: expected SQL lease with no session:\n{out}"
    );
    assert!(
        out.contains("sessions with no lease: 1"),
        "F-68: expected 1 session with no lease:\n{out}"
    );
    assert!(
        out.contains("briefs/worker_x-gen1.md"),
        "F-68: expected recursive stray id in briefs/:\n{out}"
    );
    assert!(
        out.contains("rolekit.db:messages"),
        "F-68: expected stray id in SQL store row:\n{out}"
    );
    assert!(
        !rolekit::doctor::contains_session_id(&out),
        "F-68: doctor must never print literal session ids:\n{out}"
    );
    assert!(
        out.contains("desk: 1 open, oldest 2h"),
        "F-68: expected 1 open desk item aged 2h:\n{out}"
    );

    // With ROLEKIT_RUNNER=cli: adapter must be cli and no verb claimed enforced.
    let (ccode, cout, cerr) = run_cli(
        home.path(),
        user.path(),
        &[("ROLEKIT_RUNNER", "cli")],
        &["doctor"],
    );
    assert_eq!(ccode, 0, "doctor with cli failed:\n{cout}\n{cerr}");
    assert!(
        cout.contains("adapter: cli"),
        "F-68: expected adapter: cli:\n{cout}"
    );
    assert!(
        !cout.contains("  spawn   enforced") && cout.contains("Not enforced:"),
        "F-68: cli doctor must not claim enforced:\n{cout}"
    );
}

// F-69: build at HEAD, ROLEKIT_REPO=. -> doctor prints `= head`.
#[test]
fn f69_doctor_sha_matches_head_with_rolekit_repo() {
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    init_sandbox(home.path(), user.path());

    // Resolve repository root from CARGO_MANIFEST_DIR (crates/rolekit -> repo root).
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let repo_str = repo_root.display().to_string();

    let (code, out, err) = run_cli(
        home.path(),
        user.path(),
        &[("ROLEKIT_REPO", &repo_str)],
        &["doctor"],
    );
    assert_eq!(code, 0, "doctor failed:\n{out}\n{err}");
    assert!(
        out.contains("= head"),
        "F-69: expected installed SHA = head when built at HEAD:\n{out}"
    );
    assert!(
        !out.contains("DIFFERS"),
        "F-69: must not print DIFFERS at HEAD:\n{out}"
    );
}

// F-70: rolekit.db at 0644 -> doctor prints RELEASE BLOCKER (DSK-32), the full report, and exits non-zero.
#[test]
fn f70_doctor_wide_rolekit_db_blocker_full_report_and_nonzero() {
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    init_sandbox(home.path(), user.path());

    let db_path = home.path().join("rolekit.db");
    assert!(db_path.exists(), "init --sandbox creates rolekit.db");
    fs::set_permissions(&db_path, fs::Permissions::from_mode(0o644)).unwrap();

    // Test doctor::gather + render + dispatch directly (independent of lane 7's desk_executor intercept).
    let caps = rolekit::adapters::Adapter::capabilities(&FakeAdapter::new());
    let input = rolekit::doctor::gather(home.path(), caps, None).unwrap();
    let rendered = rolekit::doctor::render(&input);
    assert!(
        rendered.contains("RELEASE BLOCKER (DSK-32)") && rendered.contains("644"),
        "F-70: doctor must inspect rolekit.db mode 644:\n{rendered}"
    );
    assert!(
        rendered.contains("adapter:") && rendered.contains("desk:"),
        "F-70: full report must still be rendered:\n{rendered}"
    );

    let res = rolekit::doctor::dispatch("doctor", &[], home.path()).expect("doctor handles doctor");
    let exit_code = match res {
        Ok(c) => c,
        Err(f) => f.code,
    };
    assert_ne!(
        exit_code, 0,
        "F-70: doctor::dispatch must exit non-zero on wide rolekit.db (0644)"
    );
}

// F-71 (part A): new process, lease `retired` in store -> paseo send refuses with 0 daemon calls.
#[test]
fn f71_paseo_retired_send_refused_across_process_with_zero_daemon_calls() {
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    init_sandbox(home.path(), user.path());

    let retired_sid = fake_id(44);
    let conn = rolekit::db::open(home.path()).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    conn.execute(
        "INSERT INTO leases (role_key, generation, state, holder_session_id, scope)
         VALUES ('pm+old', 1, 'retired', ?1, 'default')",
        [&retired_sid],
    )
    .unwrap();

    let send_log = home.path().join("paseo-sends.log");
    let fake_paseo = home.path().join("paseo");
    write_exec(
        &fake_paseo,
        &format!(
            r#"#!/bin/sh
case "$1" in
  --version) echo "0.18.2" ;;
  send)
    printf '%s\n' "$*" >> "{log}"
    ;;
  ls) echo "[]" ;;
  *) exit 0 ;;
esac
"#,
            log = send_log.display()
        ),
    );

    // In a new process (no in-memory lease map), attempt to send via PaseoAdapter::with_home:
    // retired session in SQLite must be refused with exit code 2 (ADP-3) and 0 daemon calls.
    let daemon = ShellDaemon::new(fake_paseo.to_str().unwrap());
    let adapter = PaseoAdapter::with_home(daemon, BTreeMap::new(), home.path().to_path_buf())
        .expect("build paseo adapter backed by home");
    let err = adapter
        .send(&retired_sid, "wake up")
        .expect_err("F-71: send to retired session in SQLite must be refused");
    assert_eq!(err.code, rolekit::error::NONE);
    assert!(
        err.msg.contains("ADP-3"),
        "F-71: refusal must name ADP-3: {}",
        err.msg
    );
    assert!(
        !send_log.exists(),
        "F-71: daemon must receive 0 send calls for a retired session"
    );

    // Also verify ROLEKIT_RUNNER=paseo works in a real CLI subprocess.
    let (code, out, err_txt) = run_cli(
        home.path(),
        user.path(),
        &[
            ("ROLEKIT_RUNNER", "paseo"),
            ("ROLEKIT_PASEO_BIN", fake_paseo.to_str().unwrap()),
        ],
        &["doctor"],
    );
    assert_eq!(
        code, 0,
        "F-71: paseo runner must load in a new process:\n{out}\n{err_txt}"
    );
    assert!(out.contains("adapter: paseo"), "{out}");
    assert!(!send_log.exists(), "F-71: daemon must receive 0 send calls");
}

// F-72: a verb with no detector test declares `open`.
#[test]
fn f72_verbs_without_detector_declare_open() {
    let pc = paseo::capabilities();
    // Only `rotate` (failed turn) and `archive` (archive outside rolekit) have a detector with a
    // test: see `i31_event_source_diffs_snapshots_and_never_repeats`.
    for v in rolekit::adapters::VERBS {
        let want = if matches!(v, Verb::Rotate | Verb::Archive) {
            Level::Detected
        } else {
            Level::Open
        };
        assert_eq!(
            pc.level(v),
            want,
            "F-72: paseo verb {} must be {:?}, got {:?}",
            v.name(),
            want,
            pc.level(v)
        );
    }
    let cc = cli::capabilities();
    for v in [
        Verb::Spawn,
        Verb::Send,
        Verb::Rotate,
        Verb::Archive,
        Verb::Gate,
    ] {
        assert_eq!(
            cc.level(v),
            Level::Open,
            "F-72: cli has no detector for {}, must be open, got {:?}",
            v.name(),
            cc.level(v)
        );
    }
    assert_eq!(
        cc.level(Verb::Report),
        Level::Detected,
        "cli has ExitNoReport detector for report"
    );
}

// F-73: two spawns at one time -> 2 distinct ids, 2 records; ids are not guessable.
#[test]
fn f73_cli_concurrent_spawns_and_unguessable_ids() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = Arc::new(CliAdapter::new(dir.path(), vec!["sleep".into(), "30".into()]).unwrap());
    let spec = |n: usize| SpawnSpec {
        labels: vec![
            format!("role=worker+c{n}"),
            "spawned_by_role=pm+a".into(),
            "scope=default".into(),
        ],
        ..SpawnSpec::default()
    };

    let a1 = Arc::clone(&adapter);
    let a2 = Arc::clone(&adapter);
    let t1 = std::thread::spawn(move || a1.spawn(&spec(1)).unwrap());
    let t2 = std::thread::spawn(move || a2.spawn(&spec(2)).unwrap());
    let id1 = t1.join().unwrap();
    let id2 = t2.join().unwrap();

    assert_ne!(id1, id2, "F-73: concurrent spawns must return distinct ids");
    assert!(rolekit::key::is_agent_id(&id1));
    assert!(rolekit::key::is_agent_id(&id2));
    // Must NOT be predictable sequential fake_id(1) / fake_id(2).
    assert_ne!(id1, fake_id(1), "F-73: id must not be guessable counter");
    assert_ne!(id1, fake_id(2), "F-73: id must not be guessable counter");
    assert_ne!(id2, fake_id(1), "F-73: id must not be guessable counter");
    assert_ne!(id2, fake_id(2), "F-73: id must not be guessable counter");

    let listed = adapter.list().unwrap();
    let ids: Vec<&str> = listed.iter().map(|x| x.id.as_str()).collect();
    assert!(
        ids.contains(&id1.as_str()) && ids.contains(&id2.as_str()),
        "F-73: both concurrent spawns must survive in registry, got {ids:?}"
    );
    adapter.archive(&id1).unwrap();
    adapter.archive(&id2).unwrap();
}

// F-74: archive a fixture session -> list no longer returns it.
#[test]
fn f74_paseo_replay_archive_removes_session_from_list() {
    let r = Replay::recorded();
    let leases = r.leases();
    let a = PaseoAdapter::new(r, leases).unwrap();
    let s1 = fake_id(1);
    assert!(
        a.list().unwrap().iter().any(|x| x.id == s1),
        "s1 starts live in fixture"
    );
    a.archive(&s1).unwrap();
    assert!(
        !a.list().unwrap().iter().any(|x| x.id == s1),
        "F-74: archived fixture session s1 must not stay in list()"
    );
}

// F-75: drill step 4 (probe timeout: uncertain, 1 alarm, 3 ticks send 0);
// conformance fails an empty observe.
#[test]
fn f75_drill_step4_and_conformance_fails_empty_observe() {
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    init_sandbox(home.path(), user.path());

    let (code, out, err) = run_cli(
        home.path(),
        user.path(),
        &[],
        &["drill", "adapter", "--fixture", "paseo"],
    );
    assert_eq!(code, 0, "drill failed:\n{out}\n{err}");
    assert!(
        out.contains("step 4: ok") && out.contains("uncertain"),
        "F-75: drill adapter must run step 4 (OUT-3 probe timeout -> uncertain):\n{out}"
    );

    // Conformance must fail when observe never emits an event.
    struct EmptyObserve(FakeAdapter);
    impl Adapter for EmptyObserve {
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn spawn(&self, spec: &SpawnSpec) -> Res<String> {
            self.0.spawn(spec)
        }
        fn send(&self, id: &str, text: &str) -> Res<()> {
            self.0.send(id, text)
        }
        fn list(&self) -> Res<Vec<Listed>> {
            self.0.list()
        }
        fn inspect(&self, id: &str) -> Res<Inspected> {
            self.0.inspect(id)
        }
        fn archive(&self, id: &str) -> Res<()> {
            self.0.archive(id)
        }
        fn observe(&self, cursor: u64) -> Res<(Vec<Obs>, u64)> {
            Ok((vec![], cursor))
        }
    }
    let res = conformance(&FakeAdapter::new(), &EmptyObserve(FakeAdapter::exiting()));
    assert!(
        res.is_err(),
        "F-75: conformance must fail an adapter whose observe emits no events"
    );
}

// F-77: a dirty tree prints no release tag even if a tag is present.
#[test]
fn f77_dirty_tree_prints_no_release_tag() {
    let input = rolekit::doctor::Input {
        caps: paseo::capabilities(),
        installed_sha: "abc123456789".into(),
        head_sha: Some("abc123456789".into()),
        leases: vec![],
        live: vec![],
        desk: rolekit::doctor::DeskStat::default(),
        stray_ids: vec![],
        store_mode: Some(0o600),
        release_tag: Some("v1.0.0".into()),
        dirty: true,
    };
    let out = rolekit::doctor::render(&input);
    assert!(
        !out.contains("release: tag"),
        "F-77: dirty tree must print no release tag:\n{out}"
    );
}

// Shared Runner interface: spawn_spec passes provider/model/options/preset/prompt_path,
// and send_with_id deduplicates repeated delivery ids.
#[test]
fn runner_spawn_spec_and_idempotent_send_with_id() {
    let f = Fake::in_memory();
    let mut opts = BTreeMap::new();
    opts.insert("thinking".into(), "high".into());
    let spec = SpawnSpec {
        role: "worker+a".into(),
        provider: "claude".into(),
        model: "sonnet".into(),
        options: opts,
        preset: "plan".into(),
        labels: vec![
            "role=worker+a".into(),
            "spawned_by_role=pm+a".into(),
            "scope=default".into(),
        ],
        prompt_path: "/tmp/brief.md".into(),
    };
    let sid = f.spawn_spec(&spec).unwrap();
    assert_eq!(f.spawn_spec_of(&sid), Some(spec));

    f.send_with_id(&sid, "hello", "deliv-1").unwrap();
    f.send_with_id(&sid, "hello", "deliv-1").unwrap();
    assert_eq!(f.inbox(&sid), vec!["hello"]);
    assert_eq!(f.wakes(), 2, "duplicate delivery_id must not add a wake");
    f.send_with_id(&sid, "hello", "deliv-2").unwrap();
    assert_eq!(f.inbox(&sid), vec!["hello", "hello"]);
    assert_eq!(f.wakes(), 3);
}

// F-76: version 0.18.20 refused when pin is 0.18.2.
#[test]
fn f76_paseo_version_pin_refuses_0_18_20() {
    let text = paseo::FIXTURE.replace(
        "\"runner_version\": \"0.18.2\"",
        "\"runner_version\": \"0.18.20\"",
    );
    let r = Replay::from_fixture(&text).unwrap();
    let err = PaseoAdapter::new(r, BTreeMap::new())
        .err()
        .expect("F-76: version 0.18.20 must be refused for pin 0.18.2");
    assert!(err.msg.contains("ADP-1"), "got: {}", err.msg);
}

// F-78: push_event("permission_prompt") comes back from Fake::observe.
#[test]
fn f78_fake_observe_returns_permission_prompt_and_unsupported_model() {
    let f = Fake::in_memory();
    let sid = f.spawn(&[]).unwrap();
    f.push_event("permission_prompt", &sid).unwrap();
    f.push_event("unsupported_model", "ghost-model").unwrap();
    let (obs, next) = f.observe(0).unwrap();
    assert_eq!(next, 2);
    assert!(
        obs.iter()
            .any(|o| matches!(o, Obs::PermissionPrompt { session, .. } if session == &sid)),
        "F-78: permission_prompt missing from Fake::observe: {obs:?}"
    );
    assert!(
        obs.iter()
            .any(|o| matches!(o, Obs::UnsupportedModel { .. })),
        "F-78: unsupported_model missing from Fake::observe: {obs:?}"
    );
}

// F-109: react ignores vacant and rotating leases.
#[test]
fn f109_paseo_react_ignores_vacant_and_rotating_leases() {
    let mut leases = BTreeMap::new();
    leases.insert(
        fake_id(10),
        LeaseRef {
            role_key: "pm+vacant".into(),
            state: LeaseState::Vacant,
        },
    );
    leases.insert(
        fake_id(11),
        LeaseRef {
            role_key: "pm+rot".into(),
            state: LeaseState::Rotating,
        },
    );
    for id in [fake_id(10), fake_id(11)] {
        assert_eq!(
            paseo::react(
                &Obs::TurnFailure {
                    session: id.clone()
                },
                &leases
            ),
            paseo::Reaction::Ignore,
            "F-109: TurnFailure on non-active lease must be ignored"
        );
        assert_eq!(
            paseo::react(&Obs::ManualArchive { session: id }, &leases),
            paseo::Reaction::Ignore,
            "F-109: ManualArchive on non-active lease must be ignored"
        );
    }
}

// ADP-1: a runner version is accepted only when the adapter lists it as tested, and each listed
// version carries a recorded fixture set.
#[test]
fn adp1_tested_versions_include_the_old_pin_and_the_current_runner() {
    assert!(paseo::TESTED_RUNNERS.contains(&"0.18.2"));
    assert!(paseo::TESTED_RUNNERS.contains(&"0.22.2"));
    assert!(paseo::TESTED_RUNNERS.contains(&paseo::PINNED_RUNNER));
}

#[test]
fn adp1_each_tested_version_has_a_fixture_set_that_the_gate_accepts() {
    for v in paseo::TESTED_RUNNERS {
        let obs = paseo::fixture(v, "observations.json")
            .unwrap_or_else(|| panic!("ADP-1: no recorded fixture set for {v}"));
        let r = Replay::from_fixture(obs).unwrap();
        assert!(
            PaseoAdapter::new(r, BTreeMap::new()).is_ok(),
            "ADP-1: the recorded fixture of {v} must pass the version gate"
        );
        assert!(paseo::fixture(v, "nonexistent.json").is_none());
    }
    for name in [
        "version.txt",
        "ls.json",
        "ls-all.json",
        "inspect.json",
        "logs.json",
    ] {
        assert!(paseo::fixture("0.22.2", name).is_some(), "missing {name}");
    }
}

#[test]
fn adp1_an_untested_version_is_refused_and_names_the_nearest_tested_one() {
    let base = paseo::fixture("0.22.2", "observations.json").unwrap();
    for (reported, nearest) in [
        ("0.19.0", "0.18.2"),
        ("0.22.20", "0.22.4"),
        ("0.23.0", "0.22.4"),
        ("1.0.0", "0.22.4"),
        ("0.1.0", "0.18.2"),
    ] {
        let text = base.replace(
            "\"runner_version\": \"0.22.2\"",
            &format!("\"runner_version\": \"{reported}\""),
        );
        let r = Replay::from_fixture(&text).unwrap();
        let err = PaseoAdapter::new(r, BTreeMap::new())
            .err()
            .unwrap_or_else(|| panic!("ADP-1: {reported} must be refused"));
        assert!(err.msg.contains("ADP-1"), "got: {}", err.msg);
        assert!(
            err.msg
                .contains(&format!("nearest tested version {nearest}")),
            "{reported}: got: {}",
            err.msg
        );
        assert_eq!(paseo::nearest_tested(reported), nearest);
    }
}

// The 0.22.2 recorded `ls` output, served by a stand-in `paseo`, passes the gate and lists the
// recorded session through the real shell daemon.
#[test]
fn adp1_shell_daemon_accepts_paseo_0_22_2_and_reads_its_recorded_ls() {
    let dir = tempfile::tempdir().unwrap();
    let ls = dir.path().join("ls.json");
    fs::write(&ls, paseo::fixture("0.22.2", "ls.json").unwrap()).unwrap();
    let bin = dir.path().join("paseo");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.22.2; exit 0; fi\ncat '{}'\n",
            ls.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let a = PaseoAdapter::new(ShellDaemon::new(bin.to_str().unwrap()), BTreeMap::new())
        .expect("ADP-1: paseo 0.22.2 is a tested version");
    let listed = a.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "session-alpha-01");
}

// ---- Issue 31: inspect keys, send behavior, event source ----

/// A stand-in `paseo` that serves recorded responses and appends each call to `calls.log`.
fn stand_in(dir: &Path) -> String {
    let bin = dir.join("paseo");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{d}/calls.log'\n\
             case \"$1\" in\n\
             --version) cat '{d}/version.txt' 2>/dev/null || echo 0.22.2;;\n\
             ls) case \" $* \" in *' -a '*) cat '{d}/ls-all.json' 2>/dev/null || cat '{d}/ls.json';; *) cat '{d}/ls.json';; esac;;\n\
             permit) cat '{d}/permits.json' 2>/dev/null || echo '[]';;\n\
             inspect) cat '{d}/inspect.json';;\n\
             logs) cat '{d}/logs.json';;\n\
             *) echo ok;;\nesac\n",
            d = dir.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_str().unwrap().to_string()
}

#[test]
fn adp1_shell_wire_conforms_to_recorded_paseo_versions() {
    use rolekit::ledger::wake::Busy;
    for (version, last_text) in [
        (
            "0.22.2",
            "Details at https://example.test/page?id=7 and the build passed.",
        ),
        ("0.22.4", "OK"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "version.txt",
            "ls.json",
            "ls-all.json",
            "inspect.json",
            "logs.json",
        ] {
            let response = paseo::fixture(version, name)
                .unwrap_or_else(|| panic!("{version} is missing {name}"));
            fs::write(dir.path().join(name), response).unwrap();
        }
        let daemon = ShellDaemon::new(&stand_in(dir.path()));
        assert_eq!(daemon.version().unwrap(), version);
        let listed = daemon.agents().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "session-alpha-01");
        assert_eq!(
            daemon.turn_states().unwrap(),
            [("session-alpha-01".into(), Busy::Idle)],
            "{version}: an archived agent in ls -a holds no turn"
        );
        let live = daemon.inspect("session-alpha-01").unwrap();
        assert_eq!(live.state, Agent::Live);
        assert!(live.turn_healthy);
        let ends = daemon.turn_ends(0, &|_| true).unwrap();
        assert_eq!(ends.len(), 1);
        assert_eq!(ends[0].session, "session-alpha-01");
        assert_eq!(ends[0].text, last_text);
    }
}

fn ls_row(id: &str, session: &str, status: &str, waiting: u32) -> String {
    format!(
        "{{\"id\":\"{id}\",\"status\":\"{status}\",\"waitingOn\":{waiting},\"archivedAt\":null,\
         \"labels\":{{\"rolekit_session\":\"{session}\"}}}}"
    )
}

fn set_ls(dir: &Path, rows: &[String]) {
    fs::write(dir.join("ls.json"), format!("[{}]", rows.join(","))).unwrap();
}

#[test]
fn i31_inspect_reads_the_pascal_case_keys_of_paseo_0_22_2() {
    let dir = tempfile::tempdir().unwrap();
    let d = ShellDaemon::new(&stand_in(dir.path()));
    set_ls(
        dir.path(),
        &[ls_row("agent-alpha-01", "session-alpha-01", "idle", 0)],
    );
    let live = paseo::fixture("0.22.2", "inspect.json").unwrap();
    fs::write(dir.path().join("inspect.json"), live).unwrap();
    assert_eq!(d.inspect("session-alpha-01").unwrap().state, Agent::Live);
    let archived = live.replace("\"Archived\": false", "\"Archived\": true");
    assert_ne!(archived, live);
    fs::write(dir.path().join("inspect.json"), archived).unwrap();
    let got = d.inspect("session-alpha-01").unwrap();
    assert_eq!(
        got.state,
        Agent::Archived,
        "an archived agent must not read as Live"
    );
    assert!(!got.turn_healthy);
    let failed = live.replace("\"Status\": \"idle\"", "\"Status\": \"error\"");
    assert_ne!(failed, live);
    fs::write(dir.path().join("inspect.json"), failed).unwrap();
    let got = d.inspect("session-alpha-01").unwrap();
    assert_eq!(got.state, Agent::Live);
    assert!(!got.turn_healthy, "status error is an unhealthy turn");
}

#[test]
fn i31_send_queues_behind_a_running_turn() {
    let dir = tempfile::tempdir().unwrap();
    let d = ShellDaemon::new(&stand_in(dir.path()));
    set_ls(
        dir.path(),
        &[ls_row("agent-alpha-01", "session-alpha-01", "running", 0)],
    );
    d.message("session-alpha-01", "hello").unwrap();
    let calls = fs::read_to_string(dir.path().join("calls.log")).unwrap();
    let send = calls.lines().find(|l| l.starts_with("send")).unwrap();
    assert!(send.contains("--behavior queue"), "got: {send}");
    assert!(send.contains("--no-wait"), "got: {send}");
}

#[test]
fn i31_event_source_diffs_snapshots_and_never_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let d = ShellDaemon::with_state(&stand_in(dir.path()), &state);
    let a = |s: &str, w: u32| ls_row("agent-alpha-01", "session-alpha-01", s, w);
    let b = |s: &str| ls_row("agent-beta-02", "session-beta-02", s, 0);

    // First poll: a baseline. Nothing that already exists is an event.
    set_ls(dir.path(), &[a("running", 0), b("running")]);
    d.poll(1000).unwrap();
    let (obs, c0) = d.read_events(0).unwrap();
    assert!(obs.is_empty(), "baseline must emit nothing: {obs:?}");

    // A running agent that stops.
    set_ls(dir.path(), &[a("idle", 0), b("running")]);
    d.poll(1010).unwrap();
    let (obs, c1) = d.read_events(c0).unwrap();
    assert_eq!(
        obs,
        vec![Obs::ExitNoReport {
            session: "session-alpha-01".into()
        }]
    );
    assert!(c1 > c0);
    d.poll(1011).unwrap();
    assert!(
        d.read_events(c1).unwrap().0.is_empty(),
        "no repeat on an unchanged snapshot"
    );

    // A failed turn.
    set_ls(dir.path(), &[a("idle", 0), b("error")]);
    d.poll(1020).unwrap();
    let (obs, c2) = d.read_events(c1).unwrap();
    assert_eq!(
        obs,
        vec![Obs::TurnFailure {
            session: "session-beta-02".into()
        }]
    );

    // An archive outside rolekit: the agent leaves the live list.
    set_ls(dir.path(), &[b("error")]);
    d.poll(1030).unwrap();
    let (obs, c3) = d.read_events(c2).unwrap();
    assert_eq!(
        obs,
        vec![Obs::ManualArchive {
            session: "session-alpha-01".into()
        }]
    );

    // An archive by rolekit itself is no event.
    d.archive("session-beta-02").unwrap();
    set_ls(dir.path(), &[]);
    d.poll(1040).unwrap();
    assert!(
        d.read_events(c3).unwrap().0.is_empty(),
        "our own archive is not manual"
    );

    // A permission prompt: one event once it is older than the limit, then none.
    set_ls(dir.path(), &[a("running", 0)]);
    fs::write(
        dir.path().join("permits.json"),
        r#"[{"id":"p1","agentId":"agent-alpha-01","name":"tool"}]"#,
    )
    .unwrap();
    d.poll(2000).unwrap();
    d.poll(2000 + paseo::PROMPT_LIMIT_SECS as i64 - 1).unwrap();
    let (obs, c4) = d.read_events(c3).unwrap();
    assert!(obs.is_empty(), "{obs:?}");
    d.poll(2000 + paseo::PROMPT_LIMIT_SECS as i64 + 5).unwrap();
    let (obs, c5) = d.read_events(c4).unwrap();
    assert_eq!(obs.len(), 1, "{obs:?}");
    assert!(
        matches!(&obs[0], Obs::PermissionPrompt { session, age_secs, .. }
        if session == "session-alpha-01" && age_secs > &paseo::PROMPT_LIMIT_SECS)
    );
    d.poll(2000 + paseo::PROMPT_LIMIT_SECS as i64 + 50).unwrap();
    assert!(d.read_events(c5).unwrap().0.is_empty());

    // A second daemon over the same state continues the same cursor.
    let d2 = ShellDaemon::with_state(&stand_in(dir.path()), &state);
    assert!(d2.read_events(c5).unwrap().0.is_empty());
}

#[test]
fn i31_capability_levels_follow_the_proven_detectors() {
    let c = paseo::capabilities();
    assert_eq!(c.level(Verb::Archive), Level::Detected);
    assert_eq!(c.level(Verb::Rotate), Level::Detected);
    for v in [Verb::Spawn, Verb::Send, Verb::Report, Verb::Gate] {
        assert_eq!(c.level(v), Level::Open, "{v:?} has no proof yet");
    }
}

#[test]
fn i31_tick_prints_the_stop_of_a_session_once() {
    let dir = tempfile::tempdir().unwrap();
    let bin = stand_in(dir.path());
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.as_str()),
    ];
    let (code, _, err) = run_cli(home.path(), user.path(), &[], &["init", "--sandbox"]);
    assert_eq!(code, 0, "{err}");
    let row = |s: &str| ls_row("agent-alpha-01", "session-alpha-01", s, 0);

    set_ls(dir.path(), &[row("running")]);
    let (code, out, err) = run_cli(home.path(), user.path(), &env, &["tick"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(!out.contains("observed"), "baseline prints nothing: {out}");

    set_ls(dir.path(), &[row("idle")]);
    let (code, out, err) = run_cli(home.path(), user.path(), &env, &["tick"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(
        out.contains("observed stopped session-alpha-01"),
        "got: {out}"
    );

    let (_, out, _) = run_cli(home.path(), user.path(), &env, &["tick"]);
    assert!(!out.contains("observed"), "the stop prints once: {out}");
}

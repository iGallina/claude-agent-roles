//! Round 2, lane 4 (door and guard): one red test for each id. Every test drives the `rolekit` binary
//! (or the hook script), never a library call. Offline: temp home, the fake runner, a fixed clock.
use rolekit::runner::{Fake, Runner};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const T0: &str = "2026-01-31T12:00:00Z";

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

struct Env {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cwd: tempfile::TempDir,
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

    fn run_in(&self, dir: &Path, session: Option<&str>, args: &[&str]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", T0);
        if let Some(s) = session {
            c.env("ROLEKIT_SESSION", s);
        }
        let o = c.output().unwrap();
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_in(self.cwd.path(), None, args)
    }

    fn sql(&self, query: &str) -> Vec<Value> {
        let o = Command::new("sqlite3")
            .arg("-readonly")
            .arg("-json")
            .arg(self.home().join("rolekit.db"))
            .arg(query)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let t = String::from_utf8_lossy(&o.stdout);
        if t.trim().is_empty() {
            vec![]
        } else {
            serde_json::from_str(&t).unwrap()
        }
    }

    fn count(&self, query: &str) -> i64 {
        self.sql(query)[0]["n"].as_i64().unwrap()
    }

    fn sql_exec(&self, stmt: &str) {
        let o = Command::new("sqlite3")
            .arg(self.home().join("rolekit.db"))
            .arg(stmt)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    fn file(&self, name: &str, body: &str) -> String {
        let p = self.cwd.path().join(name);
        fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// An active lease with a live fake session, spawned by `parent` (an operator spawn when `None`).
    fn lease(&self, role: &str, parent: Option<&str>, scope: &str) -> String {
        let sid = Fake::persisted(self.home())
            .unwrap()
            .spawn(&[format!("role={role}"), format!("scope={scope}")])
            .unwrap();
        let parent_sql = parent.map_or("NULL".to_string(), |p| format!("'{p}'"));
        self.sql_exec(&format!(
            "INSERT INTO leases(role_key,generation,state,holder_session_id,spawned_by_role,reply_to_role,scope,updated_at) \
             VALUES('{role}',1,'active','{sid}',{parent_sql},{parent_sql},'{scope}','{T0}')"
        ));
        sid
    }

    fn git_repo(&self, name: &str, branch: &str) -> PathBuf {
        let dir = self.cwd.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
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

    fn pool(&self, name: &str, provider: &str, scope: &str) {
        let r = self.run(&[
            "pool",
            "upsert",
            name,
            "--provider",
            provider,
            "--scope",
            scope,
            "--allowed-scopes",
            scope,
            "--wip-limit",
            "3",
        ]);
        assert_eq!(r.code, 0, "{}", r.all());
    }

    fn ask(&self, dir: &Path, sid: &str, effect: &str, undo: Option<&str>) -> Run {
        let spec = json!({
            "options": [{"label": "go", "effect": effect, "undo": undo}],
            "recommended": 0
        });
        let p = self.file(&format!("ask-{effect}.json"), &spec.to_string());
        self.run_in(dir, Some(sid), &["ask", "--options", &p])
    }

    fn done_report(&self, role: &str, scope: &str) {
        self.sql_exec(&format!(
            "INSERT INTO messages(kind,from_role,to_role,scope,generation,status,created_at,report_state) \
             VALUES('report','{role}','owner-desk','{scope}',1,'delivered','{T0}','DONE')"
        ));
    }
}

fn check_ok(e: &Env, dir: &Path, args: &[&str]) -> Run {
    let mut a = vec!["check"];
    a.extend_from_slice(args);
    e.run_in(dir, None, &a)
}

// ---- F-38 -------------------------------------------------------------------------------------

#[test]
fn f38_check_denies_upload_pack_and_a_draft_flag_that_is_a_title() {
    let e = Env::new();
    let wt = e.git_repo("wt", "feature-x");
    for args in [
        &["git", "fetch", "--upload-pack=x", "origin"][..],
        &["git", "fetch", "--upload-pack", "x", "origin"][..],
        &["git", "fetch", "--upload-p=x", "origin"][..],
        &["gh", "pr", "create", "--title", "--draft", "--body", "x"][..],
        &["gh", "pr", "create", "--body", "--draft", "--title", "t"][..],
    ] {
        let r = check_ok(&e, &wt, args);
        assert_eq!(r.code, 2, "F-38: {args:?} must be denied:\n{}", r.all());
    }
    // Controls: a plain fetch and a real draft PR keep their doors.
    let r = check_ok(&e, &wt, &["git", "fetch", "origin"]);
    assert_eq!(r.code, 0, "{}", r.all());
    let r = check_ok(
        &e,
        &wt,
        &[
            "gh", "pr", "create", "--title", "t", "--draft", "--body", "x",
        ],
    );
    assert_eq!(r.code, 0, "control: a real draft PR:\n{}", r.all());
}

// ---- F-43 -------------------------------------------------------------------------------------

fn hook(payload: &Value) -> i32 {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hooks/deny-bare-spawn.py");
    Command::new("python3")
        .arg("-I")
        .arg(script)
        .arg(payload.to_string())
        .env_clear()
        .output()
        .unwrap()
        .status
        .code()
        .unwrap()
}

#[test]
fn f43_hook_denies_a_global_flag_with_a_separate_value() {
    for cmd in [
        "paseo --host local run hi",
        "paseo --home /x agent create y",
        "paseo --json --host local create-agent z",
        "env X=1 paseo --host local run hi",
        "cd /tmp && paseo --home /x run hi",
    ] {
        let p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
        assert_eq!(hook(&p), 2, "F-43: {cmd:?} must be denied");
    }
    for cmd in [
        "paseo --host local ls",
        "paseo ls",
        "rolekit spawn --role pm+x",
    ] {
        let p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
        assert_eq!(hook(&p), 0, "control: {cmd:?} must pass");
    }
}

// ---- F-37 -------------------------------------------------------------------------------------

#[test]
fn f37_solo_preset_spawn_worker_proceeds_with_an_open_pool() {
    let e = Env::new();
    let wt = e.git_repo("wt", "feature-x");
    e.pool("pool-a", "default", "default");
    let desk = e.lease("owner-desk", Some("operator"), "default");
    let r = e.ask(&wt, &desk, "spawn-worker", None);
    assert_eq!(r.code, 0, "{}", r.all());
    assert_eq!(r.first_line(), "PROCEED", "F-37 spawn-worker:\n{}", r.all());
    let r = e.ask(&wt, &desk, "spawn-researcher", None);
    assert_eq!(
        r.first_line(),
        "PROCEED",
        "F-37 spawn-researcher:\n{}",
        r.all()
    );
}

#[test]
fn f37_spawn_researcher_waits_when_the_pool_provider_is_not_allowed() {
    let e = Env::new();
    let wt = e.git_repo("wt", "feature-x");
    e.pool("pool-other", "other-provider", "default");
    let desk = e.lease("owner-desk", Some("operator"), "default");
    let r = e.ask(&wt, &desk, "spawn-researcher", None);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(r.first_line().starts_with("WAIT "), "F-37:\n{}", r.all());
    let r = e.ask(&wt, &desk, "spawn-worker", None);
    assert!(r.first_line().starts_with("WAIT "), "F-37:\n{}", r.all());
}

#[test]
fn f37_archive_ephemeral_waits_while_a_child_without_a_report_runs() {
    let e = Env::new();
    let wt = e.git_repo("wt", "feature-x");
    let desk = e.lease("owner-desk", Some("operator"), "default");
    e.lease("task-worker+a", Some("owner-desk"), "default");
    e.lease("task-worker+b", Some("owner-desk"), "default");
    e.done_report("task-worker+a", "default");
    let r = e.ask(&wt, &desk, "archive-ephemeral", None);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        r.first_line().starts_with("WAIT "),
        "F-37: worker+b still runs:\n{}",
        r.all()
    );
    e.done_report("task-worker+b", "default");
    let r = e.ask(&wt, &desk, "archive-ephemeral", None);
    assert_eq!(r.first_line(), "PROCEED", "F-37: both done:\n{}", r.all());
}

// ---- N-01 -------------------------------------------------------------------------------------

#[test]
fn n01_spawn_output_has_no_session_id() {
    let e = Env::new();
    e.pool("default", "default", "default");
    let r = e.run(&["spawn", "--role", "owner-desk"]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(!r.out.contains("session="), "N-01:\n{}", r.all());
    let sid = &e.sql("SELECT holder_session_id AS s FROM leases LIMIT 1")[0]["s"];
    if let Some(s) = sid.as_str() {
        assert!(!r.out.contains(s), "N-01 session id leaked:\n{}", r.all());
    }
}

// ---- N-02 -------------------------------------------------------------------------------------

#[test]
fn n02_each_pool_command_writes_one_events_row() {
    let e = Env::new();
    let n = |e: &Env| e.count("SELECT COUNT(*) AS n FROM events");
    let before = n(&e);
    e.pool("pool-a", "default", "default");
    assert_eq!(n(&e) - before, 1, "N-02 upsert");
    let before = n(&e);
    let r = e.run(&["pool", "close", "pool-a", "--until", "2026-01-31T18:00:00Z"]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert_eq!(n(&e) - before, 1, "N-02 close");
    let before = n(&e);
    let r = e.run(&["pool", "reopen", "pool-a"]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert_eq!(n(&e) - before, 1, "N-02 reopen");
}

// ---- N-07 -------------------------------------------------------------------------------------

#[test]
fn n07_roster_with_door_table_loads_and_a_corrupt_table_is_loud() {
    let e = Env::new();
    let table: Value =
        serde_json::from_str(include_str!("../../rolekit-door/data/door-table.json"))
            .expect("the embedded door table is JSON");
    let roster = json!({
        "roles": {"owner-desk": {"kind": "perennial", "may_spawn": []}},
        "door_table": table
    });
    fs::write(e.home().join("roster.json"), roster.to_string()).unwrap();
    let r = e.run(&["list"]);
    assert_eq!(r.code, 0, "N-07 list with a door_table key:\n{}", r.all());

    fs::remove_file(e.home().join("roster.json")).unwrap();
    let wt = e.git_repo("wt", "feature-x");
    let desk = e.lease("owner-desk", Some("operator"), "default");
    fs::write(e.home().join("door-table.json"), "{ not json").unwrap();
    let r = e.ask(&wt, &desk, "worktree-write", None);
    assert_eq!(r.code, 1, "N-07 corrupt door-table.json:\n{}", r.all());
    assert!(r.err.contains("door-table.json"), "{}", r.all());
}

// ---- F-49 -------------------------------------------------------------------------------------

#[test]
fn f49_a_model_undo_never_replaces_the_table_undo() {
    let e = Env::new();
    let wt = e.git_repo("wt", "feature-x");
    let desk = e.lease("owner-desk", Some("operator"), "default");
    let r = e.ask(&wt, &desk, "worktree-write", Some("noop"));
    assert_eq!(r.first_line(), "PROCEED", "{}", r.all());
    let rows = e.sql("SELECT decided FROM messages WHERE kind = 'ask'");
    let decided: Value = serde_json::from_str(rows[0]["decided"].as_str().unwrap()).unwrap();
    let undo = decided["undo"].as_str().unwrap_or("");
    assert!(
        undo != "noop" && undo.contains("revert"),
        "F-49: decided.undo must be the table undo, got {decided}"
    );
}

// ---- N-08 -------------------------------------------------------------------------------------

#[test]
fn n08_check_enforce_is_gone() {
    let e = Env::new();
    let r = e.run(&["check", "--enforce", "deploy", "prod"]);
    assert_eq!(r.code, 1, "N-08:\n{}", r.all());
    assert_eq!(e.count("SELECT COUNT(*) AS n FROM messages"), 0);
    let r = e.run(&["check", "--from-role", "cos", "deploy", "prod"]);
    assert_eq!(r.code, 1, "N-08 --from-role:\n{}", r.all());
}

// ---- F-46 -------------------------------------------------------------------------------------

#[test]
fn f46_blocked_row_keeps_the_observed_call_when_the_detail_is_older_news() {
    let e = Env::new();
    let _pm = e.lease("pm+review", None, "client-a");
    let worker = e.lease("task-worker+build", Some("pm+review"), "client-a");
    let p = e.home().join("fake-runner.json");
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
    doc["agents"][&worker]["open_prompt_age_secs"] = json!(660);
    doc["events"] = json!([{
        "kind": "permission_prompt", "session": worker, "age_secs": 650, "call": "call-x"
    }]);
    fs::write(&p, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let r = e.run(&["tick", "--now", "2026-01-31T12:11:00Z"]);
    assert_eq!(r.code, 0, "{}", r.all());
    let rows = e.sql("SELECT payload_path FROM messages WHERE report_state = 'BLOCKED'");
    assert_eq!(rows.len(), 1, "{rows:?}");
    let path = rows[0]["payload_path"].as_str().unwrap();
    let body = fs::read_to_string(path).unwrap_or_default();
    assert!(
        body.contains("call-x") && !body.contains("permission-prompt"),
        "F-46: the row must store the observed call:\n{body}"
    );
}

// ---- F-51 -------------------------------------------------------------------------------------

#[test]
fn f51_operator_spawn_without_scope_uses_the_scope_of_the_role() {
    let e = Env::new();
    let roster = json!({
        "roles": {
            "owner-desk": {"kind": "perennial", "may_spawn": ["worker"], "provider": "provider-a",
                           "pool": "pool-a", "scope": "client-a"},
            "worker": {"kind": "ephemeral", "may_spawn": [], "provider": "provider-a",
                       "pool": "pool-a", "scope": "client-a", "unattended": false}
        },
        "provider_model_map": {"provider-a": {"options": []}}
    });
    fs::write(e.home().join("roster.json"), roster.to_string()).unwrap();
    e.pool("pool-a", "provider-a", "client-a");
    e.seed_overflow("client-b");
    let r = e.run(&["spawn", "--role", "worker+a1"]);
    assert_eq!(
        r.code,
        0,
        "F-51: client-b overflow must not block a client-a spawn:\n{}",
        r.all()
    );
    // A role scoped to the overflowing client is still refused.
    let r = e.run(&["spawn", "--role", "worker+a2", "--scope", "client-b"]);
    assert_eq!(r.code, 2, "control: client-b is refused:\n{}", r.all());
}

impl Env {
    /// 12 desk items in `scope` within 24 h (above the default inflow ceiling of 10).
    fn seed_overflow(&self, scope: &str) {
        let now_secs = rolekit::clock::parse_rfc3339(T0).unwrap();
        let conn = rolekit::pools::open_db(self.home()).unwrap();
        for i in 1..=12 {
            let item = rolekit::desk::fields::DeskItem {
                key: format!("DESK-B-{i}"),
                scope: scope.into(),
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
                arrived_at: None,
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
    }
}

//! End-to-end CLI tests for Phase 4: `rolekit drill spawn-gates`, `rolekit drill closed-pool`,
//! `rolekit spawn`, `rolekit pool`, `rolekit check`, and `rolekit presets generate`.
use rolekit::pools::open_db;
use rolekit::runner::{Fake, Runner, fake_id};
use rolekit::spawn::admit::FIXED_REPORT_LINE;
use rolekit::spawn::spec::{LeaseRow, Origin, insert_active_lease};
use std::path::Path;
use std::process::Command;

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
    /// A home whose `roster.json` is the roster these tests drive (the code has no built-in roster
    /// for `spawn`: it reads the same file as `list`, F-62).
    fn new() -> Self {
        let s = Self {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
        };
        let role = |may: &[&str], unattended: bool, preset: &str, two_way: Option<&[&str]>| {
            let mut r = serde_json::json!({
                "kind": if unattended { "ephemeral" } else { "perennial" },
                "provider": "provider-a", "model": "model-a1", "scope": "default",
                "may_spawn": may, "unattended": unattended,
                "permission_preset": preset, "max_depth": 4
            });
            if let Some(t) = two_way {
                r["allowed_two_way"] = serde_json::json!(t);
            }
            r
        };
        let roster = serde_json::json!({
            "roles": {
                "cos": role(&["am", "pm", "worker", "researcher"], false, "cos", None),
                "am": role(&["pm"], false, "am", None),
                "pm": role(&["worker", "researcher"], true, "pm", None),
                "worker": role(&[], true, "worker", Some(&["read", "report", "sandbox-test"])),
                "researcher": role(&[], true, "researcher", Some(&["read", "sandbox-test", "report"])),
            },
            "provider_model_map": {
                "provider-a": {"options": ["provider_a_flag"],
                               "models": {"model-a1": ["thinking_budget", "max_tokens"]}},
                "provider-b": {"options": ["provider_b_flag"],
                               "models": {"model-b1": ["reasoning_effort", "max_tokens"]}}
            }
        });
        std::fs::write(s.home().join("roster.json"), roster.to_string()).unwrap();
        s
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .env_clear()
            .env("HOME", self.user.path())
            .env("ROLEKIT_HOME", self.home())
            .env("ROLEKIT_NOW", "2026-01-31T12:00:00Z")
            .env("PATH", std::env::var("PATH").unwrap_or_default());
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        Run {
            code: o.status.code().unwrap_or(1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }
}

#[test]
fn drill_spawn_gates_exits_zero() {
    let s = Sandbox::new();
    assert_eq!(s.run(&["init", "--sandbox"]).code, 0);
    let r = s.run(&["drill", "spawn-gates"]);
    assert_eq!(r.code, 0, "stdout:\n{}\nstderr:\n{}", r.out, r.err);
    assert!(r.out.contains("step 1 OK"), "{}", r.out);
    assert!(r.out.contains("step 7 OK"), "{}", r.out);
    assert!(r.out.contains("role=worker+ok"), "{}", r.out);
    assert!(r.out.contains("spawned_by_role=pm+checkout"), "{}", r.out);
    assert!(r.out.contains("scope=client-a"), "{}", r.out);
    assert!(r.out.contains("drill spawn-gates: PASS"), "{}", r.out);
}

#[test]
fn drill_closed_pool_exits_zero() {
    let s = Sandbox::new();
    assert_eq!(s.run(&["init", "--sandbox"]).code, 0);
    let r = s.run(&["drill", "closed-pool"]);
    assert_eq!(r.code, 0, "stdout:\n{}\nstderr:\n{}", r.out, r.err);
    assert!(
        r.out.contains("closed until 2026-01-31T16:00:00Z"),
        "{}",
        r.out
    );
    assert!(r.out.contains("drill closed-pool: PASS"), "{}", r.out);
}

#[test]
fn cli_spawn_covers_all_gates_and_valid_spawn() {
    let s = Sandbox::new();
    assert_eq!(s.run(&["init", "--sandbox"]).code, 0); // ROLEKIT_NOW counts on a sandbox home only

    // Seed pools via CLI.
    assert_eq!(
        s.run(&[
            "pool",
            "upsert",
            "pool-client-b",
            "--provider",
            "provider-a",
            "--scope",
            "client-b",
            "--allowed-scopes",
            "client-b",
            "--wip-limit",
            "2",
        ])
        .code,
        0
    );
    assert_eq!(
        s.run(&[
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
            "1",
        ])
        .code,
        0
    );

    // SPN-2: client-a role on client-b pool -> exit 2.
    let r_scope = s.run(&[
        "spawn",
        "--role",
        "worker+s2",
        "--scope",
        "client-a",
        "--pool",
        "pool-client-b",
    ]);
    assert_eq!(r_scope.code, 2, "{}", r_scope.out);
    assert!(r_scope.out.contains("SPN-2"), "{}", r_scope.out);

    // SPN-4: close pool-a until T -> exit 2 and stdout has `closed until <T>`.
    assert_eq!(
        s.run(&["pool", "close", "pool-a", "--until", "2026-01-31T18:00:00Z"])
            .code,
        0
    );
    let r_closed = s.run(&[
        "spawn",
        "--role",
        "worker+s4",
        "--scope",
        "client-a",
        "--pool",
        "pool-a",
    ]);
    assert_eq!(r_closed.code, 2, "{}", r_closed.out);
    assert!(r_closed.out.contains("SPN-4"), "{}", r_closed.out);
    assert!(
        r_closed.out.contains("closed until 2026-01-31T18:00:00Z"),
        "{}",
        r_closed.out
    );

    // Reopen pool-a; spawn worker+ok as operator with origin file -> exit 0.
    assert_eq!(s.run(&["pool", "reopen", "pool-a"]).code, 0);
    let origin_file = s.home().join("origin.json");
    let orig = Origin {
        who: "owner".into(),
        at: "2026-01-31T11:00:00Z".into(),
        verbatim: "Exact verbatim instruction from owner.".into(),
        source: "order/99".into(),
    };
    std::fs::write(&origin_file, serde_json::to_string(&orig).unwrap()).unwrap();
    let brief_in = s.home().join("task.md");
    std::fs::write(&brief_in, "Run unit tests and report.").unwrap();

    let r_ok = s.run(&[
        "spawn",
        "--role",
        "worker+ok",
        "--scope",
        "client-a",
        "--pool",
        "pool-a",
        "--brief",
        brief_in.to_str().unwrap(),
        "--origin",
        origin_file.to_str().unwrap(),
    ]);
    assert_eq!(r_ok.code, 0, "stdout:\n{}\nstderr:\n{}", r_ok.out, r_ok.err);
    assert!(r_ok.out.contains("role=worker+ok"), "{}", r_ok.out);
    assert!(
        r_ok.out.contains("spawned_by_role=operator"),
        "{}",
        r_ok.out
    );
    assert!(r_ok.out.contains("scope=client-a"), "{}", r_ok.out);

    let brief_out = std::fs::read_to_string(s.home().join("briefs/worker_ok-gen1.md")).unwrap();
    assert!(brief_out.contains(FIXED_REPORT_LINE), "{brief_out}");
    assert!(brief_out.contains(&orig.verbatim), "{brief_out}");

    // SPN-6: pool-a has wip_limit = 1, now full -> exit 2.
    let r_wip = s.run(&[
        "spawn",
        "--role",
        "worker+second",
        "--scope",
        "client-a",
        "--pool",
        "pool-a",
    ]);
    assert_eq!(r_wip.code, 2, "{}", r_wip.out);
    assert!(r_wip.out.contains("SPN-6"), "{}", r_wip.out);

    // KEY-3: UUID-shaped session id as role key -> exit 2.
    let uuid_like = fake_id(42);
    let r_uuid = s.run(&[
        "spawn", "--role", &uuid_like, "--scope", "client-a", "--pool", "pool-a",
    ]);
    assert_eq!(r_uuid.code, 2, "{}", r_uuid.out);
    assert!(r_uuid.out.contains("KEY-3"), "{}", r_uuid.out);

    // ORG-1: session passing --origin must exit 2.
    let fake = Fake::persisted(s.home()).unwrap();
    let pm_sid = fake.spawn(&["role=pm+alpha".into()]).unwrap();
    let conn = open_db(s.home()).unwrap();
    insert_active_lease(
        &conn,
        &LeaseRow {
            role_key: "pm+alpha".into(),
            generation: 1,
            state: "active".into(),
            holder_session_id: Some(pm_sid.clone()),
            spawned_by_role: "operator".into(),
            reply_to_role: "operator".into(),
            scope: "client-a".into(),
        },
    )
    .unwrap();
    let r_org1 = s.run_env(
        &[
            "spawn",
            "--role",
            "worker+org1",
            "--origin",
            origin_file.to_str().unwrap(),
        ],
        &[("ROLEKIT_SESSION", &pm_sid)],
    );
    assert_eq!(r_org1.code, 2, "{}", r_org1.out);
    assert!(r_org1.out.contains("ORG-1"), "{}", r_org1.out);
}

#[test]
fn cli_check_is_pure_and_push_guard_catches_leaks() {
    let s = Sandbox::new();
    // Pure check must not create rolekit.db.
    let allow = s.run(&["check", "git", "status"]);
    assert_eq!(allow.code, 0, "{}", allow.out);
    assert!(allow.out.starts_with("allow"), "{}", allow.out);
    assert!(
        !s.home().join("rolekit.db").exists(),
        "pure check must write no db"
    );

    let deny = s.run(&["check", "deploy", "prod"]);
    assert_eq!(deny.code, 2, "{}", deny.out);
    assert!(deny.out.contains("deny"), "{}", deny.out);
    assert!(deny.out.contains("rolekit ask"), "{}", deny.out);
    assert!(
        !s.home().join("rolekit.db").exists(),
        "pure check must write no db"
    );

    // Enforced one-way check creates WAIT row.
    let enforced = s.run(&[
        "check",
        "--enforce",
        "--from-role",
        "worker+a",
        "--reply-to",
        "pm+checkout",
        "--scope",
        "client-a",
        "deploy",
        "prod",
    ]);
    assert_eq!(enforced.code, 2, "{}", enforced.out);
    assert!(enforced.out.contains("WAIT ASK-1"), "{}", enforced.out);

    // Push guard scans repo for leaks.
    let dirty = tempfile::tempdir().unwrap();
    let fake_tok = format!("{}{}", "x", "oxb-1234567890-abcdef");
    std::fs::write(
        dirty.path().join("leak.txt"),
        format!("secret {fake_tok}\n"),
    )
    .unwrap();
    let push_bad = s.run(&[
        "check",
        "push",
        "--repo",
        dirty.path().to_str().unwrap(),
        "--branch",
        "feat/x",
    ]);
    assert_eq!(push_bad.code, 2, "{}", push_bad.out);
    assert!(push_bad.out.contains("GRD-4"), "{}", push_bad.out);
    assert!(
        !push_bad.out.contains(&fake_tok),
        "must never echo matched secret"
    );

    let clean = tempfile::tempdir().unwrap();
    std::fs::write(clean.path().join("ok.txt"), "safe text\n").unwrap();
    let push_ok = s.run(&[
        "check",
        "push",
        "--repo",
        clean.path().to_str().unwrap(),
        "--branch",
        "feat/x",
    ]);
    assert_eq!(push_ok.code, 0, "{}", push_ok.out);
}

#[test]
fn cli_presets_generate_only_never_installs() {
    let s = Sandbox::new();
    let out_dir = s.home().join("gen-presets");
    let r = s.run(&["presets", "generate", "--out", out_dir.to_str().unwrap()]);
    assert_eq!(r.code, 0, "stdout:\n{}\nstderr:\n{}", r.out, r.err);
    assert!(out_dir.join("worker.json").exists());
    assert!(out_dir.join("researcher.json").exists());
    assert!(out_dir.join("pm.json").exists());
    assert!(out_dir.join("cos.json").exists());

    // Refuse non-generate subcommands (owner gate).
    let install = s.run(&["presets", "install"]);
    assert_ne!(install.code, 0);
}

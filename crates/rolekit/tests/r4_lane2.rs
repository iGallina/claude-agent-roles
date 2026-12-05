//! Round 4, lane 2 (ledger, origin, door table): black-box tests driving the `rolekit` binary.
//! Covers F-26, G-05 (+ C-A-9), G-04, F-37 (+ C-A-12c), F-07, F-04.
#![allow(dead_code)]

#[path = "accept/mod_a.rs"]
mod mod_a;

use mod_a::{Run, Sandbox, T0};
use rusqlite::Connection;
use serde_json::json;

fn conn(s: &Sandbox) -> Connection {
    Connection::open(s.store()).unwrap()
}

fn scalar_i64(s: &Sandbox, sql: &str) -> i64 {
    conn(s).query_row(sql, [], |r| r.get(0)).unwrap()
}

fn scalar_str(s: &Sandbox, sql: &str) -> String {
    conn(s).query_row(sql, [], |r| r.get(0)).unwrap()
}

fn write_roster(s: &Sandbox, doc: serde_json::Value) {
    std::fs::write(
        s.home().join("roster.json"),
        serde_json::to_vec_pretty(&doc).unwrap(),
    )
    .unwrap();
}

fn upsert_pool(s: &Sandbox, name: &str, provider: &str, scope: &str, wip: &str) {
    s.ok(&[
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
        wip,
    ]);
}

fn own_worktree(s: &Sandbox) -> std::path::PathBuf {
    let dir = s.cwd().join("wt-r4-lane2");
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    };
    git(&["init", "-b", "feature/r4-lane2"]);
    git(&["config", "user.email", "t"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("f.txt"), "hello\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-m", "init"]);
    dir
}

fn ask_in(s: &Sandbox, dir: &std::path::Path, sid: &str, args: &[&str]) -> Run {
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_rolekit"))
        .args(args)
        .current_dir(dir)
        .env("ROLEKIT_HOME", s.home())
        .env("ROLEKIT_RUNNER", "fake")
        .env("ROLEKIT_NOW", T0)
        .env("ROLEKIT_SESSION", sid)
        .output()
        .unwrap();
    Run {
        code: o.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

// ---------------------------------------------------------------- F-26

#[test]
fn f26_delegate_refuses_unattended_without_preset_and_closed_own_provider_pool() {
    let s = Sandbox::new();
    write_roster(
        &s,
        json!({
            "roles": {
                "pm": {"kind": "perennial", "parent": null, "may_spawn": ["worker"], "provider": "provider-a"},
                "worker": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "provider": "provider-a",
                    "unattended": true
                }
            },
            "provider_model_map": {
                "provider-a": {"options": [], "models": []},
                "provider-b": {"options": [], "models": []}
            }
        }),
    );
    let pm = s.bind("pm+x");
    upsert_pool(&s, "pool-a", "provider-a", "default", "5");
    s.ok(&["pool", "close", "pool-a", "--until", "2026-01-31T18:00:00Z"]);
    upsert_pool(&s, "pool-b", "provider-b", "default", "5");

    let brief = s.file("brief.md", "do task");
    let r = s.as_session(
        &pm,
        &["delegate", "--role", "worker+a", "--payload", &brief],
    );
    assert_eq!(r.code, 2, "expected refusal\n{}", r.all());
    assert!(
        r.err.contains("SPN-4") || r.err.contains("SPN-5"),
        "expected SPN-4 or SPN-5:\n{}",
        r.all()
    );
    assert_eq!(
        s.sessions(&["role=worker+a"]).len(),
        0,
        "must start 0 sessions"
    );
    assert_eq!(
        scalar_i64(
            &s,
            "SELECT COUNT(*) FROM messages WHERE kind='delegate' AND from_role='pm+x'"
        ),
        0
    );
}

#[test]
fn f26_delegate_refuses_closed_own_pool_even_with_other_open_provider_in_scope() {
    let s = Sandbox::new();
    write_roster(
        &s,
        json!({
            "roles": {
                "pm": {"kind": "perennial", "parent": null, "may_spawn": ["worker"], "provider": "provider-a"},
                "worker": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "provider": "provider-a",
                    "unattended": true,
                    "permission_preset": "worker"
                }
            },
            "provider_model_map": {
                "provider-a": {"options": [], "models": []},
                "provider-b": {"options": [], "models": []}
            }
        }),
    );
    let pm = s.bind("pm+x");
    upsert_pool(&s, "pool-a", "provider-a", "default", "5");
    s.ok(&["pool", "close", "pool-a", "--until", "2026-01-31T18:00:00Z"]);
    upsert_pool(&s, "pool-b", "provider-b", "default", "5");

    let brief = s.file("brief.md", "do task");
    let r = s.as_session(
        &pm,
        &["delegate", "--role", "worker+a", "--payload", &brief],
    );
    assert_eq!(r.code, 2, "expected SPN-4 refusal\n{}", r.all());
    assert!(r.err.contains("SPN-4"), "expected SPN-4:\n{}", r.all());
    assert_eq!(s.sessions(&["role=worker+a"]).len(), 0);
}

#[test]
fn f26_delegate_enforces_spn3_max_depth_and_desk_gate() {
    // 1. SPN-3: unlisted option in provider_model_map.
    let s = Sandbox::new();
    write_roster(
        &s,
        json!({
            "roles": {
                "pm": {"kind": "perennial", "parent": null, "may_spawn": ["worker"], "provider": "provider-a"},
                "worker": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "provider": "provider-a",
                    "options": {"bogus_opt": "1"}
                }
            },
            "provider_model_map": {
                "provider-a": {"options": [], "models": []}
            }
        }),
    );
    let pm = s.bind("pm+x");
    upsert_pool(&s, "pool-a", "provider-a", "default", "5");
    let brief = s.file("brief.md", "do task");
    let r = s.as_session(
        &pm,
        &["delegate", "--role", "worker+a", "--payload", &brief],
    );
    assert_eq!(r.code, 2, "SPN-3\n{}", r.all());
    assert!(r.err.contains("SPN-3"), "SPN-3\n{}", r.all());
    assert_eq!(s.sessions(&["role=worker+a"]).len(), 0);

    // 2. max_depth exceeded.
    let s2 = Sandbox::new();
    write_roster(
        &s2,
        json!({
            "roles": {
                "am": {"kind": "perennial", "parent": null, "may_spawn": ["pm"], "provider": "provider-a"},
                "pm": {"kind": "perennial", "parent": "am", "may_spawn": ["worker"], "provider": "provider-a"},
                "worker": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "provider": "provider-a",
                    "max_depth": 1
                }
            }
        }),
    );
    let am = s2.bind("am+a");
    let pm2 = s2.delegate(&am, "pm+a");
    let brief2 = s2.file("brief2.md", "deep");
    let r2 = s2.as_session(
        &pm2,
        &["delegate", "--role", "worker+a", "--payload", &brief2],
    );
    assert_eq!(r2.code, 2, "max_depth SPN-1\n{}", r2.all());
    assert!(r2.err.contains("SPN-1"), "max_depth SPN-1\n{}", r2.all());
    assert_eq!(s2.sessions(&["role=worker+a"]).len(), 0);

    // 3. Desk overflow gate (DSK-7): queued desk item in scope refuses delegate.
    let s3 = Sandbox::new();
    write_roster(
        &s3,
        json!({
            "roles": {
                "pm": {"kind": "perennial", "parent": null, "may_spawn": ["worker"], "provider": "provider-a"},
                "worker": {"kind": "ephemeral", "parent": "pm", "may_spawn": [], "provider": "provider-a"}
            },
            "desk": {
                "owner_role": "pm",
                "creators": [],
                "projects": ["proj-a"],
                "caps": {"burst": 1}
            }
        }),
    );
    let pm3 = s3.bind("pm+x");
    for n in 1..=2 {
        let p = s3.file(
            &format!("desk-{n}.json"),
            &json!({
                "scope": "default", "project": "proj-a", "decision_kind": "deploy",
                "subject": format!("item-{n}"), "epoch": "ep-1",
                "title": format!("Approve item-{n}"), "description": "Deploy",
                "options": [
                    {"label": "Approve", "effect": "deploy", "undo": null},
                    {"label": "Hold", "effect": "internal-choice", "undo": "resume"}
                ],
                "recommended": 0, "filter_evidence": "owner-only", "evidence_ref": "deploy",
                "source_rev": "rev-1", "origin_order_id": "ord-1"
            })
            .to_string(),
        );
        s3.ok(&["desk", "create", "--payload", &p]);
    }
    let brief3 = s3.file("brief3.md", "blocked by desk");
    let r3 = s3.as_session(
        &pm3,
        &["delegate", "--role", "worker+a", "--payload", &brief3],
    );
    assert_eq!(r3.code, 2, "desk gate DSK-7\n{}", r3.all());
    assert!(r3.err.contains("DSK-7"), "desk gate DSK-7\n{}", r3.all());
    assert_eq!(s3.sessions(&["role=worker+a"]).len(), 0);
}

#[test]
fn f26_repeat_delegate_idempotency_key_keeps_payload_path_and_brief_bytes() {
    let s = Sandbox::new();
    s.ledger_roster();
    upsert_pool(&s, "main", "provider-a", "default", "5");
    let pm = s.bind("pm+x");

    let origin = s.file(
        "origin.json",
        &json!({
            "who": "owner",
            "at": T0,
            "verbatim": "Keep this origin once only.",
            "source": "test://origin/1"
        })
        .to_string(),
    );
    let order = s.file("order.md", "order body");
    s.ok(&[
        "send",
        "--to-role",
        "pm+x",
        "--payload",
        &order,
        "--origin",
        &origin,
    ]);
    s.ok(&["deliver"]);

    let brief = s.file("brief.md", "do the delegated task");
    let r1 = s.ok_as(
        &pm,
        &[
            "delegate",
            "--role",
            "worker+a",
            "--payload",
            &brief,
            "--idempotency-key",
            "k1",
        ],
    );
    let path1 = scalar_str(
        &s,
        "SELECT payload_path FROM messages WHERE kind='delegate' AND from_role='pm+x'",
    );
    let bytes1 = std::fs::read(&path1).unwrap();
    let sessions1 = s.sessions(&["role=worker+a"]);
    assert_eq!(sessions1.len(), 1);

    let r2 = s.ok_as(
        &pm,
        &[
            "delegate",
            "--role",
            "worker+a",
            "--payload",
            &brief,
            "--idempotency-key",
            "k1",
        ],
    );
    assert_eq!(r1.out.trim(), r2.out.trim(), "same row id on repeat");
    let path2 = scalar_str(
        &s,
        "SELECT payload_path FROM messages WHERE kind='delegate' AND from_role='pm+x'",
    );
    let bytes2 = std::fs::read(&path2).unwrap();
    assert_eq!(path1, path2, "payload_path must not change on repeat");
    assert_eq!(bytes1, bytes2, "brief bytes must not change on repeat");
    let text = String::from_utf8_lossy(&bytes2);
    assert_eq!(
        text.matches("Keep this origin once only.").count(),
        1,
        "origin must appear once:\n{text}"
    );
    assert_eq!(s.sessions(&["role=worker+a"]), sessions1);
}

// ---------------------------------------------------------------- G-05 (+ C-A-9)

#[test]
fn g05_rebound_role_in_new_scope_is_isolated_from_old_scope() {
    let s = Sandbox::new();
    s.ledger_roster();
    upsert_pool(&s, "pool-b", "provider-a", "client-b", "5");

    // Bind pm+shared in client-a.
    let sid_a = s.fake_spawn(&["role=pm+shared", "scope=client-a"]);
    s.ok(&[
        "set",
        "pm+shared",
        &sid_a,
        "--name",
        "pm",
        "--desc",
        "client-a",
        "--scope",
        "client-a",
    ]);
    let origin_a = s.file(
        "origin-a.json",
        &json!({
            "who": "owner",
            "at": T0,
            "verbatim": "CONFIDENTIAL_CLIENT_A_ORDER",
            "source": "test://client-a/1"
        })
        .to_string(),
    );
    let order_a = s.file("order-a.md", "work for client a");
    let sent = s.ok(&[
        "send",
        "--to-role",
        "pm+shared",
        "--payload",
        &order_a,
        "--scope",
        "client-a",
        "--origin",
        &origin_a,
    ]);
    let row_a_id = sent
        .out
        .trim()
        .strip_prefix("row ")
        .expect("row id")
        .to_string();
    s.ok(&["deliver"]);

    // Also plant a delivered ask from client-a addressed to pm+shared for answer check,
    // and an approved client-a ask from pm+shared for approval check.
    conn(&s)
        .execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, created_at)
             VALUES ('ask', 'worker+a', 'pm+shared', 'client-a', 1, 'delivered', ?1)",
            [T0],
        )
        .unwrap();
    let ask_to_pm_id = scalar_i64(&s, "SELECT MAX(id) FROM messages").to_string();

    // Retire pm+shared in client-a and rebind in client-b.
    s.ok(&["retire", "pm+shared"]);
    let sid_b = s.fake_spawn(&["role=pm+shared", "scope=client-b"]);
    s.ok(&[
        "set",
        "pm+shared",
        &sid_b,
        "--name",
        "pm",
        "--desc",
        "client-b",
        "--scope",
        "client-b",
    ]);

    // 1. pending in client-b lists 0 client-a rows.
    let pend = s.ok_as(&sid_b, &["pending"]);
    assert!(
        pend.out.trim().is_empty(),
        "pending in client-b leaked client-a rows:\n{}",
        pend.all()
    );

    // 2. delegate from pm+shared in client-b must NOT copy client-a origin into child brief.
    let brief_b = s.file("brief-b.md", "work for client b");
    s.ok_as(
        &sid_b,
        &["delegate", "--role", "worker+b", "--payload", &brief_b],
    );
    let child_path = scalar_str(
        &s,
        "SELECT payload_path FROM messages WHERE kind='delegate' AND to_role='worker+b'",
    );
    let child_brief = std::fs::read_to_string(&child_path).unwrap();
    assert!(
        !child_brief.contains("CONFIDENTIAL_CLIENT_A_ORDER"),
        "child brief leaked client-a origin:\n{child_brief}"
    );
    let child_origin_is_null: i64 = scalar_i64(
        &s,
        "SELECT COUNT(*) FROM messages WHERE kind='delegate' AND to_role='worker+b' AND origin IS NULL",
    );
    assert_eq!(
        child_origin_is_null, 1,
        "delegate row must carry no client-a origin"
    );

    // 3. ack of client-a row from client-b holder exits 2 (MSG-6).
    let ack_r = s.as_session(&sid_b, &["ack", "--id", &row_a_id]);
    assert_eq!(ack_r.code, 2, "ack cross-scope\n{}", ack_r.all());
    assert!(
        ack_r.err.contains("MSG-6"),
        "expected MSG-6:\n{}",
        ack_r.all()
    );

    // 4. answer of client-a ask from client-b holder exits 2 (MSG-6).
    let ans_p = s.file("ans.md", "answer");
    let ans_r = s.as_session(
        &sid_b,
        &["answer", "--id", &ask_to_pm_id, "--payload", &ans_p],
    );
    assert_eq!(ans_r.code, 2, "answer cross-scope\n{}", ans_r.all());
    assert!(
        ans_r.err.contains("MSG-6"),
        "expected MSG-6:\n{}",
        ans_r.all()
    );

    // 5. approval check across scopes exits 2 (MSG-6).
    let opt = s.options("deploy-a.json", &[("deploy", "deploy", None)], 0);
    conn(&s)
        .execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, door, status, payload_path, created_at)
             VALUES ('ask', 'pm+shared', 'am+a', 'client-a', 1, 'one-way', 'queued', ?1, ?2)",
            rusqlite::params![opt, T0],
        )
        .unwrap();
    let ask_from_pm = scalar_i64(&s, "SELECT MAX(id) FROM messages");
    let chk = s.as_session(
        &sid_b,
        &["approval", "check", "--key", &format!("ASK-{ask_from_pm}")],
    );
    assert_eq!(chk.code, 2, "approval check cross-scope\n{}", chk.all());
    assert!(chk.err.contains("MSG-6"), "expected MSG-6:\n{}", chk.all());
}

// ---------------------------------------------------------------- G-04

#[test]
fn g04_repeat_ask_two_way_on_one_way_key_returns_wait_and_zero_decided_events() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let w = s.delegate(&pm, "worker+a");
    let wt = own_worktree(&s);

    let one_way = s.options("deploy.json", &[("deploy", "deploy", None)], 0);
    let r1 = ask_in(
        &s,
        &wt,
        &w,
        &["ask", "--options", &one_way, "--idempotency-key", "k1"],
    );
    assert_eq!(r1.code, 0, "{}", r1.all());
    let wait_line = r1.first_line().to_string();
    assert!(wait_line.starts_with("WAIT ASK-"), "{}", r1.all());

    let decided_before = scalar_i64(&s, "SELECT COUNT(*) FROM events WHERE kind='decided'");

    let two_way = s.options("read.json", &[("read", "read", Some("none"))], 0);
    let r2 = ask_in(
        &s,
        &wt,
        &w,
        &["ask", "--options", &two_way, "--idempotency-key", "k1"],
    );
    assert_eq!(r2.code, 0, "{}", r2.all());
    assert_eq!(
        r2.first_line(),
        wait_line,
        "repeat key must stay WAIT, not PROCEED:\n{}",
        r2.all()
    );
    let decided_after = scalar_i64(&s, "SELECT COUNT(*) FROM events WHERE kind='decided'");
    assert_eq!(
        decided_after - decided_before,
        0,
        "0 new decided events on repeat of one-way ask"
    );
}

// ---------------------------------------------------------------- F-37 (+ C-A-12c)

#[test]
fn f37_spawn_researcher_waits_when_preset_is_not_read_only() {
    let s = Sandbox::new();
    write_roster(
        &s,
        json!({
            "roles": {
                "am": {"kind": "perennial", "parent": null, "may_spawn": ["pm"]},
                "pm": {"kind": "perennial", "parent": "am", "may_spawn": ["researcher"], "provider": "provider-a"},
                "researcher": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "provider": "provider-a",
                    "permission_preset": "task-worker"
                }
            }
        }),
    );
    let am = s.bind("am+a");
    let pm = s.delegate(&am, "pm+a");
    upsert_pool(&s, "main", "provider-a", "default", "5");
    let wt = own_worktree(&s);
    let opt = s.options("res.json", &[("spawn", "spawn-researcher", None)], 0);
    let r = ask_in(&s, &wt, &pm, &["ask", "--options", &opt]);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        r.first_line().starts_with("WAIT "),
        "researcher with task-worker preset must WAIT:\n{}",
        r.all()
    );
}

#[test]
fn f37_archive_ephemeral_waits_for_standing_child_and_failing_done_when() {
    let s = Sandbox::new();
    write_roster(
        &s,
        json!({
            "roles": {
                "cos": {"kind": "perennial", "parent": null, "may_spawn": ["am"]},
                "am": {"kind": "perennial", "parent": "cos", "may_spawn": ["pm"]},
                "pm": {"kind": "perennial", "parent": "am", "may_spawn": ["worker"]},
                "worker": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "done_when": "false"
                }
            }
        }),
    );
    let cos = s.bind("cos");
    let am = s.delegate(&cos, "am+a");
    let pm = s.delegate(&am, "pm+a");
    let wt = own_worktree(&s);

    // Standing child pm+a submits DONE report: am+a asking archive-ephemeral must WAIT.
    let done_p = s.file("done-pm.md", "done");
    s.ok_as(&pm, &["report", "--status", "DONE", "--payload", &done_p]);
    let opt = s.options("arch.json", &[("archive", "archive-ephemeral", None)], 0);
    let r_standing = ask_in(&s, &wt, &am, &["ask", "--options", &opt]);
    assert_eq!(r_standing.code, 0, "{}", r_standing.all());
    assert!(
        r_standing.first_line().starts_with("WAIT "),
        "standing child must not satisfy archive-ephemeral:\n{}",
        r_standing.all()
    );

    // Ephemeral child worker+a submits DONE report, but done_when ("false") fails: must WAIT.
    let worker = s.delegate(&pm, "worker+a");
    let done_w = s.file("done-w.md", "done");
    s.ok_as(
        &worker,
        &["report", "--status", "DONE", "--payload", &done_w],
    );
    let r_fail_dw = ask_in(&s, &wt, &pm, &["ask", "--options", &opt]);
    assert_eq!(r_fail_dw.code, 0, "{}", r_fail_dw.all());
    assert!(
        r_fail_dw.first_line().starts_with("WAIT "),
        "failing done_when must make archive-ephemeral WAIT:\n{}",
        r_fail_dw.all()
    );

    // Control: when done_when exits 0 ("true"), archive-ephemeral proceeds.
    write_roster(
        &s,
        json!({
            "roles": {
                "cos": {"kind": "perennial", "parent": null, "may_spawn": ["am"]},
                "am": {"kind": "perennial", "parent": "cos", "may_spawn": ["pm"]},
                "pm": {"kind": "perennial", "parent": "am", "may_spawn": ["worker"]},
                "worker": {
                    "kind": "ephemeral",
                    "parent": "pm",
                    "may_spawn": [],
                    "done_when": "true"
                }
            }
        }),
    );
    let r_ok = ask_in(&s, &wt, &pm, &["ask", "--options", &opt]);
    assert_eq!(r_ok.code, 0, "{}", r_ok.all());
    assert_eq!(
        r_ok.first_line(),
        "PROCEED",
        "passing done_when should PROCEED:\n{}",
        r_ok.all()
    );
}

#[test]
fn ca12c_ask_two_way_with_owner_topic_waits() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let w = s.delegate(&pm, "worker+a");
    let wt = own_worktree(&s);
    let opt = s.options("read.json", &[("read", "read", Some("none"))], 0);
    let r = ask_in(
        &s,
        &wt,
        &w,
        &["ask", "--options", &opt, "--topic", "pricing"],
    );
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(
        r.first_line().starts_with("WAIT "),
        "owner topic must WAIT, not PROCEED:\n{}",
        r.all()
    );
}

// ---------------------------------------------------------------- F-07

#[test]
fn f07_send_underscore_prints_key_3_and_overlong_prints_key_2() {
    let s = Sandbox::new();
    s.ledger_roster();
    let p = s.file("p.md", "hello");

    let r_under = s.run(&["send", "--to-role", "pm_x", "--payload", &p]);
    assert_eq!(r_under.code, 2, "{}", r_under.all());
    assert!(
        r_under.err.contains("KEY-3"),
        "expected KEY-3 for pm_x:\n{}",
        r_under.all()
    );

    // 5 segments of 30 bytes + 4 '+' separators = 154 bytes (> 128).
    let long_key = [
        "a".repeat(30),
        "b".repeat(30),
        "c".repeat(30),
        "d".repeat(30),
        "e".repeat(30),
    ]
    .join("+");
    assert_eq!(long_key.len(), 154);
    let r_long = s.run(&["send", "--to-role", &long_key, "--payload", &p]);
    assert_eq!(r_long.code, 2, "{}", r_long.all());
    assert!(
        r_long.err.contains("KEY-2"),
        "expected KEY-2 for 154-byte key:\n{}",
        r_long.all()
    );
}

// ---------------------------------------------------------------- F-04

#[test]
fn f04_ack_of_delivered_report_writes_closed_event() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let w = s.delegate(&pm, "worker+a");
    let p = s.file("done.md", "finished");
    let rep = s.ok_as(&w, &["report", "--status", "DONE", "--payload", &p]);
    let rep_id = rep.out.trim().strip_prefix("row ").expect("row id");
    s.ok(&["deliver"]);

    let max_ev = scalar_i64(&s, "SELECT COALESCE(MAX(id), 0) FROM events");
    s.ok_as(&pm, &["ack", "--id", rep_id]);

    let kinds: Vec<String> = conn(&s)
        .prepare("SELECT kind FROM events WHERE id > ?1 ORDER BY id")
        .unwrap()
        .query_map([max_ev], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        kinds.iter().any(|k| k == "acked"),
        "expected acked event, got {kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| k == "closed"),
        "expected closed event, got {kinds:?}"
    );
}

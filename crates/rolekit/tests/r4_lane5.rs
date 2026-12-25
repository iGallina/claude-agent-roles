//! Round-4 fix lane 5: paseo adapter (G-10, G-11, F-101).
//! Drives the `rolekit` binary and shipped hook on temp homes with stub `paseo` binaries.
mod common;
use common::Box_;
use rolekit::adapters::Adapter;
use rolekit::adapters::paseo::{PaseoAdapter, ShellDaemon};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const T: &str = "2026-01-31T12:00:00Z";

fn pool(b: &Box_, name: &str, provider: &str, limit: i64) {
    b.db()
        .execute(
            "INSERT INTO pools(name,provider,account,scope,allowed_scopes,wip_limit,active_wip,updated_at)
             VALUES(?1,?2,'test','default','[\"default\",\"sandbox\"]',?3,0,?4)",
            rusqlite::params![name, provider, limit, T],
        )
        .unwrap();
}

fn roster_with_task_worker(b: &Box_) {
    let v = json!({
        "roles": {
            "task-worker": {
                "kind": "ephemeral",
                "area_required": true,
                "provider": "prov",
                "model": "",
                "pool": "build",
                "scope": "default",
                "unattended": true,
                "permission_preset": "task-worker"
            }
        },
        "provider_model_map": {"prov": {"options": [], "models": []}}
    });
    fs::write(b.path().join("roster.json"), v.to_string()).unwrap();
}

fn write_exec(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn read_calls(dir: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(dir.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Vec<String>>(l).expect("json argv line"))
        .collect()
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Stateful stub `paseo` that tracks one agent's labels, archived flag, and optional last turn
/// text, and logs every CLI call as tab-separated argv lines in `<dir>/calls.log`.
/// - `ls -g --json` (no `-a`) hides archived agents.
/// - `ls -g -a --json` (with `-a`) includes archived agents.
/// - `agent update <id> --label k=v ...` updates stored labels on the agent.
/// - `archive <id>` rejects unknown ids (including the raw rolekit session UUID) and marks
///   the paseo agent archived.
/// - `inspect --json <id>` rejects unknown ids and reports `archived` or `idle`.
/// - `logs --filter text --tail 1 --json <id>` prints `<dir>/turn.json` when present.
fn stateful_paseo(dir: &Path) -> PathBuf {
    let bin = dir.join("paseo");
    write_exec(
        &bin,
        &format!(
            r#"#!/usr/bin/env python3
import json, os, sys

STATE = {state:?}
LOG = {log:?}
TURN = {turn:?}
CORRUPT_TARGET = {corrupt:?}
AGENT_ID = "paseo-agent-1"

def log_call(argv):
    with open(LOG, "a") as f:
        f.write(json.dumps(argv) + "\n")

def load():
    if not os.path.exists(STATE):
        return None
    with open(STATE) as f:
        return json.load(f)

def save(st):
    with open(STATE, "w") as f:
        json.dump(st, f)

args = sys.argv[1:]
if not args:
    sys.exit(1)

cmd = args[0]
if cmd == "--version":
    print("0.18.2")
    sys.exit(0)

log_call(args)

if cmd == "run":
    labels = {{}}
    i = 1
    while i < len(args):
        if args[i] == "--label" and i + 1 < len(args):
            k, _, v = args[i + 1].partition("=")
            labels[k] = v
            i += 2
        else:
            i += 1
    save({{"id": AGENT_ID, "labels": labels, "archived": False}})
    if os.path.exists(CORRUPT_TARGET):
        target = open(CORRUPT_TARGET).read().strip()
        if target:
            with open(target, "wb") as f:
                f.write(b"corrupted-not-sqlite")
    print(AGENT_ID)
    sys.exit(0)

if cmd == "ls":
    show_all = "-a" in args or "--all" in args
    st = load()
    rows = []
    if st is not None and (show_all or not st["archived"]):
        rows.append({{"id": st["id"], "labels": st["labels"]}})
    print(json.dumps(rows))
    sys.exit(0)

if cmd == "inspect":
    target = args[-1]
    st = load()
    if st is None or target != st["id"]:
        print(f"agent not found: {{target}}", file=sys.stderr)
        sys.exit(1)
    status = "archived" if st["archived"] else "idle"
    print(json.dumps({{"id": st["id"], "status": status, "labels": st["labels"]}}))
    sys.exit(0)

if cmd == "archive":
    target = args[-1]
    st = load()
    if st is None or target != st["id"]:
        print(f"agent not found: {{target}}", file=sys.stderr)
        sys.exit(1)
    st["archived"] = True
    save(st)
    sys.exit(0)

if cmd == "send":
    target = None
    skip = False
    for a in args[1:]:
        if skip:
            skip = False
            continue
        if a == "--behavior":
            skip = True
            continue
        if not a.startswith("-"):
            target = a
            break
    st = load()
    if st is None or target != st["id"]:
        print(f"agent not found: {{target}}", file=sys.stderr)
        sys.exit(1)
    if st["archived"]:
        print("agent is archived", file=sys.stderr)
        sys.exit(1)
    sys.exit(0)

if cmd == "agent" and len(args) >= 2 and args[1] == "update":
    st = load()
    if st is None:
        print("agent not found", file=sys.stderr)
        sys.exit(1)
    target = None
    new_labels = []
    i = 2
    while i < len(args):
        if args[i] == "--label" and i + 1 < len(args):
            new_labels.append(args[i + 1])
            i += 2
        elif args[i].startswith("-"):
            i += 1
        else:
            target = args[i]
            i += 1
    if target != st["id"]:
        print(f"agent not found: {{target}}", file=sys.stderr)
        sys.exit(1)
    for l in new_labels:
        k, _, v = l.partition("=")
        st["labels"][k] = v
    save(st)
    sys.exit(0)

if cmd == "logs":
    target = args[-1]
    st = load()
    if st is None or target != st["id"]:
        print(f"agent not found: {{target}}", file=sys.stderr)
        sys.exit(1)
    if os.path.exists(TURN):
        print(open(TURN).read())
    else:
        print("[]")
    sys.exit(0)

print(f"unexpected: {{args}}", file=sys.stderr)
sys.exit(1)
"#,
            state = dir.join("state.json").display().to_string(),
            log = dir.join("calls.log").display().to_string(),
            turn = dir.join("turn.json").display().to_string(),
            corrupt = dir.join("corrupt-db-path.txt").display().to_string(),
        ),
    );
    bin
}

// G-10: retire logs one `agent update ... --label` call that clears `role`; resolve then exits
// without `drift`.
#[test]
fn g10_paseo_retire_updates_agent_labels_and_resolve_has_no_drift() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster_with_task_worker(&b);
    let stub = tempfile::tempdir().unwrap();
    let bin = stateful_paseo(stub.path());
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.to_str().unwrap()),
    ];

    let sp = b.run_at(T, &["spawn", "--role", "task-worker+x"], &env);
    assert_eq!(sp.code, 0, "spawn failed:\n{}\n{}", sp.out, sp.err);

    let ret = b.run_at(T, &["retire", "task-worker+x"], &env);
    assert_eq!(ret.code, 0, "retire failed:\n{}\n{}", ret.out, ret.err);

    let all = read_calls(stub.path());
    let updates: Vec<&Vec<String>> = all
        .iter()
        .filter(|c| c.len() >= 2 && c[0] == "agent" && c[1] == "update")
        .collect();
    assert_eq!(
        updates.len(),
        1,
        "G-10: retire must invoke `paseo agent update` once, saw: {all:?}"
    );
    assert!(
        updates[0].windows(2).any(|w| {
            w[0] == "--label" && w[1].starts_with("role=") && w[1] != "role=task-worker+x"
        }),
        "G-10: agent update must pass --label clearing active role=task-worker+x: {:?}",
        updates[0]
    );

    let res = b.run_at(T, &["resolve", "task-worker+x"], &env);
    assert_eq!(
        res.code, 2,
        "G-10: resolve after retire must exit 2 (no live holder), not drift:\nout={}\nerr={}",
        res.out, res.err
    );
    assert!(
        !res.err.to_lowercase().contains("drift"),
        "G-10: resolve must not report drift after retire:\n{}",
        res.err
    );
}

// G-11 part 1: stub whose `ls -g --json` hides archived agents and `ls -g -a --json` shows them:
// archiving an already-archived paseo agent resolves its paseo id and exits 0 (ADP-2).
#[test]
fn g11_paseo_second_archive_resolves_archived_agent_via_ls_all() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster_with_task_worker(&b);
    let stub = tempfile::tempdir().unwrap();
    let bin = stateful_paseo(stub.path());
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.to_str().unwrap()),
    ];

    let sp = b.run_at(T, &["spawn", "--role", "task-worker+x"], &env);
    assert_eq!(sp.code, 0, "spawn failed:\n{}\n{}", sp.out, sp.err);

    // First archive happens on the paseo side (e.g. external/manual archive or prior archive).
    let first = Command::new(&bin)
        .args(["archive", "paseo-agent-1"])
        .output()
        .unwrap();
    assert!(first.status.success(), "first archive failed");

    // Now `ls -g --json` hides paseo-agent-1, while `ls -g -a --json` shows it.
    // A second archive through `rolekit archive --role task-worker+x` must resolve paseo-agent-1
    // via `ls -g -a --json` and exit 0.
    let second = b.run_at(T, &["archive", "--role", "task-worker+x"], &env);
    assert_eq!(
        second.code, 0,
        "G-11: second archive on an archived paseo agent must exit 0:\nout={}\nerr={}",
        second.out, second.err
    );

    let all = read_calls(stub.path());
    assert!(
        all.iter()
            .any(|c| c.first().map(String::as_str) == Some("ls") && c.iter().any(|a| a == "-a")),
        "G-11: agent_id must pass -a to `paseo ls`: {all:?}"
    );

    // Inspecting the archived session resolves via `ls -g -a --json` and reports Archived (not NotFound).
    let holder: String = b
        .db()
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key='task-worker+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let daemon = ShellDaemon::new(bin.to_str().unwrap());
    let adapter = PaseoAdapter::with_home(daemon, BTreeMap::new(), b.path().to_path_buf()).unwrap();
    assert_eq!(
        adapter.inspect(&holder).unwrap().state,
        rolekit::runner::Agent::Archived,
        "G-11: inspect of archived paseo agent must return Archived"
    );
    assert!(
        adapter.list().unwrap().is_empty(),
        "G-11: list() must still omit archived agents"
    );
}

// G-11 part 2: a store that fails to open makes `send` refuse (ADP-3), not send.
#[test]
fn g11_paseo_send_fails_closed_when_store_cannot_be_opened() {
    // End-to-end via `rolekit spawn` (which calls `paseo run` then `runner.send_with_id`):
    // when the store is corrupted before `send_with_id`, `rolekit` refuses with ADP-3 (exit 2)
    // and zero `paseo send` calls reach the daemon.
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster_with_task_worker(&b);
    let stub = tempfile::tempdir().unwrap();
    let bin = stateful_paseo(stub.path());
    // Instruct the stub's `run` handler to corrupt rolekit.db before `send_with_id` runs.
    fs::write(
        stub.path().join("corrupt-db-path.txt"),
        b.path().join("rolekit.db").display().to_string(),
    )
    .unwrap();
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.to_str().unwrap()),
    ];

    let sp = b.run_at(T, &["spawn", "--role", "task-worker+x"], &env);
    assert_eq!(
        sp.code, 2,
        "G-11: corrupt store during send must refuse with exit 2 (ADP-3):\nout={}\nerr={}",
        sp.out, sp.err
    );
    assert!(
        sp.err.contains("ADP-3"),
        "G-11: refusal must name ADP-3:\n{}",
        sp.err
    );
    let sends = read_calls(stub.path())
        .into_iter()
        .filter(|c| c.first().map(String::as_str) == Some("send"))
        .count();
    assert_eq!(sends, 0, "G-11: 0 send calls may reach the daemon");

    // Also verify missing store directory via PaseoAdapter::with_home fails closed with ADP-3.
    let missing_home = tempfile::tempdir().unwrap();
    let daemon = ShellDaemon::new(bin.to_str().unwrap());
    let adapter =
        PaseoAdapter::with_home(daemon, BTreeMap::new(), missing_home.path().to_path_buf())
            .unwrap();
    let err = adapter
        .send("session-without-store", "hello")
        .expect_err("G-11: missing store must refuse send");
    assert_eq!(err.code, rolekit::error::NONE);
    assert!(err.msg.contains("ADP-3"), "got: {}", err.msg);
    let sends_after = read_calls(stub.path())
        .into_iter()
        .filter(|c| c.first().map(String::as_str) == Some("send"))
        .count();
    assert_eq!(sends_after, 0, "G-11: still 0 send calls to daemon");
}

// F-101 part 1: live session turn end asking the owner a question reaches DSK-26 through
// `ShellDaemon::turn_ends` during `rolekit tick`, sends the refusal, and adds 1 `events` row.
#[test]
fn f101_live_paseo_turn_end_question_refused_in_tick_and_recorded_in_events() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster_with_task_worker(&b);
    let stub = tempfile::tempdir().unwrap();
    let bin = stateful_paseo(stub.path());
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.to_str().unwrap()),
    ];

    let sp = b.run_at(T, &["spawn", "--role", "task-worker+x"], &env);
    assert_eq!(sp.code, 0, "spawn failed:\n{}\n{}", sp.out, sp.err);

    // Record a turn end where the live session asks the owner a question outside the desk.
    fs::write(
        stub.path().join("turn.json"),
        json!([
            {"type": "text", "role": "assistant", "text": "Build ready. Reply approve to deploy?"}
        ])
        .to_string(),
    )
    .unwrap();

    let before_events: i64 = b
        .db()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind = 'refused' AND detail_json LIKE '%DSK-26%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let sends_before = read_calls(stub.path())
        .into_iter()
        .filter(|c| c.first().map(String::as_str) == Some("send"))
        .count();

    let tick = b.run_at(T, &["tick"], &env);
    assert_eq!(tick.code, 0, "tick failed:\n{}\n{}", tick.out, tick.err);

    let after_events: i64 = b
        .db()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind = 'refused' AND detail_json LIKE '%DSK-26%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        after_events - before_events,
        1,
        "F-101: DSK-26 turn-end refusal must add 1 events row (before={before_events}, after={after_events})"
    );

    let sends_after: Vec<Vec<String>> = read_calls(stub.path())
        .into_iter()
        .filter(|c| c.first().map(String::as_str) == Some("send"))
        .collect();
    assert_eq!(
        sends_after.len() - sends_before,
        1,
        "F-101: refusal must be sent to the session once"
    );
    assert!(
        sends_after
            .last()
            .unwrap()
            .iter()
            .any(|a| a.contains("DSK-26")),
        "F-101: sent refusal must name DSK-26: {:?}",
        sends_after.last()
    );

    // A second tick with the same unchanged turn text must not send or record a duplicate row.
    let tick2 = b.run_at(T, &["tick"], &env);
    assert_eq!(
        tick2.code, 0,
        "tick 2 failed:\n{}\n{}",
        tick2.out, tick2.err
    );
    let after_second: i64 = b
        .db()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind = 'refused' AND detail_json LIKE '%DSK-26%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        after_second, after_events,
        "F-101: same turn end must not add a duplicate events row"
    );
}

// F-101 part 2: the shipped turn-end hook `hooks/check-turn-end.py` drives `rolekit desk
// check-turn` on a live session's turn text, refusing owner questions with exit 2 (DSK-26)
// and allowing clean turns with exit 0.
#[test]
fn f101_turn_end_hook_refuses_owner_question_and_allows_clean_turn() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster_with_task_worker(&b);
    let sp = b.run_at(T, &["spawn", "--role", "task-worker+x"], &[]);
    assert_eq!(sp.code, 0, "spawn failed:\n{}\n{}", sp.out, sp.err);
    let sid: String = b
        .db()
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key='task-worker+x' AND state='active'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    let hook = repo_root().join("hooks/check-turn-end.py");
    assert!(
        hook.exists(),
        "F-101: shipped turn-end hook must exist at {}",
        hook.display()
    );

    let run_hook = |payload: &str| {
        let mut cmd = Command::new("python3");
        cmd.arg(&hook)
            .arg(payload)
            .env_clear()
            .env("HOME", b.user.path())
            .env("XDG_CONFIG_HOME", b.cfg.path())
            .env("ROLEKIT_HOME", b.path())
            .env("ROLEKIT_NOW", T)
            .env("ROLEKIT_SESSION", &sid)
            .env("ROLEKIT_BIN", env!("CARGO_BIN_EXE_rolekit"));
        cmd.output().expect("run check-turn-end.py")
    };

    // Question to owner -> exit 2 with DSK-26.
    let bad = run_hook(
        &json!({"last_assistant_message": "Done. Reply approve to continue."}).to_string(),
    );
    let bad_code = bad.status.code().unwrap_or(-1);
    let bad_out = String::from_utf8_lossy(&bad.stdout);
    let bad_err = String::from_utf8_lossy(&bad.stderr);
    assert_eq!(
        bad_code, 2,
        "F-101: hook must refuse owner question with exit 2:\nout={bad_out}\nerr={bad_err}"
    );
    assert!(
        bad_out.contains("DSK-26") || bad_err.contains("DSK-26"),
        "F-101: refusal must name DSK-26:\nout={bad_out}\nerr={bad_err}"
    );

    // Clean turn with a URL containing `?` -> exit 0.
    let ok = run_hook(
        &json!({"last_assistant_message": "Checks green at https://example.test/run?id=7."})
            .to_string(),
    );
    assert_eq!(
        ok.status.code().unwrap_or(-1),
        0,
        "F-101: clean turn must pass hook:\nout={}\nerr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
}

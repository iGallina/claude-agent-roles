//! Round-2 fix lane 6: adapters, doctor, outward, triage. Each test drives the `rolekit` binary.
mod common;
use common::Box_;
use serde_json::json;
use std::fs;
use std::path::Path;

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

fn roster(b: &Box_) {
    let v = json!({
        "roles": {
            "worker": {"kind":"ephemeral","provider":"prov","model":"","pool":"build",
                       "scope":"default","unattended":true,"permission_preset":"worker"}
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

/// A stub `paseo`: logs each call, answers `run` with an agent id that is NOT the session id,
/// and lists that agent with the labels given to `run`.
fn stub_paseo(dir: &Path) -> std::path::PathBuf {
    let bin = dir.join("paseo");
    write_exec(
        &bin,
        &format!(
            r#"#!/bin/sh
LOG="{d}/calls.log"
case "$1" in
  --version) echo "0.18.2" ;;
  run)
    printf 'run' >> "$LOG"
    for a in "$@"; do printf '\t%s' "$a" >> "$LOG"; done
    printf '\n' >> "$LOG"
    prev=""
    for a in "$@"; do
      if [ "$prev" = "--env" ]; then echo "${{a#ROLEKIT_SESSION=}}" > "{d}/session.txt"; fi
      prev="$a"
    done
    echo "agent-from-paseo-1" ;;
  ls)
    s=$(cat "{d}/session.txt" 2>/dev/null)
    printf '[{{"id":"agent-from-paseo-1","labels":{{"role":"worker+x","spawned_by_role":"operator","scope":"default","rolekit_session":"%s"}}}}]\n' "$s" ;;
  send)
    printf 'send' >> "$LOG"
    for a in "$@"; do printf '\t%s' "$a" >> "$LOG"; done
    printf '\n' >> "$LOG" ;;
  inspect) echo '{{"id":"agent-from-paseo-1","status":"idle"}}' ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
"#,
            d = dir.display()
        ),
    );
    bin
}

fn calls(dir: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(dir.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\t').map(String::from).collect())
        .collect()
}

#[test]
fn f67_paseo_session_env_equals_the_lease_and_send_has_no_wait() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster(&b);
    let stub = tempfile::tempdir().unwrap();
    let bin = stub_paseo(stub.path());
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.to_str().unwrap()),
    ];
    let r = b.run_at(T, &["spawn", "--role", "worker+x"], &env);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let holder: String = b
        .db()
        .query_row(
            "SELECT holder_session_id FROM leases WHERE role_key='worker+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let all = calls(stub.path());
    let run = all.iter().find(|c| c[0] == "run").expect("a run call");
    assert!(
        run.iter()
            .any(|a| a == &format!("ROLEKIT_SESSION={holder}")),
        "F-67: the child env must carry the lease holder id {holder}: {run:?}"
    );
    assert!(
        !run.windows(2).any(|w| w[0] == "--mode" && w[1] == "worker"),
        "F-67: the rolekit preset name must not go to --mode: {run:?}"
    );
    let send = all.iter().find(|c| c[0] == "send").expect("a send call");
    assert!(
        send.iter().any(|a| a == "--no-wait"),
        "F-67: send needs --no-wait: {send:?}"
    );
    assert!(
        send.iter().any(|a| a == "agent-from-paseo-1"),
        "F-67: send goes to the paseo agent that carries the session label: {send:?}"
    );
}

// ---------- outward, triage, doctor, cli adapter: the same black-box harness ----------

const T_LATER: &str = "2026-01-31T13:00:00Z";

fn count(b: &Box_, sql: &str) -> i64 {
    b.db().query_row(sql, [], |r| r.get(0)).unwrap()
}

fn enqueue_approved(b: &Box_) -> String {
    let p = b.path().join("draft.txt");
    fs::write(&p, "status update\n").unwrap();
    let r = b.run(&[
        "outward",
        "enqueue",
        "--scope",
        "client-a",
        "--channel",
        "fake-mail",
        "--source-rev",
        "rev-1",
        "--payload",
        p.to_str().unwrap(),
    ]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let id = r.out.trim().to_string();
    approve(b, &id);
    id
}

fn approve(b: &Box_, id: &str) {
    let r = b.run(&["outward", "approve", "--id", id, "--source-rev", "rev-1"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
}

#[test]
fn n13_a_second_timeout_after_a_not_sent_reconcile_raises_a_second_alarm() {
    let b = Box_::sandbox();
    let id = enqueue_approved(&b);
    let first = b.run(&["outward", "send", "--id", &id, "--probe", "timeout"]);
    assert!(
        first.out.contains("ALARM OUT-3"),
        "{}{}",
        first.out,
        first.err
    );
    let r = b.run(&["outward", "reconcile", "--id", &id, "--result", "not-sent"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    approve(&b, &id);
    let second = b.run(&["outward", "send", "--id", &id, "--probe", "timeout"]);
    assert!(
        second.out.contains("ALARM OUT-3"),
        "N-13: the second episode must alarm: {}{}",
        second.out,
        second.err
    );
    assert_eq!(
        count(&b, "SELECT COUNT(*) FROM events WHERE kind='alarm_raised'"),
        2
    );
}

#[test]
fn n14_tick_prints_the_alarm_line_once_for_one_episode() {
    let b = Box_::sandbox();
    let id = enqueue_approved(&b);
    let f = b.run_at(
        T,
        &["outward", "send", "--id", &id],
        &[("ROLEKIT_OUTWARD_FAULT", "after-send")],
    );
    assert_ne!(f.code, 0);
    let t = b.run_at(T_LATER, &["tick"], &[]);
    let n = t.out.lines().filter(|l| l.contains("ALARM OUT-3")).count();
    assert_eq!(n, 1, "N-14: one alarm line, got {n}:\n{}", t.out);
}

#[test]
fn f14_the_outward_fault_variable_is_ignored_on_a_live_home() {
    let b = Box_::bare();
    assert_eq!(b.run(&["init"]).code, 0);
    let id = enqueue_approved(&b);
    let g = b.run_at(
        T,
        &["outward", "send", "--id", &id],
        &[("ROLEKIT_OUTWARD_FAULT", "after-send")],
    );
    assert_eq!(
        g.code, 0,
        "F-14: fault acted on a live home: {}{}",
        g.out, g.err
    );
}

#[test]
fn f109_two_top_level_reports_of_one_worker_are_one_group() {
    let b = Box_::sandbox();
    for _ in 0..2 {
        b.db()
            .execute(
                "INSERT INTO messages (kind, from_role, scope, generation, status, created_at)
                 VALUES ('report','worker+x','client-a',1,'queued',?1)",
                [T],
            )
            .unwrap();
    }
    let r = b.run(&["triage", "--json"]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let v: serde_json::Value = serde_json::from_str(r.out.trim()).unwrap();
    assert_eq!(v["groups"].as_array().unwrap().len(), 1, "{}", r.out);
}

#[test]
fn n12_a_key_whose_latest_lease_is_retired_is_not_a_lease_with_no_session() {
    let b = Box_::sandbox();
    for (generation, state) in [(1, "vacant"), (2, "retired")] {
        b.db()
            .execute(
                "INSERT INTO leases (role_key, generation, state, scope) VALUES ('pm+x',?1,?2,'default')",
                rusqlite::params![generation, state],
            )
            .unwrap();
    }
    let r = b.run(&["doctor"]);
    assert!(
        r.out.contains("leases with no session: 0"),
        "N-12:\n{}{}",
        r.out,
        r.err
    );
}

#[test]
fn f63b_cli_runner_child_gets_the_spawn_environment() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    let v = json!({
        "roles": {"worker": {"kind":"ephemeral","provider":"prov","model":"m1","pool":"build",
                  "scope":"default","unattended":true,"permission_preset":"worker"}},
        "provider_model_map": {"prov": {"options": [], "models": ["m1"]}}
    });
    fs::write(b.path().join("roster.json"), v.to_string()).unwrap();
    let out = tempfile::tempdir().unwrap();
    let envf = out.path().join("env.txt");
    let cmd = format!("env > {}; sleep 5", envf.display());
    let r = b.run_at(
        T,
        &["spawn", "--role", "worker+x"],
        &[("ROLEKIT_RUNNER", "cli"), ("ROLEKIT_CLI_CMD", &cmd)],
    );
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let mut env = String::new();
    for _ in 0..50 {
        env = fs::read_to_string(&envf).unwrap_or_default();
        if env.contains("ROLEKIT_SESSION=") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    for want in [
        "ROLEKIT_MODEL=m1",
        "ROLEKIT_PRESET=worker",
        "ROLEKIT_PROMPT_PATH=",
    ] {
        assert!(env.contains(want), "F-63b: {want} missing:\n{env}");
    }
    let prompt = env
        .lines()
        .find_map(|l| l.strip_prefix("ROLEKIT_PROMPT_PATH="))
        .unwrap_or("");
    assert!(!prompt.is_empty(), "F-63b: empty prompt path:\n{env}");
}

#[test]
fn f63b_no_conformance_branch_in_product_adapters() {
    for f in ["src/adapters/mod.rs", "src/adapters/cli/mod.rs"] {
        let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(f)).unwrap();
        for word in ["conformance_probe", "conformance_trigger"] {
            assert!(!text.contains(word), "F-63b: {word} in {f}");
        }
    }
    let b = Box_::sandbox();
    for which in ["fake", "cli"] {
        let r = b.run(&["drill", "adapter", "--conformance", which]);
        assert_eq!(r.code, 0, "{which}: {}{}", r.out, r.err);
    }
}

#[test]
fn n04_a_second_deliver_after_a_crash_sends_nothing_again() {
    let b = Box_::sandbox();
    pool(&b, "build", "prov", 5);
    roster(&b);
    let stub = tempfile::tempdir().unwrap();
    let bin = stub_paseo(stub.path());
    let env = [
        ("ROLEKIT_RUNNER", "paseo"),
        ("ROLEKIT_PASEO_BIN", bin.to_str().unwrap()),
    ];
    let r = b.run_at(T, &["spawn", "--role", "worker+x"], &env);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let p = b.path().join("note.md");
    fs::write(&p, "do the thing").unwrap();
    let s = b.run_at(
        T,
        &[
            "send",
            "--to-role",
            "worker+x",
            "--payload",
            p.to_str().unwrap(),
        ],
        &env,
    );
    assert_eq!(s.code, 0, "{}{}", s.out, s.err);
    let sends = |d: &Path| calls(d).iter().filter(|c| c[0] == "send").count();
    let before = sends(stub.path());
    let mut crash_env = env.to_vec();
    crash_env.push(("ROLEKIT_FAULT_BEFORE_DELIVERY_COMMIT", "1"));
    let first = b.run_at(T, &["deliver"], &crash_env);
    let after_first = sends(stub.path());
    assert_eq!(
        after_first,
        before + 1,
        "the crash run sends once: {}{}",
        first.out,
        first.err
    );
    let second = b.run_at(T, &["deliver"], &env);
    assert_eq!(second.code, 0, "{}{}", second.out, second.err);
    assert_eq!(
        sends(stub.path()),
        after_first,
        "N-04: the delivery id was sent twice"
    );
}

#[test]
fn f71_apply_reaction_is_gone() {
    let text =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/adapters/paseo/mod.rs"))
            .unwrap();
    assert!(!text.contains("fn apply_reaction"), "F-71");
}

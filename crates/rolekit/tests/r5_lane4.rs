//! Round 5, lane 4 (Owner Desk): the red test of H-07, H-18 and H-19. Each test drives the
//! `rolekit` binary offline (temp home, fake adapter). The H-07 gate test uses a LIVE home: the
//! sandbox returns before the admission check.
#[path = "accept/mod_c.rs"]
#[allow(dead_code)]
mod mod_c;
#[path = "common/mod.rs"]
#[allow(dead_code)]
mod common;

use mod_c::Sandbox;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const NOW: &str = "2026-01-31T12:00:00Z";
const ROSTER: &str = r#"{"roles":{
  "owner-desk":{"kind":"perennial","area_required":false,"provider":"default","pool":"default","scope":"default","may_spawn":["task-worker"]},
  "task-worker":{"kind":"ephemeral","provider":"default","pool":"default","scope":"default","may_spawn":[],"parent":"owner-desk","unattended":true,"permission_preset":"task-worker","allowed_two_way":["read","sandbox-test","report"],"done_when":"true"}},
  "provider_model_map":{"default":{"options":[],"models":[]}},
  "desk":{"owner_role":"owner-desk","creators":[],"projects":["proj-a"]}}"#;

struct Out {
    code: i32,
    out: String,
    err: String,
}

impl Out {
    fn all(&self) -> String {
        format!("{}\n{}", self.out, self.err)
    }
}

/// A live home made by `rolekit init`, with the operator token `operator init` writes outside the
/// home. `ROLEKIT_NOW` has no effect on a live home; the shadow tests use a sandbox for their clock.
struct Live {
    home: tempfile::TempDir,
    user: tempfile::TempDir,
    cfg: tempfile::TempDir,
}

impl Live {
    fn new() -> Live {
        let l = Live {
            home: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
            cfg: tempfile::tempdir().unwrap(),
        };
        let init = l.run(&["init"]);
        assert_eq!(init.code, 0, "live init:\n{}", init.all());
        let tok = l.run(&["operator", "init"]);
        assert_eq!(tok.code, 0, "operator init:\n{}", tok.all());
        l
    }

    fn run(&self, args: &[&str]) -> Out {
        let o = Command::new(env!("CARGO_BIN_EXE_rolekit"))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.user.path())
            .env("XDG_CONFIG_HOME", self.cfg.path())
            .env("ROLEKIT_HOME", self.home.path())
            .env("ROLEKIT_RUNNER", "fake")
            .env("ROLEKIT_NOW", NOW)
            .output()
            .expect("spawn rolekit");
        Out {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn write(&self, name: &str, body: &str) -> PathBuf {
        let p = self.home.path().join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home.path().join("rolekit.db")).unwrap()
    }
}

fn create_payload(dir: &Path, name: &str, waiter: &str) -> PathBuf {
    let body = json!({
        "origin_order_id": "ord-7",
        "trigger": {"id": "0"},
        "scope": "client-a",
        "project": "proj-a",
        "decision_kind": "deploy",
        "subject": name,
        "epoch": "ep-1",
        "waiter": waiter,
        "title": format!("Approve {name}"),
        "description": "Deploy the build",
        "options": [{"label": "Approve", "effect": "deploy", "undo": null}],
        "recommended": 0,
        "filter_evidence": "owner-only",
        "evidence_ref": "deploy",
        "source_rev": "rev-1"
    });
    let p = dir.join(format!("{name}.json"));
    std::fs::write(&p, body.to_string()).unwrap();
    p
}

fn refused_rows(db: &rusqlite::Connection) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM events WHERE kind='refused'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn desk_items(db: &rusqlite::Connection) -> i64 {
    db.query_row("SELECT COUNT(*) FROM desk_items", [], |r| r.get(0))
        .unwrap()
}

fn assert_dsk40(r: &mod_c::Run, ctx: &str) {
    assert_eq!(r.code, 2, "{ctx}: expected exit 2\n{}", r.combined());
    let all = r.combined();
    assert!(
        all.contains("refused DSK-40"),
        "{ctx}: no `refused DSK-40` in\n{all}"
    );
    assert!(
        all.contains("valid command") && all.contains("rolekit desk shadow"),
        "{ctx}: no valid command in\n{all}"
    );
}

// ---------------------------------------------------------------- H-07 (first)

#[test]
fn h07_a_waiter_with_a_dummy_trigger_is_checked_for_scope_and_roster() {
    let l = Live::new();
    l.write("roster.json", ROSTER);
    // task-worker+b holds an active lease in another scope.
    l.db()
        .execute(
            "INSERT INTO leases (role_key, generation, state, holder_session_id, scope)
             VALUES ('task-worker+b', 1, 'active', 'agent-b', 'client-b')",
            [],
        )
        .unwrap();

    for (waiter, req) in [
        ("task-worker+b", "DSK-33"),
        ("ghost-role+x", "KEY-4"),
    ] {
        let before = refused_rows(&l.db());
        let p = create_payload(l.home.path(), "h07", waiter);
        let r = l.run(&["desk", "create", "--payload", p.to_str().unwrap()]);
        assert_eq!(r.code, 2, "{waiter}: expected {req}\n{}", r.all());
        assert!(
            r.all().contains(req),
            "{waiter}: no {req} in\n{}",
            r.all()
        );
        assert_eq!(desk_items(&l.db()), 0, "{waiter}: a desk item was written");
        assert_eq!(
            refused_rows(&l.db()),
            before + 1,
            "{waiter}: the create must add one refused row"
        );
    }
}

// ---------------------------------------------------------------- H-18

#[test]
fn h18_shadow_refusals_name_dsk_40_and_a_valid_command() {
    // Advance on a retired list.
    let mut s = Sandbox::new();
    s.init_sandbox();
    let legacy = s.write_file("legacy-retire.json", r#"{"items":[]}"#);
    let l = legacy.to_str().unwrap();
    let sync = ["desk", "shadow", "sync", "--scope", "client-a", "--legacy", l];
    let retire = [
        "desk",
        "shadow",
        "retire-legacy",
        "--scope",
        "client-a",
        "--legacy",
        l,
    ];
    s.run(&sync).assert_ok("first shadow sync");
    s.set_now("2026-02-07T12:00:00Z");
    s.run(&sync).assert_ok("matching shadow sync after one week");
    s.run(&retire).assert_ok("retire the legacy list");
    s.set_now("2026-02-07T12:00:01Z");
    assert_dsk40(&s.run(&sync), "advance on a retired list");

    // A clock that moved back: advance, retire and rollback each refuse.
    let mut back = Sandbox::new();
    back.init_sandbox();
    let legacy = back.write_file("legacy-back.json", r#"{"items":[]}"#);
    let l = legacy.to_str().unwrap();
    back.run(&[
        "desk", "shadow", "sync", "--scope", "client-a", "--legacy", l,
    ])
    .assert_ok("seed the shadow cursor");
    back.set_now("2026-01-31T11:59:59Z");
    let sync = ["desk", "shadow", "sync", "--scope", "client-a", "--legacy", l];
    let retire = [
        "desk",
        "shadow",
        "retire-legacy",
        "--scope",
        "client-a",
        "--legacy",
        l,
    ];
    let rollback = [
        "desk",
        "shadow",
        "rollback",
        "--scope",
        "client-a",
        "--legacy",
        l,
    ];
    assert_dsk40(&back.run(&sync), "advance with a clock that moved back");
    assert_dsk40(&back.run(&retire), "retire with a clock that moved back");
    assert_dsk40(&back.run(&rollback), "rollback with a clock that moved back");
}

#[test]
fn h18_bad_waiter_prints_one_refused_key_3() {
    let s = Sandbox::new();
    s.init_sandbox();
    let p = create_payload(s.home(), "h18-bad-waiter", "BAD_WAITER");
    let r = s.run(&["desk", "create", "--payload", p.to_str().unwrap()]);
    assert_eq!(r.code, 2, "{}", r.combined());
    let all = r.combined();
    assert!(all.contains("refused KEY-3"), "{all}");
    assert_eq!(all.matches("refused").count(), 1, "{all}");
    assert!(!all.contains("refused refused"), "{all}");
}

// ---------------------------------------------------------------- H-19

fn assert_ceiling(out: &str, want: u32) {
    let line = format!("inflow_ceiling {want}");
    assert!(
        out.lines().any(|l| l.trim() == line),
        "status must print `{line}`:\n{out}"
    );
}

fn roster_with_caps(throughput: f64, share: f64) -> String {
    let mut v: Value = serde_json::from_str(ROSTER).unwrap();
    v["desk"]["caps"] = json!({
        "owner_throughput_per_day": throughput,
        "owner_share": share
    });
    v.to_string()
}

#[test]
fn h19_status_prints_the_ceiling_from_the_roster_caps() {
    let s = Sandbox::new();
    s.init_sandbox();
    assert_ceiling(&s.run(&["status"]).out, 10);

    s.write_file("roster.json", &roster_with_caps(6.0, 0.5));
    let st = s.run(&["status"]);
    st.assert_ok("status with roster caps");
    assert_ceiling(&st.out, 12);
}
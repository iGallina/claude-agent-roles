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
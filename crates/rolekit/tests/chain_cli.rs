//! The chain through the real binary: `chain start` from a session with a lease, the child's
//! `report`, then `tick`. A sandbox home and the fake runner; no scripted probe.
use rolekit::leases::{self, Bind};
use rolekit::runner::{Fake, Runner};
use std::path::Path;
use std::process::{Command, Output};

fn rolekit(home: &Path, session: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
    c.args(args)
        .env("ROLEKIT_HOME", home)
        .env_remove("ROLEKIT_SESSION")
        .env_remove("ROLEKIT_RUNNER");
    if let Some(s) = session {
        c.env("ROLEKIT_SESSION", s);
    }
    c.output().unwrap()
}

fn ok(o: &Output) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(o.status.success(), "{text}");
    text
}

#[test]
fn chain_start_then_tick_opens_the_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    ok(&rolekit(&home, None, &["init", "--sandbox"]));
    // The owner needs a `may_spawn` edge to the child role, and the step models a listing.
    std::fs::write(
        home.join("roster.json"),
        r#"{"roles": {
            "pm": {"kind": "perennial", "may_spawn": ["task-worker"]},
            "task-worker": {"kind": "ephemeral", "parent": "pm", "may_spawn": []}
        },
        "provider_model_map": {"provider-a": {"options": [], "models": ["model-w", "model-r"]}}}"#,
    )
    .unwrap();
    let owner = Fake::persisted(&home).unwrap().spawn(&[]).unwrap();
    let conn = rolekit::ledger::open(&home).unwrap();
    let bind = Bind {
        role_key: "pm+x",
        session_id: &owner,
        spawned_by_role: None,
        reply_to_role: None,
        scope: "s",
    };
    leases::bind(&conn, &bind, "2026-01-31T12:00:00Z").unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "do the task").unwrap();
    let verdict = dir.path().join("verdict");
    let line = |worker: &str| {
        rolekit(
            &home,
            Some(&owner),
            &[
                "chain",
                "start",
                "--id",
                "c1",
                "--repo",
                ".",
                "--branch",
                "feat",
                "--brief",
                brief.to_str().unwrap(),
                "--verdict",
                verdict.to_str().unwrap(),
                "--worker",
                worker,
                "--reviewer",
                "provider-a/model-r",
            ],
        )
    };
    let refused = line("provider-a");
    assert!(
        !refused.status.success(),
        "a step without a model is refused"
    );
    ok(&line("provider-a/model-w"));
    let child = leases::active(&conn, "task-worker+c1")
        .unwrap()
        .unwrap()
        .holder_session_id
        .unwrap();
    ok(&rolekit(
        &home,
        Some(&child),
        &["report", "--status", "DONE"],
    ));
    ok(&rolekit(&home, None, &["tick"]));
    assert!(
        leases::active(&conn, "task-worker+c1-r0")
            .unwrap()
            .is_some()
    );
}

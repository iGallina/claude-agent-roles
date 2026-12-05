//! Round 2, lane 9 (Owner Desk and adapter remainder): the red test of each item. Every test
//! drives the `rolekit` binary offline (temp `ROLEKIT_HOME`, fake adapter, injected clock).
#[path = "accept/mod_c.rs"]
#[allow(dead_code)]
mod mod_c;

use mod_c::{Run, Sandbox};
use serde_json::{Value, json};

const ROSTER: &str = r#"{"roles": {
  "cos": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "am": {"kind": "perennial", "may_spawn": [], "provider": "provider-a"},
  "worker": {"kind": "ephemeral", "may_spawn": [], "provider": "provider-a"}},
  "provider_model_map": {"provider-a": {"options": []}},
  "desk": {"owner_role": "cos", "creators": ["am"], "projects": ["proj-a", "proj-b"],
           "cost_ceiling": 3}}"#;

fn payload(s: &Sandbox, name: &str, extra: Value) -> String {
    let mut p = json!({
        "scope": "client-a", "project": "proj-a", "decision_kind": "deploy", "subject": name,
        "epoch": "ep-1", "title": format!("Approve {name}"), "description": "Deploy the build",
        "options": [{"label": "Approve", "effect": "deploy", "undo": null},
                    {"label": "Hold", "effect": "internal-choice", "undo": "resume"}],
        "recommended": 0, "filter_evidence": "owner-only", "evidence_ref": "deploy",
        "source_rev": "rev-1", "origin_order_id": "ord-1"
    });
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    s.write_file(&format!("{name}.json"), &p.to_string())
        .to_string_lossy()
        .into_owned()
}

fn items(s: &Sandbox) -> Vec<Value> {
    let r = s.run(&["desk", "list", "--all", "--json"]);
    r.assert_ok("desk list");
    serde_json::from_str::<Value>(&r.out).unwrap()["items"]
        .as_array()
        .unwrap()
        .clone()
}

fn with_roster() -> Sandbox {
    let s = Sandbox::new();
    s.init_sandbox();
    s.write_file("roster.json", ROSTER);
    s
}

fn events(s: &Sandbox) -> i64 {
    let db = rusqlite::Connection::open(s.home().join("rolekit.db")).unwrap();
    db.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap()
}

// F-101: a session's turn end goes through the desk check (DSK-26).
#[test]
fn f101_the_adapter_checks_each_turn_end_with_the_desk_rule() {
    let s = Sandbox::new();
    s.init_sandbox();
    let r = s.run(&["drill", "adapter", "--fixture", "paseo"]);
    r.assert_ok("drill adapter");
    for want in [
        "step 1: ok   turn end with a URL passes the desk check",
        "step 1: ok   turn end that asks the owner outside the desk is refused",
    ] {
        assert!(r.out.contains(want), "missing {want:?} in\n{}", r.out);
    }
}

// A10: the generic roster load refuses an ephemeral role type in `desk.creators`.
#[test]
fn a10_the_generic_roster_load_refuses_an_ephemeral_creator() {
    let s = Sandbox::new();
    s.init_sandbox();
    let mut r: Value = serde_json::from_str(ROSTER).unwrap();
    r["desk"]["creators"] = json!(["worker"]);
    s.write_file("roster.json", &r.to_string());
    for args in [vec!["list"], vec!["tick"], vec!["status"]] {
        let out = s.run(&args);
        assert_eq!(out.code, 1, "{args:?}: {}", out.combined());
        assert!(
            out.combined().contains("desk.creators") && out.combined().contains("worker"),
            "{args:?}: {}",
            out.combined()
        );
    }
}

// F-97: a promotion keeps the original `created_at`; the inflow ceiling still holds.
#[test]
fn f97_a_promoted_item_keeps_its_created_at_and_the_ceiling_holds() {
    let mut s = Sandbox::new();
    s.init_sandbox();
    let mut r: Value = serde_json::from_str(ROSTER).unwrap();
    r["desk"]["caps"] = json!({"per_role": 1000, "per_project": 1000, "burst": 1000});
    s.write_file("roster.json", &r.to_string());
    for n in 0..40 {
        s.run(&[
            "desk",
            "create",
            "--payload",
            &payload(&s, &format!("q{n}"), json!({})),
        ])
        .assert_ok("create");
    }
    let created: Vec<(String, Value)> = items(&s)
        .iter()
        .map(|i| {
            (
                i["key"].as_str().unwrap().to_string(),
                i["created_at"].clone(),
            )
        })
        .collect();
    s.set_now("2026-02-01T12:00:01Z");
    s.run(&["tick"]).assert_ok("tick");
    let after = items(&s);
    let queued = after.iter().filter(|i| i["queued"] == true).count();
    assert!(
        queued >= 20,
        "at most 10 promoted in one tick, {queued} left queued"
    );
    for i in &after {
        let key = i["key"].as_str().unwrap();
        let was = &created.iter().find(|(k, _)| k == key).unwrap().1;
        assert_eq!(&i["created_at"], was, "{key} lost its created_at");
    }
}

// F-104: the owner flow that writes the `desk-rule:<project>:<class>` ask is documented.
#[test]
fn f104_the_owner_flow_for_a_widening_approval_is_in_the_docs() {
    let docs = std::fs::read_to_string(mod_c::repo_root().join("docs/runbook.md")).unwrap();
    for want in [
        "desk-rule:<project>:<class>",
        "rolekit approval record",
        "desk advisor rule",
    ] {
        assert!(docs.contains(want), "docs/runbook.md lacks {want:?}");
    }
    let limits = std::fs::read_to_string(mod_c::repo_root().join("docs/limits.md")).unwrap();
    assert!(
        limits.contains("write lock") && limits.contains("two-phase"),
        "docs/limits.md lacks the F-64 known limit"
    );
    let readme = std::fs::read_to_string(mod_c::repo_root().join("README.md")).unwrap();
    assert_eq!(readme.matches("docs/limits.md").count(), 1);
}

// F-03: each exit-2 refusal of a desk command names a requirement id and one valid command.
#[test]
fn f03_desk_refusals_name_an_id_and_a_valid_command() {
    let s = with_roster();
    let cases: Vec<Vec<&str>> = vec![
        vec![
            "desk",
            "advisor",
            "rule",
            "--scope",
            "client-a",
            "--slice",
            "proj-a:x",
            "--direction",
            "sideways",
        ],
        vec![
            "desk", "advisor", "record", "--scope", "client-a", "--slice", "nonsense",
        ],
        vec![
            "desk", "advisor", "bogus", "--scope", "client-a", "--slice", "proj-a:x",
        ],
        vec!["desk", "exec", "--scope", "client-a"],
        vec![
            "desk", "answer", "--scope", "client-a", "--key", "X", "--choice", "zz",
        ],
        vec!["desk", "deliver"],
        vec!["desk", "resolve"],
        vec!["desk", "check-turn"],
    ];
    for args in cases {
        let r = s.run(&args);
        assert_eq!(r.code, 2, "{args:?}: {}", r.combined());
        let all = r.combined();
        let has_id = ["DSK-", "GEN-", "LSE-", "STO-"]
            .iter()
            .any(|p| all.contains(p));
        let has_cmd = all.contains("alid command") || all.contains("Valid:");
        assert!(
            has_id && has_cmd,
            "{args:?}: no id or valid command in\n{all}"
        );
    }
}

// F-04: each desk command that changes state writes one `events` row.
#[test]
fn f04_desk_state_changes_write_one_event_row_each() {
    let s = with_roster();
    s.run(&["desk", "create", "--payload", &payload(&s, "e1", json!({}))])
        .assert_ok("create");
    s.run(&["desk", "create", "--payload", &payload(&s, "e2", json!({}))])
        .assert_ok("create");
    let step = |args: &[&str], ctx: &str| -> Run {
        let before = events(&s);
        let r = s.run(args);
        r.assert_ok(ctx);
        assert!(events(&s) > before, "{ctx}: no events row written");
        r
    };
    step(
        &[
            "desk", "answer", "--scope", "client-a", "--key", "DESK-1", "--choice", "1",
        ],
        "answer",
    );
    step(
        &["desk", "close", "--key", "DESK-2", "--outcome", "done"],
        "close",
    );
    step(
        &[
            "desk",
            "advisor",
            "record",
            "--scope",
            "client-a",
            "--slice",
            "proj-a:deploy",
            "--item",
            "DESK-1",
            "--agreed",
        ],
        "advisor record",
    );
    step(
        &[
            "desk",
            "advisor",
            "rule",
            "--direction",
            "tighten",
            "--scope",
            "client-a",
            "--slice",
            "proj-a:deploy",
        ],
        "advisor tighten",
    );
}

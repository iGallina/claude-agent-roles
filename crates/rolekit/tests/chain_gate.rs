//! Admission of the chain children (review finding 1), through the real binary: roster edges,
//! provider and model of each step, pools at start and in the middle of a chain, the desk gate.
#![allow(dead_code)]

#[path = "accept/mod_a.rs"]
mod mod_a;

use mod_a::{Run, Sandbox};
use rusqlite::Connection;
use serde_json::json;

const LATER: &str = "2099-01-01T00:00:00Z";

/// A sandbox whose roster lets `pm` spawn the two child roles; `worker` may spawn nothing.
fn sandbox(extra: serde_json::Value) -> (Sandbox, String) {
    let s = Sandbox::new();
    let child =
        json!({"kind": "ephemeral", "parent": "pm", "may_spawn": [], "provider": "provider-a"});
    let mut doc = json!({
        "roles": {
            "pm": {"kind": "perennial", "may_spawn": ["worker", "reviewer"], "provider": "provider-a"},
            "worker": child.clone(),
            "reviewer": child
        },
        "provider_model_map": {
            "provider-a": {"options": [], "models": ["model-w", "model-r"]},
            "provider-b": {"options": [], "models": ["model-b"]}
        }
    });
    merge(&mut doc, extra);
    std::fs::write(s.home().join("roster.json"), doc.to_string()).unwrap();
    let pm = s.bind("pm+x");
    (s, pm)
}

fn merge(into: &mut serde_json::Value, from: serde_json::Value) {
    match (into, from) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k).or_insert(serde_json::Value::Null), v);
            }
        }
        (_, serde_json::Value::Null) => {}
        (a, b) => *a = b,
    }
}

fn start(s: &Sandbox, session: &str, reviewer: &str) -> Run {
    let brief = s.file("brief.md", "do the task");
    let verdict = s.cwd().join("verdict");
    s.as_session(
        session,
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
            &brief,
            "--verdict",
            verdict.to_str().unwrap(),
            "--worker",
            "provider-a/model-w",
            "--reviewer",
            reviewer,
            "--worker-role",
            "worker",
            "--reviewer-role",
            "reviewer",
        ],
    )
}

fn pool(s: &Sandbox, name: &str, provider: &str, limit: &str) {
    s.ok(&[
        "pool",
        "upsert",
        name,
        "--provider",
        provider,
        "--scope",
        "default",
        "--allowed-scopes",
        "default",
        "--wip-limit",
        limit,
    ]);
}

fn count(s: &Sandbox, sql: &str) -> i64 {
    Connection::open(s.store())
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn refused(s: &Sandbox, r: &Run, code: &str) {
    assert_ne!(r.code, 0, "expected {code}: {}", r.all());
    assert!(r.all().contains(code), "expected {code}: {}", r.all());
    assert_eq!(count(s, "SELECT COUNT(*) FROM chains"), 0);
    assert_eq!(
        count(s, "SELECT COUNT(*) FROM leases WHERE role_key <> 'pm+x'"),
        0
    );
}

fn done(s: &Sandbox, key: &str) {
    let sid = s.sessions(&[&format!("role={key}")]).pop().unwrap();
    let r = s.as_session(&sid, &["report", "--status", "DONE"]);
    assert_eq!(r.code, 0, "{}", r.all());
}

fn states(s: &Sandbox) -> String {
    Connection::open(s.store())
        .unwrap()
        .query_row(
            "SELECT group_concat(kind || ':' || state, ' ') FROM chain_steps",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

const WAKES: &str = "SELECT COUNT(*) FROM messages WHERE to_role = 'pm+x'";

#[test]
fn a_caller_with_no_may_spawn_edge_cannot_start_a_chain() {
    let (s, _) = sandbox(json!({}));
    let worker = s.bind("worker+t1");
    let r = start(&s, &worker, "provider-a/model-r");
    assert!(r.all().contains("SPN-1"), "{}", r.all());
    assert_eq!(count(&s, "SELECT COUNT(*) FROM chains"), 0);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM leases"), 2);
}

#[test]
fn a_model_that_the_step_provider_does_not_list_is_refused_at_start() {
    let (s, pm) = sandbox(json!({}));
    refused(&s, &start(&s, &pm, "provider-a/model-zz"), "SPN-3");
}

#[test]
fn a_role_pool_of_another_provider_is_refused_at_start() {
    let (s, pm) = sandbox(json!({"roles": {"reviewer": {"pool": "pool-b"}}}));
    pool(&s, "pool-a", "provider-a", "5");
    pool(&s, "pool-b", "provider-b", "5");
    refused(&s, &start(&s, &pm, "provider-a/model-r"), "SPN-4");
}

#[test]
fn a_full_or_closed_pool_is_refused_at_start() {
    let (s, pm) = sandbox(json!({}));
    pool(&s, "pool-a", "provider-a", "0");
    refused(&s, &start(&s, &pm, "provider-a/model-r"), "SPN-6");
    pool(&s, "pool-a", "provider-a", "5");
    s.ok(&["pool", "close", "pool-a", "--until", LATER]);
    refused(&s, &start(&s, &pm, "provider-a/model-r"), "SPN-4");
}

#[test]
fn a_child_holds_a_pool_slot_and_its_end_frees_it_for_the_next_step() {
    let (s, pm) = sandbox(json!({}));
    pool(&s, "pool-a", "provider-a", "1");
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM pool_leases WHERE role_key = 'worker+c1'"
        ),
        1
    );
    done(&s, "worker+c1");
    s.ok(&["tick"]);
    assert_eq!(states(&s), "worker:closed reviewer:open");
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM pool_leases WHERE role_key = 'reviewer+c1-r0'"
        ),
        1
    );
}

#[test]
fn a_full_pool_in_the_middle_keeps_the_step_pending_until_there_is_room() {
    let (s, pm) = sandbox(json!({}));
    pool(&s, "pool-a", "provider-a", "1");
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    pool(&s, "pool-a", "provider-a", "0");
    done(&s, "worker+c1");
    s.ok(&["tick"]);
    s.ok(&["tick"]);
    assert_eq!(states(&s), "worker:closed reviewer:pending");
    assert_eq!(count(&s, WAKES), 0);
    pool(&s, "pool-a", "provider-a", "1");
    s.ok(&["tick"]);
    assert_eq!(states(&s), "worker:closed reviewer:open");
}

#[test]
fn a_pool_that_stays_closed_past_the_deadline_wakes_the_owner_with_the_refusal() {
    let (s, pm) = sandbox(json!({}));
    pool(&s, "pool-a", "provider-a", "1");
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    s.ok(&["pool", "close", "pool-a", "--until", "2199-01-01T00:00:00Z"]);
    done(&s, "worker+c1");
    s.ok(&["tick"]);
    assert_eq!(count(&s, WAKES), 0);
    s.ok(&["tick", "--now", LATER]);
    assert_eq!(count(&s, WAKES), 1);
    let file: String = Connection::open(s.store())
        .unwrap()
        .query_row(
            "SELECT payload_path FROM messages WHERE to_role = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let text = std::fs::read_to_string(file).unwrap();
    assert!(
        text.contains("SPN-4") && text.contains("closed until"),
        "{text}"
    );
}

#[test]
fn the_desk_gate_refuses_a_chain_start() {
    let (s, pm) = sandbox(json!({"desk": {
        "owner_role": "pm", "creators": [], "projects": ["proj-a"], "caps": {"burst": 1}
    }}));
    for n in 1..=2 {
        let item = json!({
            "scope": "default", "project": "proj-a", "decision_kind": "deploy",
            "subject": format!("item-{n}"), "epoch": "ep-1",
            "title": format!("Approve item-{n}"), "description": "Deploy",
            "options": [
                {"label": "Approve", "effect": "deploy", "undo": null},
                {"label": "Hold", "effect": "internal-choice", "undo": "resume"}
            ],
            "recommended": 0, "filter_evidence": "owner-only", "evidence_ref": "deploy",
            "source_rev": "rev-1", "origin_order_id": "ord-1"
        });
        let p = s.file(&format!("desk-{n}.json"), &item.to_string());
        s.ok(&["desk", "create", "--payload", &p]);
    }
    refused(&s, &start(&s, &pm, "provider-a/model-r"), "DSK-7");
}

#[test]
fn a_done_child_whose_done_when_fails_wakes_the_owner_and_is_not_archived() {
    let (s, pm) = sandbox(json!({"roles": {"worker": {"done_when": "exit 3"}}}));
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    done(&s, "worker+c1");
    s.ok(&["tick"]);
    assert_eq!(states(&s), "worker:closed");
    assert_eq!(count(&s, WAKES), 1);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM leases WHERE role_key = 'worker+c1' AND state = 'active'"
        ),
        1
    );
    assert_eq!(s.sessions(&["role=worker+c1"]).len(), 1);
}

#[test]
fn a_done_child_whose_done_when_passes_goes_on() {
    let (s, pm) = sandbox(json!({"roles": {"worker": {"done_when": "test -f roster.json"}}}));
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    done(&s, "worker+c1");
    s.ok(&["tick"]);
    assert_eq!(states(&s), "worker:closed reviewer:open");
}

const CHILD_LIVE: &str =
    "SELECT COUNT(*) FROM leases WHERE role_key = 'worker+c1' AND state = 'active'";
const UNREAD: &str =
    "SELECT COUNT(*) FROM messages WHERE to_role = 'chain+c1' AND status = 'queued'";

fn wake_file(s: &Sandbox) -> String {
    let file: String = Connection::open(s.store())
        .unwrap()
        .query_row(
            "SELECT payload_path FROM messages WHERE to_role = 'pm+x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::read_to_string(file).unwrap()
}

fn cancel(s: &Sandbox, session: &str) -> Run {
    s.as_session(session, &["chain", "cancel", "--id", "c1"])
}

#[test]
fn a_late_report_is_not_read_and_the_owner_cancels_the_child_the_wake_names() {
    let (s, pm) = sandbox(json!({}));
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    s.ok(&["tick", "--now", LATER]);
    let text = wake_file(&s);
    for part in [
        "reason: deadline",
        "step: worker",
        "child: worker+c1",
        "rolekit chain cancel --id c1",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(count(&s, CHILD_LIVE), 1);
    done(&s, "worker+c1");
    s.ok(&["tick"]);
    assert_eq!(
        (count(&s, WAKES), states(&s).as_str()),
        (1, "worker:closed")
    );
    assert_eq!(count(&s, UNREAD), 1);

    let other = s.bind("pm+y");
    let r = cancel(&s, &other);
    assert_ne!(r.code, 0, "{}", r.all());
    assert!(r.all().contains("GEN-6"), "{}", r.all());
    assert_eq!(count(&s, CHILD_LIVE), 1);

    let r = cancel(&s, &pm);
    assert_eq!(r.code, 0, "{}", r.all());
    assert_eq!((count(&s, CHILD_LIVE), count(&s, UNREAD)), (0, 0));
    assert_eq!(s.sessions(&["role=worker+c1"]).len(), 0);
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM chains WHERE state = 'cancelled'"),
        1
    );
}

#[test]
fn a_cancel_of_a_running_chain_stops_its_child_and_wakes_nobody() {
    let (s, pm) = sandbox(json!({}));
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    let r = cancel(&s, &pm);
    assert_eq!(r.code, 0, "{}", r.all());
    s.ok(&["tick", "--now", LATER]);
    assert_eq!((count(&s, CHILD_LIVE), count(&s, WAKES)), (0, 0));
    assert_eq!(states(&s), "worker:closed");
}

#[test]
fn the_wake_of_a_child_that_reported_blocked_names_its_row() {
    let (s, pm) = sandbox(json!({}));
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    let sid = s.sessions(&["role=worker+c1"]).pop().unwrap();
    assert_eq!(
        s.as_session(&sid, &["report", "--status", "BLOCKED"]).code,
        0
    );
    let row = count(&s, "SELECT id FROM messages WHERE to_role = 'chain+c1'");
    s.ok(&["tick"]);
    assert!(
        wake_file(&s).contains(&format!("row: {row}\n")),
        "{}",
        wake_file(&s)
    );
}

/// The runner puts the child on the account that the labels name: it must be the bound pool.
#[test]
fn a_child_carries_the_label_of_the_pool_it_holds() {
    let (s, pm) = sandbox(json!({}));
    pool(&s, "pool-a", "provider-a", "5");
    assert_eq!(start(&s, &pm, "provider-a/model-r").code, 0);
    assert_eq!(s.sessions(&["role=worker+c1", "pool=pool-a"]).len(), 1);
}

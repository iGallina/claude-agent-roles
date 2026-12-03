use super::Sandbox;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;

#[test]
#[ignore = "pending: spawn"]
fn pre_1_generates_one_preset_per_role_from_the_door_table() {
    let s = Sandbox::new();
    let roles = json!({"worker":{"kind":"ephemeral"},"pm":{"kind":"perennial"}});
    fs::write(
        s.home().join("roster.json"),
        json!({"roles":roles}).to_string(),
    )
    .unwrap();
    let out = s.home().join("generated");
    s.success(&["preset", "generate", "--out", out.to_str().unwrap()]);
    let mut presets = BTreeMap::new();
    for file in fs::read_dir(out).unwrap() {
        let data: Value = serde_json::from_slice(&fs::read(file.unwrap().path()).unwrap()).unwrap();
        assert!(
            presets
                .insert(data["role"].as_str().unwrap().to_owned(), data)
                .is_none()
        );
    }
    assert_eq!(
        presets.keys().map(String::as_str).collect::<Vec<_>>(),
        ["pm", "worker"]
    );
    for data in presets.values() {
        let allow = data["allow"].as_array().unwrap();
        let approval = data["require_approval"].as_array().unwrap();
        assert!(allow.iter().any(|r| r["effector"] == "read"));
        assert!(
            allow
                .iter()
                .all(|r| r["door"] == "two-way" && r["effector"] != "deploy")
        );
        assert!(
            approval
                .iter()
                .any(|r| r["effector"] == "deploy" && r["door"] == "one-way")
        );
    }
}

#[test]
#[ignore = "pending: spawn"]
fn pre_2_overdue_prompt_reports_exact_call_once_to_parent() {
    let s = Sandbox::new();
    let worker = s.bind("worker+build", "pm+review");
    let call = "deploy sample --region west";
    let prompt = json!({"session_id":worker,"role_key":"worker+build","reply_to_role":"pm+review",
        "scope":"sandbox","generation":1,"exact_call":call,"opened_at":"2026-01-31T12:00:00Z"});
    fs::write(
        s.home().join("open-prompts.json"),
        json!([prompt]).to_string(),
    )
    .unwrap();
    let reports = "SELECT payload_path FROM messages WHERE kind='report' AND from_role='worker+build' AND to_role='pm+review'";
    s.success(&["tick", "--now", "2026-01-31T12:10:00Z"]);
    assert!(s.sql(reports).is_empty());
    for now in ["2026-01-31T12:10:01Z", "2026-01-31T12:11:00Z"] {
        s.success(&["tick", "--now", now]);
        let rows = s.sql(reports);
        assert_eq!(rows.lines().count(), 1);
        let body = fs::read_to_string(s.home().join(rows)).unwrap();
        assert!(body.contains("BLOCKED") && body.contains(call), "{body}");
    }
}

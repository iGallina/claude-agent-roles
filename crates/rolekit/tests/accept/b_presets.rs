use super::Sandbox;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;

#[test]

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
fn pre_2_overdue_prompt_reports_exact_call_once_to_parent() {
    let s = Sandbox::new();
    let worker = s.bind("worker+build", "pm+review");
    let call = "deploy sample --region west";
    let fake_path = s.home().join("fake-runner.json");
    let set_prompt = |age_secs: u64| {
        let mut doc: Value =
            serde_json::from_str(&fs::read_to_string(&fake_path).unwrap()).unwrap();
        doc["agents"][&worker]["open_prompt_age_secs"] = json!(age_secs);
        doc["agents"][&worker]["open_prompt_call"] = json!(call);
        fs::write(&fake_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    };
    let reports = "SELECT payload_path FROM messages WHERE kind='report' AND report_state='BLOCKED' AND from_role='worker+build' AND to_role='pm+review'";
    set_prompt(600);
    s.success(&["tick", "--now", "2026-01-31T12:10:00Z"]);
    assert!(s.sql(reports).is_empty());
    for (age, now) in [(601, "2026-01-31T12:10:01Z"), (660, "2026-01-31T12:11:00Z")] {
        set_prompt(age);
        s.success(&["tick", "--now", now]);
        let rows = s.sql(reports);
        assert_eq!(rows.lines().count(), 1);
        let body = fs::read_to_string(s.home().join(rows)).unwrap();
        assert!(body.contains("BLOCKED") && body.contains(call), "{body}");
    }
}

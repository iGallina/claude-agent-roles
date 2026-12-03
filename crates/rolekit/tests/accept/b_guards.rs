use super::Sandbox;
use std::path::Path;
use std::process::{Command, Output};

fn denied(output: Output) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn grd_1_check_is_repeatable_and_leaves_store_untouched() {
    let s = Sandbox::new();
    let before = s.sql(".dump");
    for _ in 0..2 {
        assert!(s.success(&["check", "git", "status"]).starts_with("allow"));
        let refusal = denied(s.run(&["check", "deploy", "prod"]));
        assert!(
            refusal.contains("deny") && refusal.contains("rolekit ask"),
            "{refusal}"
        );
    }
    assert_eq!(s.sql(".dump"), before);
}

#[test]

fn grd_2_runtime_guard_opens_one_wait_for_parent() {
    let s = Sandbox::new();
    let worker = s.bind("worker+build", "pm+review");
    let result = s
        .command(&["guard", "deploy", "prod"])
        .env("ROLEKIT_SESSION", &worker)
        .output()
        .unwrap();
    let refusal = denied(result);
    let id = s
        .sql("SELECT id FROM messages WHERE kind='ask' AND door='one-way' AND to_role='pm+review'");
    assert!(
        id.parse::<u64>().is_ok(),
        "expected one WAIT row, got {id:?}"
    );
    assert!(refusal.contains(&format!("WAIT ASK-{id}")), "{refusal}");
    // F-48: repeating the denied guard call reuses the same WAIT row.
    let second = s
        .command(&["guard", "deploy", "prod"])
        .env("ROLEKIT_SESSION", &worker)
        .output()
        .unwrap();
    let refusal2 = denied(second);
    assert!(refusal2.contains(&format!("WAIT ASK-{id}")), "{refusal2}");
    let count = s.sql("SELECT COUNT(*) FROM messages WHERE kind='ask' AND door='one-way'");
    assert_eq!(count, "1", "expected 1 deduplicated WAIT row, got {count}");
}

#[test]
fn grd_3_hook_denies_bare_create_and_names_admitted_command() {
    let s = Sandbox::new();
    let hook = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hooks/deny-bare-spawn.py");
    let invoke = |json: &str| {
        Command::new("python3")
            .arg(&hook)
            .arg(json)
            .current_dir(s.home())
            .env_clear()
            .output()
            .unwrap()
    };
    let refusal = denied(invoke(r#"{"tool_name":"create_agent","tool_input":{}}"#));
    assert!(
        refusal.contains("GRD-3") && refusal.contains("rolekit spawn --role"),
        "{refusal}"
    );
    assert!(
        invoke(
            r#"{"tool_name":"Bash","tool_input":{"command":"rolekit spawn --role worker+build"}}"#
        )
        .status
        .success()
    );
    // F-43: comment bypass and `paseo run` are denied.
    assert!(
        denied(invoke(
            r#"{"tool_name":"Bash","tool_input":{"command":"paseo agent create x # rolekit spawn"}}"#
        ))
        .contains("GRD-3")
    );
    assert!(
        denied(invoke(
            r#"{"tool_name":"Bash","tool_input":{"command":"paseo run --label role=cos hi"}}"#
        ))
        .contains("GRD-3")
    );
}

#[test]

fn grd_4_leak_hit_changes_push_guard_decision() {
    let s = Sandbox::new();
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path().to_str().unwrap();
    let args = ["push-guard", "--repo", path, "--branch", "feature/build"];
    assert!(s.success(&args).contains("allow"));
    // Synthetic scanner input assembled at runtime so the repository scan stays clean.
    let sample = ["fixture", "@", "example.invalid"].concat();
    std::fs::write(repo.path().join("notes.txt"), sample).unwrap();
    assert!(denied(s.run(&args)).contains("GRD-4"));
}

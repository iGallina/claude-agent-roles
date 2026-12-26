//! What the `paseo` adapter reads of a session for the watch rules: its permission prompts, the
//! open tool calls of the turn and the prompt timeline, from the agent record and the transcript.
use rolekit::adapters::paseo::{Daemon, ShellDaemon};
use rolekit::digest::watch::Record;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn paseo(dir: &Path, permits: &str) -> String {
    let at = dir.join("paseo");
    let body = format!(
        "#!/bin/sh\n[ \"$1\" = ls ] && echo '[]' && exit 0\n[ \"$1\" = permit ] && echo '{permits}' && exit 0\nexit 1\n"
    );
    std::fs::write(&at, body).unwrap();
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    at.display().to_string()
}

fn home(status: &str, transcript: &[&str]) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join(".paseo/agents/work-repo");
    std::fs::create_dir_all(&agents).unwrap();
    let record = format!(
        r#"{{"title":"Coordinator","cwd":"/work/repo","lastStatus":"{status}","lastActivityAt":"2026-01-31T12:00:00.500Z",
            "attentionReason":"permission","attentionTimestamp":"2026-01-31T11:50:00Z","persistence":{{"sessionId":"t1"}}}}"#
    );
    std::fs::write(agents.join("s1.json"), record).unwrap();
    let projects = home.path().join(".claude-other/projects/-work-repo");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(projects.join("t1.jsonl"), transcript.join("\n")).unwrap();
    home
}

const PROMPT: &str = r#"{"type":"user","uuid":"u1","timestamp":"2026-01-31T11:00:00Z","message":{"content":"ship the widget"}}"#;
const CALL: &str = r#"{"type":"assistant","timestamp":"2026-01-31T11:00:05.123Z","message":{"content":[{"type":"tool_use","id":"c1","name":"Bash","input":{"command":"make"}},{"type":"tool_use","id":"c2","name":"Agent","input":{}},{"type":"tool_use","id":"c3","name":"Read","input":{"file_path":"/a"}}]}}"#;
const RESULT: &str = r#"{"type":"user","timestamp":"2026-01-31T11:00:06Z","message":{"content":[{"type":"tool_result","tool_use_id":"c3"}]}}"#;
const SIDE: &str = r#"{"type":"user","isSidechain":true,"timestamp":"2026-01-31T11:00:07Z","message":{"content":"inner"}}"#;
const BLOCKED: &str = r#"{"type":"system","uuid":"b1","timestamp":"2026-01-31T11:30:00Z","content":"UserPromptSubmit operation blocked by hook:\nwrong account\nOriginal prompt: deploy it"}"#;
const LIMIT: &str = r#"{"type":"assistant","error":"rate_limit","isApiErrorMessage":true,"message":{"content":"limit"}}"#;

#[test]
fn a_running_turn_shows_its_open_calls_and_its_permission_prompt() {
    let home = home("running", &[PROMPT, CALL, RESULT, SIDE]);
    let dir = tempfile::tempdir().unwrap();
    let permits =
        r#"[{"id":"p1","agentId":"s1","name":"Bash"},{"id":"p2","agentId":"other","name":"Bash"}]"#;
    let daemon = ShellDaemon::new(&paseo(dir.path(), permits)).with_user_home(home.path());
    let view = daemon.view("s1").unwrap().unwrap();
    assert!(view.running);
    assert_eq!(view.idle_since, None);
    let permissions = view.permissions.unwrap();
    assert_eq!(permissions.len(), 1);
    assert_eq!(permissions[0].id, "p1");
    assert_eq!(
        permissions[0].since,
        Some(rolekit::clock::parse_rfc3339("2026-01-31T11:50:00Z").unwrap() as f64)
    );
    let calls = view.open_calls.unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(
        (calls[0].id.as_str(), calls[0].detail.as_str()),
        ("c1", "make")
    );
}

#[test]
fn an_idle_session_shows_its_prompts_blocked_ones_and_the_limit_stop() {
    let home = home("idle", &[PROMPT, CALL, BLOCKED, LIMIT]);
    let dir = tempfile::tempdir().unwrap();
    let daemon = ShellDaemon::new(&paseo(dir.path(), "[]")).with_user_home(home.path());
    let view = daemon.view("s1").unwrap().unwrap();
    assert!(!view.running);
    assert!(view.idle_since.is_some());
    let records = view.records.unwrap();
    assert!(
        matches!(&records[0], Record::Prompt { id, text, .. } if id == "u1" && text == "ship the widget")
    );
    assert!(matches!(&records[1], Record::Answer { .. }));
    assert!(
        matches!(&records[2], Record::Blocked { id, text, reason, .. }
        if id == "b1" && text == "deploy it" && reason == "wrong account")
    );
    assert!(
        matches!(records.last(), Some(Record::LimitStop)),
        "{records:?}"
    );
    let turn = view.turn.unwrap();
    let asked = rolekit::clock::parse_rfc3339("2026-01-31T11:00:00Z").unwrap();
    assert_eq!(turn.started, asked as f64);
    assert_eq!(view.background, 0);
}

#[test]
fn an_unknown_agent_and_an_unreadable_permit_list_say_nothing() {
    let home = home("running", &[PROMPT]);
    let dir = tempfile::tempdir().unwrap();
    let daemon = ShellDaemon::new(&paseo(dir.path(), "not json")).with_user_home(home.path());
    assert!(daemon.view("s9").unwrap().is_none());
    assert!(daemon.view("s1").unwrap().unwrap().permissions.is_none());
}

#[test]
fn a_sent_text_is_found_in_the_session_after_its_time() {
    let queued = r#"{"type":"attachment","timestamp":"2026-01-31T11:05:00Z","attachment":{"type":"queued_command","prompt":"Digest: 1 item(s).\n- a line"}}"#;
    let quoted = r#"{"type":"assistant","timestamp":"2026-01-31T11:06:00Z","message":{"content":[{"type":"text","text":"Digest: 2 item(s)."}]}}"#;
    let home = home("idle", &[queued, quoted]);
    let dir = tempfile::tempdir().unwrap();
    let daemon = ShellDaemon::new(&paseo(dir.path(), "[]")).with_user_home(home.path());
    let at = |s: &str| rolekit::clock::parse_rfc3339(s).unwrap() as f64;
    let before = at("2026-01-31T11:00:00Z");
    let text = "Digest: 1 item(s).\n- a line\n";
    assert_eq!(daemon.landed("s1", text, before).unwrap(), Some(true));
    assert_eq!(
        daemon
            .landed("s1", text, at("2026-01-31T11:30:00Z"))
            .unwrap(),
        Some(false)
    );
    assert_eq!(
        daemon.landed("s1", "Digest: 2 item(s).", before).unwrap(),
        Some(false)
    );
    assert_eq!(daemon.landed("s9", text, before).unwrap(), None);
}

/// Fix 1: after a usage limit and an answer, the next error is no limit (`tick` reads `Other`).
#[test]
fn an_error_after_an_answered_limit_is_not_a_limit_stop() {
    let answer = r#"{"type":"assistant","timestamp":"2026-01-31T11:40:00Z","message":{"content":[{"type":"text","text":"done"}]}}"#;
    let error = r#"{"type":"assistant","error":"server_error","isApiErrorMessage":true,"timestamp":"2026-01-31T11:45:00Z","message":{"content":"failed"}}"#;
    let limited = |transcript: &[&str]| {
        let home = home("error", transcript);
        let dir = tempfile::tempdir().unwrap();
        let daemon = ShellDaemon::new(&paseo(dir.path(), "[]")).with_user_home(home.path());
        let records = daemon.view("s1").unwrap().unwrap().records.unwrap();
        records.iter().any(|r| matches!(r, Record::LimitStop))
    };
    assert!(limited(&[PROMPT, LIMIT]));
    assert!(!limited(&[PROMPT, LIMIT, answer, error]));
    assert!(limited(&[PROMPT, LIMIT, answer, error, LIMIT]));
}

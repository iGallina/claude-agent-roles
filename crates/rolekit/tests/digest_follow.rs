//! The rules the reference gained after the first port (#106, #54).
mod digest_support;
use digest_support::{MIN, Rig, T0};
use rolekit::digest::Hours;
use rolekit::digest::watch::{PromptAlerts, QUESTION_TOOLS, Record, Session, unanswered};

#[test]
fn an_item_closed_before_its_send_drops_its_asks() {
    let mut r = Rig::new();
    r.add(Some("job"), "blocked", "Need the first key");
    r.host.busy = true;
    r.tick();
    let id = r.engine.state.items[0].id.clone();
    r.engine.close(std::slice::from_ref(&id)).unwrap();
    r.host.busy = false;
    r.after(1.0);
    r.add(Some("job"), "blocked", "Need the second key");
    let sent = r.after(1.0);
    assert!(sent[0].contains("second key"), "{}", sent[0]);
    assert!(!sent[0].contains("first key"), "{}", sent[0]);
}

#[test]
fn the_hold_clock_starts_no_earlier_than_the_window() {
    let mut r = Rig::new();
    // T0 is 22:13 UTC; the window opens at 23:00, 47 minutes later.
    r.engine.config.hours = Some(Hours {
        start_min: 23 * 60,
        end_min: 2 * 60,
        utc_offset_min: 0,
    });
    r.host.busy = true;
    r.add(Some("a"), "urgent", "Fire");
    r.tick();
    r.after(100.0);
    assert!(r.host.alerts.is_empty(), "53 minutes inside the window");
    r.after(10.0);
    assert_eq!(r.host.alerts.len(), 1);
}

#[test]
fn one_held_alert_flags_every_held_item() {
    let mut r = Rig::new();
    r.host.busy = true;
    r.add(Some("a"), "urgent", "Fire");
    r.tick();
    r.after(50.0);
    r.add(Some("b"), "urgent", "Flood");
    r.after(1.0);
    r.after(10.0);
    assert_eq!(r.host.alerts.len(), 1);
    assert!(r.engine.state.items.iter().all(|i| i.held_alerted));
}

#[test]
fn a_structured_input_request_is_a_question() {
    assert!(QUESTION_TOOLS.contains(&"request_user_input"));
}

fn idle(records: Vec<Record>) -> Vec<Session> {
    vec![Session {
        id: "s1".into(),
        title: "Alpha".into(),
        running: false,
        idle_since: None,
        records,
    }]
}

fn alerts(records: Vec<Record>) -> Vec<String> {
    let now = T0 + 60.0 * MIN;
    unanswered(&mut PromptAlerts::default(), &idle(records), now)
        .into_iter()
        .map(|a| a.text)
        .collect()
}

#[test]
fn machine_and_agent_prompts_are_not_the_human() {
    for text in [
        "[watch] job-a stopped",
        "<paseo-system>done</paseo-system>",
        "Sub-Triage: 2 item(s). Full list: /x",
        "Stop hook feedback: keep going",
        "Hello <paseo-message kind=\"agent-message\" id=\"x\">hi</paseo-message>",
    ] {
        assert!(
            alerts(vec![Record::prompt("p1", T0, text)]).is_empty(),
            "{text}"
        );
    }
}

#[test]
fn a_chat_summary_is_the_human_and_quoted_tags_do_not_count() {
    let alone = "<chat-history-summary>[watch] old</chat-history-summary>";
    assert_eq!(alerts(vec![Record::prompt("p1", T0, alone)]).len(), 1);
    let then = "<chat-history-summary>[watch] old</chat-history-summary>\nShip it";
    let got = alerts(vec![Record::prompt("p1", T0, then)]);
    assert!(got[0].contains("\"Ship it\""), "{got:?}");
}

#[test]
fn one_alert_for_the_blocked_agent_messages_of_an_episode() {
    let msg = |id: &str| {
        format!("<paseo-message kind=\"agent-message\" id=\"{id}\">report</paseo-message>")
    };
    let got = alerts(vec![
        Record::blocked("b1", T0, &msg("1"), "hook says no"),
        Record::blocked("b2", T0 + 1.0, &msg("2"), "hook says no"),
        Record::blocked("b3", T0 + 2.0, "[watch] job-a stopped", "hook says no"),
    ]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(
        got[0].contains("messages to this session are blocked by a hook"),
        "{got:?}"
    );
}

#[test]
fn an_interrupted_prompt_and_a_usage_limit_stop_wait_for_nobody() {
    assert!(
        alerts(vec![
            Record::prompt("p1", T0, "Ship it"),
            Record::prompt("p2", T0 + 1.0, "[Request interrupted by user]"),
        ])
        .is_empty()
    );
    let got = alerts(vec![
        Record::blocked("b1", T0, "Deploy", "hook says no"),
        Record::prompt("p1", T0 + 1.0, "Ship it"),
        Record::LimitStop,
    ]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("Deploy"), "{got:?}");
}

#[test]
fn the_line_of_an_ask_names_the_rows_to_answer() {
    let mut r = Rig::new();
    let first = r.add(Some("a"), "ask", "Which key?");
    let second = r.add(Some("a"), "ask", "Which region?");
    let sent = r.tick();
    assert!(
        sent[0].contains(&format!("rows {first}, {second}")),
        "{}",
        sent[0]
    );
    r.add(Some("b"), "blocked", "Stuck");
    let sent = r.after(1.0);
    assert!(!sent[0].contains("rows "), "{}", sent[0]);
}

#[test]
fn the_wake_table_of_the_home_times_the_digest() {
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("rolekit.db")).unwrap();
    rolekit::db::migrate(&conn).unwrap();
    let mut m = digest_support::msg("m1", T0, "alpha", Some("job"), "report", "done");
    m.path = String::new();
    std::fs::write(
        dir.path().join("wake-table.json"),
        r#"{"timing": {"report": "now"}}"#,
    )
    .unwrap();
    let config = rolekit::digest::Config::default();
    rolekit::digest::store::add(&conn, &config, &m).unwrap();
    let mut host = digest_support::Fake::default();
    rolekit::digest::store::tick(&conn, &config, T0, None, &mut host).unwrap();
    assert_eq!(host.sends.len(), 1, "a report wakes under the home table");
}

#[test]
fn a_blocked_message_leaves_an_earlier_human_prompt_waiting() {
    let got = alerts(vec![
        Record::prompt("p1", T0, "Ship it"),
        Record::blocked(
            "b1",
            T0 + 1.0,
            "<paseo-message kind=\"agent-message\" id=\"1\">report</paseo-message>",
            "hook says no",
        ),
    ]);
    assert_eq!(got.len(), 2, "{got:?}");
}

#[test]
fn the_messages_rolekit_sends_are_not_the_human() {
    for text in [
        "rolekit row 3 delivery=3-g1 kind=report from=pm",
        "ALARM: Night Desk state is corrupt",
        "Night Desk: 2 item(s). Full list: /x",
        "Night Desk fallback: 2 of 2 waiting item(s), ungrouped:",
    ] {
        assert!(
            alerts(vec![Record::prompt("p1", T0, text)]).is_empty(),
            "{text}"
        );
    }
}

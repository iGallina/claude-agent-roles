//! The watch rules (R3): stale-tick fallback, stuck coordinator, a human prompt with no answer.
mod digest_support;
use digest_support::{MIN, Rig, T0};
use rolekit::digest::watch::{
    Coordinator, Health, OpenCall, Permission, PromptAlerts, Record, Session, Stuck, fallback,
    stuck, unanswered,
};

#[test]
fn a_silent_tick_delivers_the_items_ungrouped_with_one_alarm() {
    let mut r = Rig::new();
    r.add(Some("a"), "report", "First");
    let mut h = Health::default();
    let mut at = T0;
    fallback(&mut r.engine, &mut h, at, &mut r.host);
    r.engine.beat();
    for _ in 0..7 {
        at += 2.0 * MIN;
        fallback(&mut r.engine, &mut h, at, &mut r.host);
    }
    assert!(r.host.sends.is_empty(), "14 minutes of silence: nothing");
    for _ in 0..3 {
        at += 2.0 * MIN;
        fallback(&mut r.engine, &mut h, at, &mut r.host);
    }
    assert_eq!(r.host.sends.len(), 1);
    let text = &r.host.sends[0].0;
    assert!(
        text.starts_with("ALARM:") && text.contains("ungrouped") && text.contains("First"),
        "{text}"
    );
}

#[test]
fn a_host_that_slept_is_not_silence_and_a_good_tick_resets() {
    let mut r = Rig::new();
    r.add(Some("a"), "report", "First");
    let mut h = Health::default();
    r.engine.beat();
    fallback(&mut r.engine, &mut h, T0, &mut r.host);
    fallback(&mut r.engine, &mut h, T0 + 3600.0, &mut r.host);
    assert!(r.host.sends.is_empty(), "the gap is a sleep");
    let mut at = T0 + 3600.0;
    for _ in 0..20 {
        at += 2.0 * MIN;
        r.engine.beat();
        fallback(&mut r.engine, &mut h, at, &mut r.host);
    }
    assert!(r.host.sends.is_empty());
}

fn pm(open_call: Option<OpenCall>, permissions: Vec<Permission>) -> Coordinator {
    Coordinator {
        id: "pm-1".into(),
        title: "Project Manager".into(),
        running: true,
        permissions: Some(permissions),
        open_calls: Some(open_call.into_iter().collect()),
        supervisor: Some("am-1".into()),
    }
}

fn call(tool: &str) -> OpenCall {
    OpenCall {
        id: "call-1".into(),
        since: T0,
        tool: tool.into(),
        detail: "make test".into(),
    }
}

#[test]
fn a_tool_call_open_for_fifteen_minutes_alerts_once() {
    let mut s = Stuck::default();
    let mut alerts = vec![];
    for i in 0..=8 {
        alerts.extend(stuck(
            &mut s,
            &[pm(Some(call("Bash")), vec![])],
            T0 + f64::from(i) * 2.0 * MIN,
        ));
        if i == 7 {
            assert!(alerts.is_empty(), "14 minutes: none");
        }
    }
    assert_eq!(alerts.len(), 1, "16 minutes: one");
    assert_eq!(alerts[0].to.as_deref(), Some("am-1"));
    assert!(alerts[0].text.starts_with("[blocked]") && alerts[0].text.contains("make test"));
    for a in &alerts {
        s.sent(&a.key, T0 + 16.0 * MIN);
    }
    let next = stuck(&mut s, &[pm(Some(call("Bash")), vec![])], T0 + 18.0 * MIN);
    assert!(next.is_empty(), "next tick: none");
}

#[test]
fn a_question_to_the_owner_and_a_long_subagent_wait_are_not_stuck() {
    for tool in [
        "AskUserQuestion",
        "ExitPlanMode",
        "request_user_input_async",
        "Agent",
        "Task",
    ] {
        let mut s = Stuck::default();
        for i in 0..20 {
            let a = stuck(
                &mut s,
                &[pm(Some(call(tool)), vec![])],
                T0 + f64::from(i) * 2.0 * MIN,
            );
            assert!(a.is_empty(), "{tool}");
        }
    }
}

#[test]
fn a_permission_prompt_alerts_after_five_minutes_and_says_only_the_owner_can_answer() {
    let p = || Permission {
        id: "p1".into(),
        tool: "Bash".into(),
        since: Some(T0),
    };
    let mut s = Stuck::default();
    assert!(stuck(&mut s, &[pm(None, vec![p()])], T0 + MIN).is_empty());
    assert!(stuck(&mut s, &[pm(None, vec![p()])], T0 + 3.0 * MIN).is_empty());
    let a = stuck(&mut s, &[pm(None, vec![p()])], T0 + 5.0 * MIN);
    assert_eq!(a.len(), 1);
    assert!(
        a[0].text.contains("Only the owner can answer"),
        "{}",
        a[0].text
    );
}

fn session(running: bool, records: Vec<Record>) -> Session {
    Session {
        id: "s1".into(),
        title: "Build the widget".into(),
        running,
        idle_since: None,
        records,
    }
}

#[test]
fn two_blocked_prompts_and_no_answer_give_one_alert_each() {
    let mut seen = PromptAlerts::default();
    let s = session(
        false,
        vec![
            Record::blocked("p1", T0, "do the thing", "operation blocked by hook: guard"),
            Record::blocked(
                "p2",
                T0 + 10.0,
                "do it again",
                "operation blocked by hook: guard",
            ),
        ],
    );
    let a = unanswered(&mut seen, std::slice::from_ref(&s), T0 + 11.0);
    assert_eq!(a.len(), 2, "blocked prompts alert at once");
    assert!(a[0].text.contains("Build the widget") && a[0].text.contains("do the thing"));
    for x in &a {
        seen.sent(&x.key);
    }
    assert!(
        unanswered(&mut seen, &[s], T0 + 600.0).is_empty(),
        "one per prompt"
    );
}

#[test]
fn an_answered_prompt_and_a_running_session_give_none() {
    let mut seen = PromptAlerts::default();
    let answered = session(
        false,
        vec![Record::prompt("p1", T0, "hello"), Record::answer(T0 + 5.0)],
    );
    let running = session(true, vec![Record::prompt("p2", T0, "hello")]);
    assert!(unanswered(&mut seen, &[answered, running], T0 + 600.0).is_empty());
    let idle = session(false, vec![Record::prompt("p3", T0, "hello\nsecond line")]);
    assert!(unanswered(&mut seen, std::slice::from_ref(&idle), T0 + 179.0).is_empty());
    let a = unanswered(&mut seen, &[idle], T0 + 180.0);
    assert_eq!(a.len(), 1);
    assert!(a[0].text.contains("hello") && !a[0].text.contains("second line"));
}

#[test]
fn an_unreadable_look_keeps_the_episode_and_its_clock() {
    for broken in [
        Coordinator {
            permissions: None,
            ..pm(None, vec![])
        },
        Coordinator {
            open_calls: None,
            ..pm(None, vec![])
        },
    ] {
        let mut s = Stuck::default();
        let mut alerts = vec![];
        for i in 0..=8 {
            let c = if i == 4 {
                broken.clone()
            } else {
                pm(Some(call("Bash")), vec![])
            };
            let a = stuck(&mut s, &[c], T0 + f64::from(i) * 1.5 * MIN);
            alerts.extend(a);
        }
        for i in 9..=11 {
            alerts.extend(stuck(
                &mut s,
                &[pm(Some(call("Bash")), vec![])],
                T0 + f64::from(i) * 1.5 * MIN,
            ));
        }
        assert_eq!(
            alerts.first().map(|a| a.key.as_str()),
            Some("tool:pm-1:call-1"),
            "16.5 minutes of one call"
        );
    }
}

#[test]
fn a_silent_tick_with_nobody_to_receive_raises_one_owner_card() {
    let mut r = Rig::new();
    r.add(Some("a"), "report", "First");
    r.host.no_holder = true;
    let mut h = Health::default();
    for i in 0..20 {
        fallback(
            &mut r.engine,
            &mut h,
            T0 + f64::from(i) * 2.0 * MIN,
            &mut r.host,
        );
    }
    assert!(r.host.sends.is_empty());
    assert_eq!(r.host.alerts.len(), 1, "one card for the silence");
}

#[test]
fn a_blocked_prompt_answered_later_is_not_raised_and_one_id_alerts_once() {
    let mut seen = PromptAlerts::default();
    let old = session(
        false,
        vec![
            Record::blocked("p1", T0, "old", "operation blocked by hook"),
            Record::prompt("p1b", T0 + 2.0, "old, again"),
            Record::answer(T0 + 5.0),
        ],
    );
    assert!(unanswered(&mut seen, &[old], T0 + 600.0).is_empty());
    let both = session(
        false,
        vec![
            Record::prompt("p2", T0, "new"),
            Record::blocked("p2", T0, "new", "operation blocked by hook"),
        ],
    );
    assert_eq!(unanswered(&mut seen, &[both], T0 + 600.0).len(), 1);
}

#[test]
fn an_answer_to_a_worker_message_keeps_the_blocked_prompt() {
    let mut seen = PromptAlerts::default();
    let s = session(
        false,
        vec![
            Record::blocked("p1", T0, "deploy", "operation blocked by hook"),
            Record::answer(T0 + 40.0),
        ],
    );
    assert_eq!(unanswered(&mut seen, &[s], T0 + 120.0).len(), 1);
}

#[test]
fn a_blocked_prompt_with_its_own_record_id_alerts_once() {
    let mut seen = PromptAlerts::default();
    let s = session(
        false,
        vec![
            Record::prompt("u1", T0, "deploy"),
            Record::blocked("sys1", T0, "deploy", "operation blocked by hook"),
        ],
    );
    let a = unanswered(&mut seen, std::slice::from_ref(&s), T0 + 5.0);
    assert_eq!(a.len(), 1);
    seen.sent(&a[0].key);
    assert!(unanswered(&mut seen, &[s], T0 + 200.0).is_empty());
}

#[test]
fn the_fallback_waits_for_a_busy_holder() {
    let mut r = Rig::new();
    r.add(Some("a"), "report", "First");
    r.host.busy = true;
    let mut h = Health::default();
    for i in 0..10 {
        let at = T0 + f64::from(i) * 2.0 * MIN;
        fallback(&mut r.engine, &mut h, at, &mut r.host);
    }
    assert!(r.host.sends.is_empty(), "nothing goes into a running turn");
    r.host.busy = false;
    fallback(&mut r.engine, &mut h, T0 + 20.0 * MIN, &mut r.host);
    assert_eq!(r.host.sends.len(), 1);
    assert!(r.host.sends[0].0.contains("ALARM:"), "the alarm was kept");
}

#[test]
fn a_prompt_that_starts_with_a_blank_line_still_shows_its_text() {
    let mut seen = PromptAlerts::default();
    let s = session(false, vec![Record::prompt("p1", T0, "\n  \nPlease stop")]);
    let a = unanswered(&mut seen, &[s], T0 + 600.0);
    assert!(a[0].text.contains("\"Please stop\""), "{}", a[0].text);
}

#[test]
fn every_open_call_keeps_its_own_clock_and_a_gap_adds_nothing() {
    let open = |id: &str, since: f64| OpenCall {
        id: id.into(),
        since,
        ..call("Bash")
    };
    // Two calls. The oldest closes after 10 minutes; the second kept its own clock.
    let mut s = Stuck::default();
    let mut alerts = vec![];
    for i in 0..=8 {
        let mut c = pm(None, vec![]);
        c.open_calls = Some(if i <= 5 {
            vec![open("new", T0 + 1.0), open("old", T0)]
        } else {
            vec![open("new", T0 + 1.0)]
        });
        alerts.extend(stuck(&mut s, &[c], T0 + f64::from(i) * 2.0 * MIN));
    }
    let keys: Vec<&str> = alerts.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(keys, ["tool:pm-1:new"], "16 minutes of the second call");

    // 10 minutes watched, a 10 minute sleep, 6 more minutes watched.
    let mut s = Stuck::default();
    let mut alerts = vec![];
    for m in [0, 2, 4, 6, 8, 10, 20, 22, 24, 26] {
        let c = pm(Some(call("Bash")), vec![]);
        alerts.extend(stuck(&mut s, &[c], T0 + f64::from(m) * MIN));
    }
    assert_eq!(alerts.len(), 1, "16 minutes awake");
}

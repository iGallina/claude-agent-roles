//! The digest rules (R3): the five blocking tests of the first review, the timing table, riding
//! reports, the second call, still-valid-at-delivery and the model as an optional function.
mod digest_support;
use digest_support::{MIN, Rig};
use rolekit::digest::{Answer, AnswerItem, PrState, Pre, Route};

const PR: &str = "https://github.com/example-org/widgets/pull/7";

#[test]
fn every_ask_and_link_of_an_item_shows() {
    let mut r = Rig::new();
    r.add(Some("widgets#7"), "decision", "Red or blue?\nMore detail");
    r.add(
        Some("widgets#7"),
        "decision",
        "Small or large? https://github.com/example-org/widgets/issues/9",
    );
    let sent = r.tick();
    assert_eq!(sent.len(), 1);
    let d = &sent[0];
    assert!(
        d.contains("Red or blue?") && d.contains("Small or large?"),
        "{d}"
    );
    assert!(d.contains(PR), "the link from the task key: {d}");
    assert!(d.contains("issues/9"), "{d}");
    assert_eq!(d.matches("- [").count(), 1, "one line for one item: {d}");
}

#[test]
fn a_merge_closes_only_after_an_open_sighting() {
    let mut r = Rig::new();
    r.host.busy = true;
    r.add(
        Some("widgets#7"),
        "blocked",
        "Waiting on the owner to publish",
    );
    r.tick();
    // Already merged when first seen: no transition, the ask stays.
    r.engine
        .set_pr("example-org/widgets#7", PrState::new("MERGED", r.now + MIN));
    r.host.busy = false;
    let d = r.after(2.0);
    assert!(d[0].contains("[blocked]"), "{d:?}");

    let mut r = Rig::new();
    r.host.busy = true;
    r.add(
        Some("widgets#7"),
        "blocked",
        "Waiting on the owner to publish",
    );
    r.tick();
    r.engine
        .set_pr("example-org/widgets#7", PrState::new("OPEN", r.now + MIN));
    r.after(2.0);
    r.engine
        .set_pr("example-org/widgets#7", PrState::new("MERGED", r.now + MIN));
    r.host.busy = false;
    assert!(
        r.after(2.0).is_empty(),
        "closed before the send: not in a digest"
    );
    assert_eq!(r.engine.undelivered(), Vec::<String>::new());
}

#[test]
fn the_digest_goes_whole_on_the_inline_route() {
    let mut r = Rig::new();
    let long = "x".repeat(280);
    for i in 0..40 {
        r.add(Some(&format!("job-{i}")), "blocked", &long);
    }
    let d = r.tick();
    assert_eq!(r.host.sends[0].1, Route::Inline);
    assert_eq!(d[0].matches("- [blocked]").count(), 40);
    assert!(d[0].len() > 10_000, "not cut: {}", d[0].len());
}

#[test]
fn pending_comes_from_the_items_not_from_a_queue() {
    let mut r = Rig::new();
    r.host.busy = true;
    r.add(Some("job"), "blocked", "Stuck");
    r.tick();
    r.engine.forget_pending();
    r.host.busy = false;
    let d = r.after(1.0);
    assert!(d[0].contains("Stuck"), "{d:?}");
}

#[test]
fn a_report_alone_waits_thirty_minutes_and_rides_a_fast_item() {
    let mut r = Rig::new();
    r.add(Some("a"), "report", "Done with A");
    assert!(r.tick().is_empty());
    assert!(r.after(29.0).is_empty());
    let d = r.after(1.0);
    assert!(
        d[0].contains("Digest:") && d[0].contains("Done with A"),
        "{d:?}"
    );

    let mut r = Rig::new();
    r.add(Some("a"), "report", "Done with A");
    r.add(Some("b"), "blocked", "B is stuck");
    let d = r.tick();
    assert_eq!(d.len(), 1);
    assert!(d[0].contains("Now:") && d[0].contains("Digest:"), "{d:?}");
}

#[test]
fn the_ledger_kinds_that_need_a_wake_are_fast() {
    for kind in ["ask", "escalate", "alarm", "stopped-no-report", "delegate"] {
        let mut r = Rig::new();
        r.add(Some("a"), kind, "Look at this");
        assert_eq!(r.tick().len(), 1, "{kind} wakes at once");
    }
}

#[test]
fn an_open_ask_gets_one_second_call_after_an_hour() {
    let mut r = Rig::new();
    r.add(Some("a"), "decision", "Choose one");
    assert_eq!(r.tick().len(), 1);
    assert!(r.after(59.0).is_empty());
    let d = r.after(1.0);
    assert!(
        d[0].contains("Second call") && d[0].contains("Choose one"),
        "{d:?}"
    );
    assert!(r.after(120.0).is_empty(), "once");
}

#[test]
fn an_answer_or_the_waiting_mark_stops_the_second_call() {
    let mut r = Rig::new();
    r.add(Some("a"), "decision", "Choose one");
    r.tick();
    r.after(59.0);
    r.add(Some("a"), "answer", "Take the first");
    let d = r.tick();
    assert!(d[0].contains("Now:"), "an answer to an ask is fast: {d:?}");
    assert!(r.after(61.0).is_empty());

    let mut r = Rig::new();
    r.add(Some("a"), "decision", "Choose one");
    let d = r.tick();
    let id = r.item_of(&d[0]);
    r.engine.mark_waiting(&[id]).unwrap();
    assert!(r.after(90.0).is_empty());
}

#[test]
fn a_closed_item_is_not_rendered() {
    let mut r = Rig::new();
    r.host.busy = true;
    r.add(Some("a"), "blocked", "Old blocker");
    r.tick();
    let id = r.engine.open_items()[0].0.clone();
    let undelivered = r.engine.close(&[id]).unwrap();
    assert_eq!(undelivered.len(), 1, "it names the ask nobody saw");
    r.host.busy = false;
    assert!(r.after(1.0).is_empty());
    assert_eq!(r.engine.undelivered(), Vec::<String>::new(), "not lost");
    assert!(r.engine.close(&["c-none".into()]).is_err());
}

#[test]
fn close_by_key_keeps_an_undelivered_ask_open() {
    let mut r = Rig::new();
    r.add(Some("a"), "decision", "First ask");
    r.tick();
    r.host.busy = true;
    r.add(Some("a"), "blocked", "Second ask, not shown yet");
    r.tick();
    let got = r
        .engine
        .close_by_key("worker-a", "answer", Some("a"), false);
    assert_eq!(got.closed.len(), 1);
    assert_eq!(got.left_open.len(), 1);
    let again = r
        .engine
        .close_by_key("worker-a", "report", Some("a"), false);
    assert!(
        again.closed.is_empty() && again.left_open.is_empty(),
        "only answer and decision"
    );
    let kept = r.engine.close_by_key("worker-a", "answer", Some("a"), true);
    assert!(
        kept.closed.is_empty() && kept.left_open.is_empty(),
        "--keep-open"
    );
}

#[test]
fn an_item_unchanged_for_seven_days_goes_to_the_review_list_once() {
    let mut r = Rig::new();
    r.add(Some("a"), "report", "Quiet item");
    r.after(30.0);
    let d = r.after(7.0 * 24.0 * 60.0 + 1.0);
    assert!(d.is_empty(), "the review rides the next digest");
    let d = r.after(31.0);
    assert!(d[0].contains("Review (no change for 7+ days):"), "{d:?}");
    assert!(r.after(60.0).is_empty());
}

#[test]
fn a_busy_holder_raises_one_alert_after_an_hour() {
    let mut r = Rig::new();
    r.host.busy = true;
    r.add(Some("a"), "blocked", "Stuck");
    r.tick();
    r.after(59.0);
    assert!(r.host.alerts.is_empty());
    r.after(1.0);
    r.after(5.0);
    assert_eq!(r.host.alerts.len(), 1);
}

#[test]
fn a_failed_send_alarms_once_and_keeps_the_items() {
    let mut r = Rig::new();
    r.host.fail_send = true;
    r.add(Some("a"), "blocked", "Stuck");
    r.tick();
    r.after(1.0);
    assert_eq!(r.host.sends.len(), 1, "one alarm on the plain route");
    assert!(r.host.sends[0].0.starts_with("ALARM:"));
    r.host.fail_send = false;
    assert!(r.after(1.0).is_empty(), "no retry inside retry_minutes");
    assert!(r.after(10.0)[0].contains("Stuck"));
}

#[test]
fn outside_the_hours_nothing_is_sent() {
    let mut r = Rig::new();
    // T0 is 22:13 UTC.
    r.engine.config.hours = Some(rolekit::digest::Hours {
        start_min: 8 * 60,
        end_min: 20 * 60,
        utc_offset_min: 0,
    });
    r.add(Some("a"), "urgent", "Fire");
    assert!(r.tick().is_empty());
    assert_eq!(r.after(10.0 * 60.0).len(), 1);
}

fn joined(r: &Rig, title: &str, ask: &str) -> Pre {
    let batch = r.engine.plan(r.now).expect("a batch of two");
    Pre::ok(Answer {
        items: vec![AnswerItem {
            message_ids: batch.iter().flat_map(|b| b.message_ids.clone()).collect(),
            title: title.into(),
            ask: ask.into(),
        }],
        input_tokens: 0,
    })
}

#[test]
fn a_valid_model_answer_joins_and_a_bad_one_falls_back() {
    let mut r = Rig::new();
    r.add(Some("a"), "blocked", "A stuck");
    r.add(Some("b"), "blocked", "B stuck");
    let pre = joined(&r, "Both jobs", "Look at both");
    let d = r.tick_with(pre);
    assert_eq!(d[0].matches("- [").count(), 1);
    assert!(
        d[0].contains("Both jobs") && d[0].contains("id c-"),
        "{d:?}"
    );

    let mut r = Rig::new();
    r.add(Some("a"), "blocked", "A stuck");
    r.add(Some("b"), "blocked", "B stuck");
    let pre = Pre::ok(Answer {
        items: vec![AnswerItem {
            message_ids: vec!["m1".into()],
            title: "t".into(),
            ask: "a".into(),
        }],
        input_tokens: 0,
    });
    let d = r.tick_with(pre);
    assert_eq!(d[0].matches("- [").count(), 2);
    assert!(r.host.log.iter().any(|l| l.contains("fallback")));
    let _ = MIN;
}

#[test]
fn an_answered_ask_closes_by_key_and_gets_no_second_call() {
    let mut r = Rig::new();
    r.add(Some("job"), "ask", "Which key?");
    assert_eq!(r.tick().len(), 1);
    let out = r
        .engine
        .close_by_key("worker-a", "answer", Some("job"), false);
    assert_eq!(out.closed.len(), 1, "{out:?}");
    assert!(r.after(61.0).is_empty());
}

#[test]
fn a_task_less_ask_closes_by_its_row() {
    let mut r = Rig::new();
    let row = r.add(None, "ask", "Which key?");
    assert_eq!(r.tick().len(), 1);
    assert!(r.engine.close_by_row("nope", r.now).is_err());
    let out = r.engine.close_by_row(&row, r.now).unwrap();
    assert_eq!(out.closed.len(), 1, "{out:?}");
    assert!(r.after(61.0).is_empty());
}

#[test]
fn a_row_close_leaves_an_item_with_another_ask_not_printed() {
    let mut r = Rig::new();
    let first = r.add(Some("job"), "ask", "Which key?");
    assert_eq!(r.tick().len(), 1);
    let second = r.add(Some("job"), "ask", "Which door?");
    let out = r.engine.close_by_row(&first, r.now).unwrap();
    assert!(out.closed.is_empty(), "{out:?}");
    assert_eq!(out.left_open.len(), 1, "{out:?}");
    // The row not printed yet is the one answered: nothing else is lost.
    let out = r.engine.close_by_row(&second, r.now).unwrap();
    assert_eq!(out.closed.len(), 1, "{out:?}");
}

#[test]
fn an_ask_answered_before_any_tick_is_not_sent() {
    let mut r = Rig::new();
    let row = r.add(None, "ask", "Which key?");
    assert_eq!(r.engine.close_by_row(&row, r.now).unwrap().closed.len(), 1);
    assert!(r.tick().is_empty());
    assert!(r.engine.undelivered().is_empty());
}

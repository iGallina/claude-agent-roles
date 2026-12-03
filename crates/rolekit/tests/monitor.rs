//! The monitor (C3): `beat`, `tick`, the four states, one alarm for each episode (MON-1 to MON-9).
mod common;
use common::*;

fn reg(b: &Box_, name: &str) {
    let r = b.run(&[
        "monitor",
        "register",
        name,
        "--scope",
        "default",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
}

fn ok_beat(b: &Box_, now: &str, name: &str, count: &str, proof: &str, canary: bool) -> Run {
    let mut a = vec!["beat", name, "--ok", "--count", count, "--proof", proof];
    if canary {
        a.push("--canary");
    }
    b.run_at(now, &a, &[])
}

mod monitor {
    use super::*;

    #[test]
    fn ok_beat_with_count_zero_is_healthy() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        let r = ok_beat(&b, T0, "reader-a", "0", "cursor-0", false);
        assert_eq!((r.code, r.out.as_str()), (0, ""));
        assert_eq!(b.col("reader-a", "state"), "ok");
        assert_eq!(b.col("reader-a", "last_beat_kind"), "ok");
        assert_eq!(b.col("reader-a", "last_count"), "0");
        assert_eq!(b.col("reader-a", "last_proof"), "cursor-0");
        assert_eq!(b.col("reader-a", "last_ok_at"), T0);
    }

    #[test]
    fn late_alarm_is_raised_once_and_repeats_count() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        ok_beat(&b, T0, "reader-a", "0", "cursor-0", false);
        // The deadline is last_ok_at + 300 * 3 = 900 seconds. At 900 the reader is not late yet.
        assert_eq!(b.run_at(&at(900), &["tick"], &[]).out, "");
        assert_eq!(b.col("reader-a", "state"), "ok");
        let t1 = b.run_at(&at(901), &["tick"], &[]);
        assert_eq!(t1.lines(), vec!["ALARM reader-a late"]);
        assert_eq!(b.col("reader-a", "state"), "late");
        assert_ne!(b.col("reader-a", "episode_id"), "NULL");
        assert_eq!(b.col("reader-a", "repeat_count"), "0");
        let t2 = b.run_at(&at(1201), &["tick"], &[]);
        assert_eq!(t2.out, "");
        assert_eq!(b.col("reader-a", "repeat_count"), "1");
        assert_eq!(b.run_at(&at(1501), &["tick"], &[]).out, "");
        assert_eq!(b.col("reader-a", "repeat_count"), "2");
    }

    #[test]
    fn a_reader_that_never_beat_goes_late_from_registration() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        assert_eq!(
            b.run_at(&at(901), &["tick"], &[]).lines(),
            vec!["ALARM reader-a late"]
        );
    }

    #[test]
    fn failed_beats_give_one_alarm_and_a_repeat_count() {
        let b = Box_::sandbox();
        reg(&b, "reader-b");
        let mut alarms = 0;
        for _ in 0..20 {
            let r = b.run(&["beat", "reader-b", "--fail", "--reason", "timeout"]);
            assert_eq!(r.code, 0, "{}", r.err);
            alarms += r.lines().iter().filter(|l| l.starts_with("ALARM")).count();
            assert!(
                r.out.is_empty() || r.out == "ALARM reader-b failing\n",
                "{}",
                r.out
            );
        }
        assert_eq!(alarms, 1);
        assert_eq!(b.col("reader-b", "state"), "failing");
        assert_eq!(b.col("reader-b", "last_beat_kind"), "fail");
        assert_eq!(b.col("reader-b", "repeat_count"), "19");
    }

    #[test]
    fn a_fail_beat_in_a_late_episode_moves_to_failing_without_a_second_alarm() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        ok_beat(&b, T0, "reader-a", "0", "c0", false);
        assert_eq!(
            b.run_at(&at(901), &["tick"], &[]).lines(),
            vec!["ALARM reader-a late"]
        );
        let r = b.run_at(
            &at(950),
            &["beat", "reader-a", "--fail", "--reason", "x"],
            &[],
        );
        assert_eq!(r.out, "");
        assert_eq!(b.col("reader-a", "state"), "failing");
        assert_eq!(b.col("reader-a", "repeat_count"), "1");
    }

    #[test]
    fn an_ok_beat_closes_the_episode_with_one_recovered_line() {
        let b = Box_::sandbox();
        reg(&b, "reader-b");
        for _ in 0..3 {
            b.run(&["beat", "reader-b", "--fail", "--reason", "timeout"]);
        }
        let r = ok_beat(&b, T0, "reader-b", "4", "cursor-4", false);
        assert_eq!(r.lines(), vec!["RECOVERED reader-b cursor-4"]);
        assert_eq!(b.col("reader-b", "state"), "ok");
        assert_eq!(b.col("reader-b", "episode_id"), "NULL");
        assert_eq!(b.col("reader-b", "repeat_count"), "0");
        assert_eq!(ok_beat(&b, T0, "reader-b", "5", "cursor-5", false).out, "");
        // A new outage is a new episode with a new alarm.
        assert_eq!(
            b.run(&["beat", "reader-b", "--fail", "--reason", "t"])
                .lines(),
            vec!["ALARM reader-b failing"]
        );
    }

    #[test]
    fn needs_hands_stops_alarms_and_repeats() {
        let b = Box_::sandbox();
        reg(&b, "reader-b");
        let r = b.run(&[
            "beat",
            "reader-b",
            "--needs-hands",
            "--runbook",
            "pair the device",
        ]);
        assert_eq!((r.code, r.out.as_str()), (0, ""));
        assert_eq!(b.col("reader-b", "state"), "needs-hands");
        assert_eq!(b.col("reader-b", "last_beat_kind"), "needs-hands");
        assert_eq!(b.col("reader-b", "runbook_step"), "pair the device");
        for i in 1..=3 {
            assert_eq!(b.run_at(&at(5000 * i), &["tick"], &[]).out, "");
        }
        assert_eq!(b.col("reader-b", "state"), "needs-hands");
        assert_eq!(b.col("reader-b", "repeat_count"), "0");
        // A failed beat does not leave needs-hands, and gives no alarm.
        assert_eq!(
            b.run(&["beat", "reader-b", "--fail", "--reason", "x"]).out,
            ""
        );
        assert_eq!(b.col("reader-b", "state"), "needs-hands");
        assert_eq!(
            ok_beat(&b, T0, "reader-b", "1", "p1", false).lines(),
            vec!["RECOVERED reader-b p1"]
        );
        assert_eq!(b.col("reader-b", "state"), "ok");
    }

    #[test]
    fn canary_is_required_to_close_an_episode() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        ok_beat(&b, T0, "reader-a", "0", "c0", false);
        b.run_at(&at(901), &["tick"], &[]);
        assert_eq!(b.run(&["monitor", "require-canary", "reader-a"]).code, 0);
        assert_eq!(b.col("reader-a", "canary_required"), "1");
        let r = ok_beat(&b, &at(1000), "reader-a", "3", "plain", false);
        assert_eq!(r.out, "");
        assert_eq!(b.col("reader-a", "state"), "late");
        assert_ne!(b.col("reader-a", "episode_id"), "NULL");
        assert_eq!(b.col("reader-a", "canary_required"), "1");
        let r = ok_beat(&b, &at(1100), "reader-a", "3", "canary-1", true);
        assert_eq!(r.lines(), vec!["RECOVERED reader-a canary-1"]);
        assert_eq!(b.col("reader-a", "state"), "ok");
        assert_eq!(b.col("reader-a", "canary_required"), "0");
    }

    #[test]
    fn quiet_hours_hold_alarm() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        ok_beat(&b, "2026-01-31T21:00:00Z", "reader-a", "0", "c0", false);
        let quiet = [("ROLEKIT_QUIET_HOURS", "22-07")];
        // 22:30 UTC is inside the quiet hours: the state changes, the alarm waits.
        let r = b.run_at("2026-01-31T22:30:00Z", &["tick"], &quiet);
        assert_eq!(r.out, "");
        assert_eq!(b.col("reader-a", "state"), "late");
        assert!(b.event_kinds().contains(&"alarm_held".to_string()));
        assert_eq!(b.run_at("2026-02-01T03:00:00Z", &["tick"], &quiet).out, "");
        // 07:00 UTC ends the quiet hours: the held alarm prints once.
        let r = b.run_at("2026-02-01T07:00:00Z", &["tick"], &quiet);
        assert_eq!(r.lines(), vec!["ALARM reader-a late"]);
        assert_eq!(b.run_at("2026-02-01T07:10:00Z", &["tick"], &quiet).out, "");
        assert_eq!(
            b.event_kinds()
                .iter()
                .filter(|k| *k == "alarm_raised")
                .count(),
            1
        );
    }

    #[test]
    fn quiet_hours_unset_means_no_hold() {
        let b = Box_::sandbox();
        reg(&b, "reader-a");
        ok_beat(&b, "2026-01-31T21:00:00Z", "reader-a", "0", "c0", false);
        assert_eq!(
            b.run_at("2026-01-31T22:30:00Z", &["tick"], &[]).lines(),
            vec!["ALARM reader-a late"]
        );
    }

    #[test]
    fn each_transition_leaves_an_event() {
        let b = Box_::sandbox();
        reg(&b, "reader-b");
        b.run(&["beat", "reader-b", "--fail", "--reason", "t"]);
        b.run(&["beat", "reader-b", "--fail", "--reason", "t"]);
        ok_beat(&b, T0, "reader-b", "1", "p", false);
        assert_eq!(
            b.event_kinds(),
            vec![
                "monitor_registered",
                "beat_fail",
                "alarm_raised",
                "beat_fail",
                "alarm_suppressed",
                "beat_ok",
                "recovered"
            ]
        );
    }
}

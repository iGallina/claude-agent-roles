//! Council lane 8: monitor findings F-10, F-11, F-12, F-21.
mod common;
use common::*;

fn reg(b: &Box_, name: &str, interval: &str, late: &str) {
    let r = b.run(&[
        "monitor",
        "register",
        name,
        "--scope",
        "default",
        "--interval",
        interval,
        "--late-after",
        late,
    ]);
    assert_eq!(r.code, 0, "{}", r.err);
}

fn ok(b: &Box_, name: &str) {
    let r = b.run(&["beat", name, "--ok", "--count", "1", "--proof", "p1"]);
    assert_eq!(r.code, 0, "{}", r.err);
}

#[test]
fn f10_two_concurrent_fail_beats_on_an_ok_monitor_print_one_alarm() {
    for round in 0..5 {
        let b = Box_::sandbox();
        let name = format!("reader-{round}");
        reg(&b, &name, "300", "3");
        ok(&b, &name);
        let kids: Vec<_> = (0..4)
            .map(|_| {
                std::process::Command::new(env!("CARGO_BIN_EXE_rolekit"))
                    .args(["beat", &name, "--fail", "--reason", "x"])
                    .env_clear()
                    .env("HOME", b.user.path())
                    .env("ROLEKIT_HOME", b.path())
                    .env("ROLEKIT_NOW", T0)
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let alarms: usize = kids
            .into_iter()
            .map(|k| {
                let o = k.wait_with_output().unwrap();
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter(|l| l.starts_with("ALARM"))
                    .count()
            })
            .sum();
        assert_eq!(alarms, 1, "round {round}");
    }
}

#[test]
fn f11_needs_hands_on_ok_names_its_own_event_as_the_episode() {
    let b = Box_::sandbox();
    reg(&b, "reader-a", "300", "3");
    ok(&b, "reader-a");
    let r = b.run(&["beat", "reader-a", "--needs-hands", "--runbook", "step-1"]);
    assert_eq!(r.code, 0, "{}", r.err);
    let ep: i64 = b.col("reader-a", "episode_id").parse().unwrap();
    let kind: String = b
        .db()
        .query_row("SELECT kind FROM events WHERE id = ?1", [ep], |r| r.get(0))
        .unwrap();
    assert_eq!(kind, "needs_hands");
}

#[test]
fn f12_a_held_alarm_counts_a_repeat_on_the_next_tick() {
    let b = Box_::sandbox();
    reg(&b, "reader-a", "300", "1");
    let quiet = [("ROLEKIT_QUIET_HOURS", "0-23")];
    // Late: registered at T0, interval 300 x 1, so late after T0 + 300.
    let t1 = at(400);
    let r = b.run_at(&t1, &["tick"], &quiet);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(b.col("reader-a", "state"), "late");
    assert_eq!(b.col("reader-a", "repeat_count"), "0");
    let t2 = at(500);
    b.run_at(&t2, &["tick"], &quiet);
    assert_eq!(b.col("reader-a", "repeat_count"), "1");
}

#[test]
fn f21_a_huge_interval_does_not_wrap_into_late() {
    let b = Box_::sandbox();
    reg(&b, "reader-a", "9223372036854775807", "9223372036854775807");
    ok(&b, "reader-a");
    let r = b.run_at(&at(3600), &["tick"], &[]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(b.col("reader-a", "state"), "ok");
}

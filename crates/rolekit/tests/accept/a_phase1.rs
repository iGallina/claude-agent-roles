//! Acceptance tests of Phase 1 (plans/phase-1-monitor.md): the drill `blind-reader`, each of its
//! steps, and each row of the "Requirement tests" table. Black box: the `rolekit` binary only.
//! Requirement IDs come from SPEC.md.
mod mod_a;

use mod_a::{Sandbox, T0, files_under, t0_plus};

/// Drill steps 2 and 3: `init --sandbox`, register `reader-a`, one ok beat with count 0 at `T0`.
fn reader_a_ok() -> (Sandbox, mod_a::Run) {
    let s = Sandbox::new();
    s.ok(&[
        "monitor",
        "register",
        "reader-a",
        "--scope",
        "default",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    s.set_now(T0);
    let r = s.ok(&[
        "beat", "reader-a", "--ok", "--count", "0", "--proof", "cursor-0",
    ]);
    (s, r)
}

/// Drill step 4 on top of `reader_a_ok`: the first tick after the deadline.
fn reader_a_late() -> (Sandbox, mod_a::Run) {
    let (s, _) = reader_a_ok();
    let r = s.ok(&["tick", "--now", &t0_plus(901)]);
    (s, r)
}

/// Drill step 6: register `reader-b` and send 20 failed beats. Returns each stdout.
fn reader_b_failing(s: &Sandbox) -> Vec<mod_a::Run> {
    s.ok(&[
        "monitor",
        "register",
        "reader-b",
        "--scope",
        "default",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    (0..20)
        .map(|_| s.ok(&["beat", "reader-b", "--fail", "--reason", "timeout"]))
        .collect()
}

fn alarm_lines(runs: &[mod_a::Run]) -> Vec<String> {
    runs.iter().flat_map(|r| r.lines("ALARM")).collect()
}

// ---- drill ----

#[test]
fn drill_blind_reader_exits_0() {
    let s = Sandbox::new();
    let r = s.run(&["drill", "blind-reader"]);
    assert_eq!(r.code, 0, "{}", r.all());
}

/// GEN-1, drill step 1: with `ROLEKIT_HOME` unset, each command exits non-zero and writes no file.
#[test]
fn gen_1_unset_home_exits_nonzero_and_writes_no_file() {
    let s = Sandbox::bare();
    for args in [
        vec!["tick"],
        vec!["beat", "demo", "--ok", "--count", "0", "--proof", "p0"],
        vec!["drill", "blind-reader"],
        vec!["init", "--sandbox"],
        vec![
            "monitor",
            "register",
            "demo",
            "--scope",
            "default",
            "--interval",
            "300",
            "--late-after",
            "3",
        ],
    ] {
        let r = s.command(&args, &[], None);
        assert_ne!(
            r.code,
            0,
            "rolekit {args:?} with ROLEKIT_HOME unset\n{}",
            r.all()
        );
    }
    for dir in [s.home(), s.user_home(), s.cwd()] {
        assert_eq!(
            files_under(dir),
            Vec::<std::path::PathBuf>::new(),
            "files written under {}",
            dir.display()
        );
    }
}

/// GEN-2: a drill refuses a home that `init --sandbox` did not make, and any adapter but `fake`.
#[test]
fn gen_2_drill_refuses_home_without_sandbox_mark() {
    let bare = Sandbox::bare();
    let r = bare.run(&["drill", "blind-reader"]);
    assert_eq!(r.code, 2, "drill on a home with no init\n{}", r.all());
    assert!(
        r.err.contains("GEN-2") && r.err.contains("rolekit init --sandbox"),
        "{}",
        r.all()
    );

    let plain = Sandbox::bare();
    plain.ok(&["init"]);
    let r = plain.run(&["drill", "blind-reader"]);
    assert_eq!(
        r.code,
        2,
        "drill on a home made by init with no --sandbox\n{}",
        r.all()
    );
    assert!(r.err.contains("GEN-2"), "{}", r.all());

    let s = Sandbox::new();
    let r = s.run_env(&["drill", "blind-reader"], &[("ROLEKIT_RUNNER", "paseo")]);
    assert_ne!(
        r.code,
        0,
        "drill with an adapter that is not fake\n{}",
        r.all()
    );
}

/// GEN-3: `0` accepted, `2` refused by a requirement (with the ID and the valid command), `1` other.
#[test]
fn gen_3_exit_codes_0_2_1() {
    let s = Sandbox::new();
    let r = s.run(&[
        "monitor",
        "register",
        "reader-a",
        "--scope",
        "default",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    assert_eq!(r.code, 0, "{}", r.all());

    let bare = Sandbox::bare();
    let r = bare.run(&["drill", "blind-reader"]);
    assert_eq!(r.code, 2, "refusal by GEN-2\n{}", r.all());
    assert!(
        r.err.contains("GEN-2"),
        "refusal names the requirement\n{}",
        r.all()
    );
    assert!(
        r.err.contains("rolekit "),
        "refusal prints the valid command\n{}",
        r.all()
    );

    let r = s.run(&["resolve", "Bad_Key"]);
    assert_eq!(r.code, 2, "refusal by KEY-3\n{}", r.all());
    assert!(r.err.contains("KEY-"), "{}", r.all());

    let r = s.run_env(&["tick"], &[("ROLEKIT_NOW", "not-a-time")]);
    assert_eq!(r.code, 1, "a clock error is an other error\n{}", r.all());
}

/// GEN-4: `rolekit version` prints the git SHA that the binary embeds.
#[test]
fn gen_4_version_prints_sha() {
    let s = Sandbox::bare();
    let r = s.run(&["version"]);
    assert_eq!(r.code, 0, "{}", r.all());
    let sha = r
        .out
        .split_whitespace()
        .find(|w| w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| panic!("no git SHA in version output\n{}", r.all()))
        .to_string();
    let head = std::process::Command::new("git")
        .args(["-C", env!("CARGO_MANIFEST_DIR"), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    if let Some(head) = head {
        assert!(
            head.starts_with(&sha),
            "version SHA {sha} is not HEAD {head}"
        );
    }
}

/// GEN-5, drill steps 4 and 5: the CLI clock stamps each time field, and `tick --now` replaces it.
#[test]
fn gen_5_clock_stamps_and_tick_now_replaces_it() {
    let (s, _) = reader_a_ok();
    let m = s.monitor("reader-a");
    assert_eq!(m["last_beat_at"], T0);
    assert_eq!(m["last_ok_at"], T0);
    // ROLEKIT_NOW stays at T0: only --now moves the clock of this call.
    let r = s.ok(&["tick", "--now", &t0_plus(901)]);
    assert_eq!(r.lines("ALARM"), vec!["ALARM reader-a late"], "{}", r.all());
    let r = s.ok(&["tick"]);
    assert!(
        r.lines("ALARM").is_empty(),
        "tick at T0 sees no new deadline\n{}",
        r.all()
    );
    let r = s.ok(&["tick", "--now", &t0_plus(1201)]);
    assert!(r.lines("ALARM").is_empty(), "{}", r.all());
    assert_eq!(s.monitor("reader-a")["updated_at"], t0_plus(1201));
}

// ---- role key ----

/// The command that parses a role key in Phase 1: `resolve <key>`. A refusal by KEY-1 to KEY-3
/// exits 2 and names the requirement.
fn key_refused(s: &Sandbox, key: &str, req: &str) {
    let r = s.run(&["resolve", key]);
    assert_eq!(r.code, 2, "key {key:?} must be refused\n{}", r.all());
    assert!(
        r.err.contains(req),
        "refusal of {key:?} names {req}\n{}",
        r.all()
    );
}

fn key_parses(s: &Sandbox, key: &str) {
    let r = s.run(&["resolve", key]);
    for req in ["KEY-1", "KEY-2", "KEY-3"] {
        assert!(
            !r.err.contains(req),
            "key {key:?} is valid by {req}\n{}",
            r.all()
        );
    }
}

/// KEY-1: a label starts and ends with alnum, has no `--`, and is 1 to 32 bytes.
#[test]
fn key_1_label_rules() {
    let s = Sandbox::new();
    for good in [
        "cos",
        "am+client-a",
        "pm+checkout",
        "worker+fix-race",
        "a1+b-2+c3",
        &"a".repeat(32),
    ] {
        key_parses(&s, good);
    }
    let long_label = "a".repeat(33);
    for bad in [
        "-pm",
        "pm-",
        "pm+-x",
        "pm+x-",
        "pm+a--b",
        "pm+",
        "+pm",
        "pm++x",
        "",
        &long_label,
    ] {
        key_refused(&s, bad, "KEY-1");
    }
}

/// KEY-2: a role key is at most 128 bytes.
#[test]
fn key_2_length_limit() {
    let s = Sandbox::new();
    let label = "a".repeat(32);
    // 4 labels of 32 bytes and 3 "+" = 131 bytes; 3 labels + "+" + 29 bytes = 128 bytes.
    let at_limit = format!("{label}+{label}+{label}+{}", "b".repeat(29));
    assert_eq!(at_limit.len(), 128);
    key_parses(&s, &at_limit);
    let over = format!("{label}+{label}+{label}+{}", "b".repeat(30));
    assert_eq!(over.len(), 129);
    key_refused(&s, &over, "KEY-2");
}

/// KEY-3: refuse a UUID shape, an uppercase letter, whitespace, a colon, a slash and an underscore.
#[test]
fn key_3_refuses_session_id_shapes() {
    let s = Sandbox::new();
    let uuid = mod_a::uuid_shaped(42);
    for bad in [
        uuid.as_str(),
        "PM+x",
        "pm+X",
        "pm +x",
        "pm+x ",
        "pm:x",
        "pm/x",
        "worker/fix-race",
        "pm+fix_race",
    ] {
        key_refused(&s, bad, "KEY-3");
    }
}

// ---- store ----

/// STO-1: one SQLite file under `ROLEKIT_HOME`, in WAL mode.
#[test]
fn sto_1_one_wal_file() {
    let (s, _) = reader_a_ok();
    s.ok(&["tick", "--now", &t0_plus(901)]);
    assert_eq!(s.sqlite_files().len(), 1, "{:?}", s.sqlite_files());
    assert_eq!(s.scalar("PRAGMA journal_mode"), "wal");
    for t in ["monitors", "events"] {
        assert_eq!(
            s.count("sqlite_master", &format!("type = 'table' AND name = '{t}'")),
            1,
            "table {t}"
        );
    }
}

/// STO-2: each row of each table except `roster` has a non-empty `scope`; an empty scope is refused.
#[test]
fn sto_2_scope_not_empty() {
    let (s, _) = reader_a_ok();
    s.ok(&["tick", "--now", &t0_plus(901)]);
    reader_b_failing(&s);
    for t in ["monitors", "events"] {
        assert!(s.count(t, "1 = 1") > 0, "{t} has rows");
        assert_eq!(
            s.count(t, "scope IS NULL OR scope = ''"),
            0,
            "{t} rows with no scope"
        );
    }
    let r = s.run(&[
        "monitor",
        "register",
        "reader-c",
        "--scope",
        "",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    assert_eq!(r.code, 2, "empty scope refused\n{}", r.all());
    assert!(r.err.contains("STO-2"), "{}", r.all());
    assert_eq!(s.count("monitors", "name = 'reader-c'"), 0);
}

/// STO-3: one `events` row for each transition and each refusal; no command changes an old row.
#[test]
fn sto_3_events_append_only() {
    let (s, _) = reader_a_ok();
    let before = s.sql("SELECT * FROM events ORDER BY id");
    assert_eq!(s.count("events", "kind = 'beat_ok'"), 1);
    s.ok(&["tick", "--now", &t0_plus(901)]);
    s.ok(&["tick", "--now", &t0_plus(1201)]);
    assert_eq!(s.count("events", "kind = 'alarm_raised'"), 1);
    assert_eq!(s.count("events", "kind = 'alarm_suppressed'"), 1);
    s.ok(&[
        "beat", "reader-a", "--ok", "--count", "2", "--proof", "cursor-2",
    ]);
    assert_eq!(s.count("events", "kind = 'recovered'"), 1);
    s.ok(&["beat", "reader-a", "--fail", "--reason", "timeout"]);
    assert_eq!(s.count("events", "kind = 'beat_fail'"), 1);
    s.ok(&[
        "beat",
        "reader-a",
        "--needs-hands",
        "--runbook",
        "pair the device",
    ]);
    assert_eq!(s.count("events", "kind = 'needs_hands'"), 1);
    let r = s.run(&[
        "monitor",
        "register",
        "reader-z",
        "--scope",
        "",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    assert_eq!(r.code, 2, "{}", r.all());
    assert_eq!(
        s.count("events", "kind = 'refused'"),
        1,
        "a refusal writes one events row"
    );

    let after = s.sql("SELECT * FROM events ORDER BY id");
    assert_eq!(
        &after[..before.len()],
        &before[..],
        "old events rows changed"
    );
    let ids: Vec<i64> = after.iter().map(|e| e["id"].as_i64().unwrap()).collect();
    assert!(
        ids.windows(2).all(|w| w[1] == w[0] + 1),
        "ids grow by 1: {ids:?}"
    );
}

// ---- monitor ----

/// MON-1, drill step 3: `beat --ok --count 0` is healthy and keeps state `ok`, with no alarm.
#[test]
fn mon_1_ok_count_0_is_healthy() {
    let (s, r) = reader_a_ok();
    let m = s.monitor("reader-a");
    assert_eq!(m["state"], "ok");
    assert_eq!(m["last_beat_kind"], "ok");
    assert_eq!(m["last_count"], 0);
    assert_eq!(m["last_proof"], "cursor-0");
    assert!(m["episode_id"].is_null());
    assert!(r.lines("ALARM").is_empty(), "{}", r.all());
}

/// MON-2, drill steps 3 and 6: an empty read and a failed read are different records.
#[test]
fn mon_2_empty_read_and_failed_read_differ() {
    let (s, _) = reader_a_ok();
    assert_eq!(s.monitor("reader-a")["last_beat_kind"], "ok");
    reader_b_failing(&s);
    let b = s.monitor("reader-b");
    assert_eq!(b["last_beat_kind"], "fail");
    assert_eq!(b["state"], "failing");
    assert_eq!(s.monitor("reader-a")["state"], "ok");
}

/// MON-3, drill step 4: the first tick after the deadline sets `late` and prints exactly one alarm.
#[test]
fn mon_3_first_tick_after_deadline_alarms_once() {
    let (s, _) = reader_a_ok();
    let r = s.ok(&["tick", "--now", &t0_plus(899)]);
    assert!(
        r.lines("ALARM").is_empty(),
        "before the deadline\n{}",
        r.all()
    );
    assert_eq!(s.monitor("reader-a")["state"], "ok");
    let r = s.ok(&["tick", "--now", &t0_plus(901)]);
    assert_eq!(r.lines("ALARM"), vec!["ALARM reader-a late"], "{}", r.all());
    let m = s.monitor("reader-a");
    assert_eq!(m["state"], "late");
    assert!(!m["episode_id"].is_null(), "an episode opens");
}

/// MON-4, drill steps 5 and 6: a later tick or fail beat in the episode prints no alarm, wakes no
/// model and increments `repeat_count`.
#[test]
fn mon_4_repeat_in_episode_is_silent_and_counted() {
    let (s, _) = reader_a_late();
    let r = s.ok(&["tick", "--now", &t0_plus(1201)]);
    assert!(r.lines("ALARM").is_empty(), "{}", r.all());
    assert_eq!(s.monitor("reader-a")["repeat_count"], 1);
    assert_eq!(s.wakes(), 0);

    let runs = reader_b_failing(&s);
    assert_eq!(alarm_lines(&runs).len(), 1);
    assert_eq!(s.monitor("reader-b")["repeat_count"], 19);
    assert_eq!(s.wakes(), 0);
}

/// MON-5, drill step 6: the first fail beat sets `failing` and prints exactly one alarm.
#[test]
fn mon_5_first_fail_alarms_once() {
    let s = Sandbox::new();
    let runs = reader_b_failing(&s);
    assert_eq!(
        runs[0].lines("ALARM"),
        vec!["ALARM reader-b failing"],
        "{}",
        runs[0].all()
    );
    assert_eq!(alarm_lines(&runs), vec!["ALARM reader-b failing"]);
    let m = s.monitor("reader-b");
    assert_eq!(m["state"], "failing");
    assert_eq!(m["last_beat_kind"], "fail");
    assert_eq!(s.wakes(), 0, "20 failed beats wake no model");
}

/// MON-6, drill step 7: an ok beat in an episode closes it and prints one `RECOVERED` line.
#[test]
fn mon_6_ok_beat_closes_episode() {
    let s = Sandbox::new();
    reader_b_failing(&s);
    let r = s.ok(&[
        "beat", "reader-b", "--ok", "--count", "4", "--proof", "cursor-4",
    ]);
    assert_eq!(
        r.lines("RECOVERED"),
        vec!["RECOVERED reader-b cursor-4"],
        "{}",
        r.all()
    );
    assert!(r.lines("ALARM").is_empty(), "{}", r.all());
    let m = s.monitor("reader-b");
    assert_eq!(m["state"], "ok");
    assert!(m["episode_id"].is_null());
    assert_eq!(m["last_count"], 4);
    let r = s.ok(&[
        "beat", "reader-b", "--ok", "--count", "5", "--proof", "cursor-5",
    ]);
    assert!(
        r.lines("RECOVERED").is_empty(),
        "no episode, no RECOVERED line\n{}",
        r.all()
    );
}

/// MON-7, drill step 9: `--needs-hands` sets the state, stores the step, and stops alarms and wakes.
#[test]
fn mon_7_needs_hands_stops_retries_and_wakes() {
    let s = Sandbox::new();
    reader_b_failing(&s);
    s.ok(&[
        "beat", "reader-b", "--ok", "--count", "4", "--proof", "cursor-4",
    ]);
    s.ok(&[
        "beat",
        "reader-b",
        "--needs-hands",
        "--runbook",
        "pair the device",
    ]);
    let m = s.monitor("reader-b");
    assert_eq!(m["state"], "needs-hands");
    assert_eq!(m["last_beat_kind"], "needs-hands");
    assert_eq!(m["runbook_step"], "pair the device");
    for secs in [3_600, 7_200, 86_400] {
        let r = s.ok(&["tick", "--now", &t0_plus(secs)]);
        assert!(r.lines("ALARM").is_empty(), "{}", r.all());
    }
    assert_eq!(s.monitor("reader-b")["state"], "needs-hands");
    assert_eq!(s.wakes(), 0);
}

/// MON-8, drill step 8: after `require-canary`, only `--ok --canary` closes the episode and clears it.
#[test]
fn mon_8_canary_required_until_canary_beat() {
    let (s, _) = reader_a_late();
    s.ok(&["monitor", "require-canary", "reader-a"]);
    assert_eq!(s.monitor("reader-a")["canary_required"], 1);

    let r = s.ok(&[
        "beat", "reader-a", "--ok", "--count", "1", "--proof", "cursor-1",
    ]);
    assert!(r.lines("RECOVERED").is_empty(), "{}", r.all());
    let m = s.monitor("reader-a");
    assert!(!m["episode_id"].is_null(), "episode stays open");
    assert_eq!(m["canary_required"], 1);
    assert_ne!(m["state"], "ok");

    let r = s.ok(&[
        "beat", "reader-a", "--ok", "--count", "1", "--proof", "cursor-1", "--canary",
    ]);
    assert_eq!(
        r.lines("RECOVERED"),
        vec!["RECOVERED reader-a cursor-1"],
        "{}",
        r.all()
    );
    let m = s.monitor("reader-a");
    assert!(m["episode_id"].is_null());
    assert_eq!(m["canary_required"], 0);
    assert_eq!(m["state"], "ok");
}

/// MON-9: a non-critical alarm waits until the owner's quiet hours end. SPEC names no interface for
/// quiet hours, so the monitor lane chose `ROLEKIT_QUIET_HOURS=<start>-<end>` (UTC hours). The
/// alarm waits (the state still changes) and prints once at the first tick after the hours end.
#[test]
fn mon_9_quiet_hours_hold_alarm() {
    let s = Sandbox::new();
    s.ok(&[
        "monitor",
        "register",
        "reader-a",
        "--scope",
        "default",
        "--interval",
        "300",
        "--late-after",
        "3",
    ]);
    s.set_now(T0);
    s.ok(&[
        "beat", "reader-a", "--ok", "--count", "0", "--proof", "cursor-0",
    ]);
    let quiet = [("ROLEKIT_QUIET_HOURS", "11-14")];
    // T0 is 12:00 UTC: inside the quiet hours. The tick at +901s goes late and holds the alarm.
    let r = s.run_env(&["tick", "--now", &t0_plus(901)], &quiet);
    assert_eq!(r.code, 0, "{}", r.all());
    assert!(r.lines("ALARM").is_empty(), "alarm held\n{}", r.all());
    assert_eq!(s.monitor("reader-a")["state"], "late");
    // 14:00 UTC ends the quiet hours: one alarm line, then none.
    let r = s.run_env(&["tick", "--now", &t0_plus(7200)], &quiet);
    assert_eq!(r.lines("ALARM"), vec!["ALARM reader-a late"], "{}", r.all());
    let r = s.run_env(&["tick", "--now", &t0_plus(7500)], &quiet);
    assert!(r.lines("ALARM").is_empty(), "{}", r.all());
}

// ---- fake adapter ----

/// RUN-1: the fake adapter makes the runner calls in memory, with no account, network or model.
/// The five calls that exist today run through the library; `observe` waits for its lane.
#[test]
fn run_1_fake_calls_in_memory() {
    use rolekit::runner::{Agent, Fake, Runner};
    let f = Fake::in_memory();
    let id = f
        .spawn(&["role=worker+a".to_string(), "scope=default".to_string()])
        .unwrap();
    f.send(&id, "hello").unwrap();
    assert_eq!(f.inbox(&id), vec!["hello".to_string()]);
    assert_eq!(
        f.list(&["role=worker+a".to_string()]).unwrap(),
        vec![id.clone()]
    );
    assert_eq!(f.inspect(&id).unwrap(), Agent::Live);
    f.archive(&id).unwrap();
    assert_eq!(f.inspect(&id).unwrap(), Agent::Archived);
    assert!(f.list(&[]).unwrap().is_empty());
}

/// RUN-1: the sixth call, `observe` (cursor in, events and the next cursor out). The trait of the
/// seed crate has no `observe`; this test waits for it (see the lane report).
#[test]
fn run_1_fake_observe() {
    use rolekit::adapters::Obs;
    use rolekit::runner::{Fake, Runner};
    let f = Fake::in_memory();
    let id = f.spawn(&["role=worker+a".to_string()]).unwrap();
    assert_eq!(f.observe(0).unwrap(), (vec![], 0));
    f.push_event("turn_failure", &id).unwrap();
    f.push_event("manual_archive", &id).unwrap();
    let (events, next) = f.observe(0).unwrap();
    assert_eq!(
        events,
        vec![
            Obs::TurnFailure {
                session: id.clone()
            },
            Obs::ManualArchive {
                session: id.clone()
            }
        ]
    );
    assert_eq!(next, 2);
    assert!(
        f.observe(next).unwrap().0.is_empty(),
        "observe repeats nothing"
    );
}

/// RUN-2: adapter `spawn` attaches the labels `role`, `spawned_by_role`, `scope` and sets
/// `ROLEKIT_SESSION`. Black box: `delegate` spawns a child through the fake adapter; the child
/// session carries the three labels and `whoami` from that session resolves its role key.
#[test]
fn run_2_spawn_labels_and_session() {
    let s = Sandbox::new();
    s.ledger_roster();
    let pm = s.bind("pm+x");
    let child = s.delegate(&pm, "worker+a");
    let labelled = s.sessions(&["role=worker+a", "spawned_by_role=pm+x", "scope=default"]);
    assert_eq!(labelled, vec![child.clone()]);
    let r = s.ok_as(&child, &["whoami"]);
    assert_eq!(r.out.trim(), "worker+a", "{}", r.all());
}

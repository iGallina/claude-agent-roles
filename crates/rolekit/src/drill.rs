//! `rolekit drill blind-reader`: the exit-test drill of Phase 1 (SPEC GEN-1, GEN-2, GEN-5, MON-1
//! to MON-8). It runs on a sandbox home with the fake adapter and an injected clock, offline. It
//! works in `<home>/drill`, wiped at the start, and leaves the rest of the home alone.
use crate::error::{ERR, Res, fail};
use crate::monitor::{self, Beat, Mon, REFUSED};
use crate::runner::{Fake, RUNNER_VAR};
use crate::{clock, db};
use rusqlite::Connection;
use std::path::Path;
use std::process::Command;

/// GEN-2: a drill runs only on a home that `init --sandbox` made, and only with the fake adapter.
pub fn require_sandbox(home: &Path) -> Res<()> {
    let valid = "rolekit init --sandbox, then ROLEKIT_HOME=<that home> rolekit drill blind-reader";
    if !db::is_sandbox(home) {
        return fail(
            REFUSED,
            format!(
                "refused GEN-2: {} has no sandbox mark. Valid: {valid}",
                home.display()
            ),
        );
    }
    match std::env::var(RUNNER_VAR) {
        // Q2: a sandbox home plus an offline adapter: `fake` or the sandboxed `cli` adapter.
        Ok(v) if !v.is_empty() && v != "fake" && v != "cli" => fail(
            REFUSED,
            format!(
                "refused GEN-2: a drill runs with an offline adapter (fake or cli) only, {RUNNER_VAR}={v:?}. Valid: unset {RUNNER_VAR}"
            ),
        ),
        _ => Ok(()),
    }
}

struct Drill {
    conn: Connection,
    fake: Fake,
    t0: i64,
    log: Vec<String>,
}

fn must(step: u32, cond: bool, what: impl Into<String>) -> Res<()> {
    if cond {
        Ok(())
    } else {
        fail(ERR, format!("drill step {step}: {}", what.into()))
    }
}

impl Drill {
    fn mon(&self, name: &str) -> Mon {
        monitor::get(&self.conn, name)
            .expect("store")
            .expect("registered")
    }
    fn reg(&mut self, name: &str) -> Res<()> {
        monitor::register(&mut self.conn, name, "default", 300, 3, self.t0)
    }
    fn beat(&mut self, name: &str, b: Beat, dt: i64) -> Res<Vec<String>> {
        monitor::beat(&mut self.conn, name, b, self.t0 + dt, None)
    }
    fn tick(&mut self, dt: i64) -> Res<Vec<String>> {
        monitor::tick(&mut self.conn, self.t0 + dt, None)
    }
    fn pass(&mut self, step: u32, what: &str) {
        self.log.push(format!("step {step}: {what}"));
    }
}

/// Step 1: with `ROLEKIT_HOME` unset, three commands exit non-zero and write no file.
fn unset_home(probe: &Path) -> Res<()> {
    let exe =
        std::env::current_exe().or_else(|e| fail(ERR, format!("cannot find the binary: {e}")))?;
    let cmds: [&[&str]; 3] = [
        &["tick"],
        &["beat", "demo", "--ok", "--count", "0", "--proof", "p0"],
        &["drill", "blind-reader"],
    ];
    for args in cmds {
        let out = Command::new(&exe)
            .args(args)
            .env_clear()
            .env("HOME", probe)
            .current_dir(probe)
            .output()
            .or_else(|e| fail(ERR, format!("cannot run {}: {e}", exe.display())))?;
        must(
            1,
            out.status.code().is_some_and(|c| c != 0),
            format!("{args:?} exited 0 with ROLEKIT_HOME unset"),
        )?;
        let n = std::fs::read_dir(probe).map(|d| d.count()).unwrap_or(1);
        must(
            1,
            n == 0,
            format!("{args:?} wrote a file with ROLEKIT_HOME unset"),
        )?;
    }
    Ok(())
}

pub fn blind_reader(home: &Path) -> Res<Vec<String>> {
    let work = home.join("drill");
    if work.exists() {
        std::fs::remove_dir_all(&work)
            .or_else(|e| fail(ERR, format!("{}: {e}", work.display())))?;
    }
    let probe = work.join("probe");
    std::fs::create_dir_all(&probe).or_else(|e| fail(ERR, format!("{}: {e}", probe.display())))?;
    let mut d = {
        db::init(&work, true)?;
        Drill {
            conn: db::open(&work)?,
            fake: Fake::persisted(&work)?,
            t0: clock::now_secs()?,
            log: vec![],
        }
    };

    unset_home(&probe)?;
    d.pass(
        1,
        "ROLEKIT_HOME unset: tick, beat and drill exit non-zero and write no file (GEN-1)",
    );

    d.reg("reader-a")?;
    let out = d.beat(
        "reader-a",
        Beat::Ok {
            count: 0,
            proof: "cursor-0".into(),
            canary: false,
        },
        0,
    )?;
    let m = d.mon("reader-a");
    must(
        3,
        out.is_empty()
            && m.state == "ok"
            && m.last_beat_kind.as_deref() == Some("ok")
            && m.last_count == Some(0),
        "ok beat with count 0",
    )?;
    d.pass(3, "ok beat with count 0 keeps state ok, no alarm (MON-1)");

    let out = d.tick(901)?;
    must(
        4,
        out == ["ALARM reader-a late"],
        format!("late tick printed {out:?}"),
    )?;
    must(4, d.mon("reader-a").state == "late", "state is not late")?;
    must(
        4,
        d.tick(901)?.is_empty(),
        "a second tick at the same time printed an alarm",
    )?;
    d.pass(4, "clock +901s: one ALARM reader-a late (MON-3, GEN-5)");

    let out = d.tick(1201)?;
    must(
        5,
        out.is_empty() && d.mon("reader-a").repeat_count >= 1,
        format!("later tick printed {out:?}"),
    )?;
    must(5, d.fake.wakes() == 0, "a model woke")?;
    d.pass(
        5,
        "clock +1201s: no alarm, repeat counted, 0 model wakes (MON-4)",
    );

    d.reg("reader-b")?;
    let mut alarms = Vec::new();
    for _ in 0..20 {
        alarms.extend(d.beat(
            "reader-b",
            Beat::Fail {
                reason: "timeout".into(),
            },
            1300,
        )?);
    }
    let m = d.mon("reader-b");
    must(
        6,
        alarms == ["ALARM reader-b failing"],
        format!("alarms {alarms:?}"),
    )?;
    must(
        6,
        m.state == "failing" && m.last_beat_kind.as_deref() == Some("fail") && m.repeat_count == 19,
        format!("{m:?}"),
    )?;
    must(6, d.fake.wakes() == 0, "a model woke")?;
    d.pass(
        6,
        "20 failed beats: one ALARM reader-b failing, repeat 19, 0 model wakes (MON-2, MON-5)",
    );

    let out = d.beat(
        "reader-b",
        Beat::Ok {
            count: 4,
            proof: "cursor-4".into(),
            canary: false,
        },
        1400,
    )?;
    let m = d.mon("reader-b");
    must(
        7,
        out == ["RECOVERED reader-b cursor-4"] && m.state == "ok" && m.episode_id.is_none(),
        format!("{out:?} {m:?}"),
    )?;
    d.pass(
        7,
        "ok beat: state ok, episode closed, one RECOVERED reader-b cursor-4 (MON-6)",
    );

    monitor::require_canary(&mut d.conn, "reader-a", d.t0 + 1500)?;
    let out = d.beat(
        "reader-a",
        Beat::Ok {
            count: 2,
            proof: "plain".into(),
            canary: false,
        },
        1500,
    )?;
    let m = d.mon("reader-a");
    must(
        8,
        out.is_empty() && m.episode_id.is_some() && m.canary_required,
        "a plain ok beat closed the episode",
    )?;
    let out = d.beat(
        "reader-a",
        Beat::Ok {
            count: 2,
            proof: "canary-1".into(),
            canary: true,
        },
        1600,
    )?;
    let m = d.mon("reader-a");
    must(
        8,
        out == ["RECOVERED reader-a canary-1"] && m.episode_id.is_none() && !m.canary_required,
        format!("{out:?}"),
    )?;
    d.pass(8, "canary: plain ok keeps the episode open, ok with canary closes it and clears the flag (MON-8)");

    d.beat(
        "reader-b",
        Beat::NeedsHands {
            runbook: "pair the device".into(),
        },
        1700,
    )?;
    let m = d.mon("reader-b");
    must(
        9,
        m.state == "needs-hands" && m.runbook_step.as_deref() == Some("pair the device"),
        format!("{m:?}"),
    )?;
    for i in 1..=3 {
        let dt = 1700 + 10_000 * i;
        // reader-a keeps beating, so that only reader-b is silent.
        d.beat(
            "reader-a",
            Beat::Ok {
                count: 1,
                proof: format!("cursor-{i}"),
                canary: false,
            },
            dt,
        )?;
        let out = d.tick(dt)?;
        must(
            9,
            out.is_empty(),
            format!("tick printed {out:?} in needs-hands"),
        )?;
    }
    must(9, d.fake.wakes() == 0, "a model woke")?;
    d.pass(
        9,
        "needs-hands: step stored, 3 ticks print nothing, 0 model wakes (MON-7)",
    );

    d.log.push("drill blind-reader: PASS".into());
    Ok(d.log)
}

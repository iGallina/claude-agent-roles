//! `rolekit drill adapter --fixture paseo`, steps 1 to 4 (Phase 5, drill 2; OUT-3, ADP-1..ADP-4).
use super::{PaseoAdapter, Reaction, Replay, TurnVerdict};
use crate::adapters::{Adapter, FakeAdapter, cli, conformance};
use crate::error::{ERR, Res, fail};
use crate::receipt::{Alarm, Probe, Receipt, SendChannel, Status};
use std::path::Path;

/// Run steps 1 to 3 on a sandbox `home`. Prints one line for each check. Exit 0 when all pass.
pub fn run(home: &Path) -> Res<()> {
    // Step 1: replay with no daemon.
    let r = Replay::recorded();
    let leases = r.leases();
    let a = PaseoAdapter::new(r, leases.clone())?;
    let (rs, _) = a.observe_reacting(0)?;
    let count = |f: fn(&Reaction) -> bool| rs.iter().filter(|(_, x)| f(x)).count();
    let checks = [
        (
            "turn failure gives a rotation",
            count(|x| matches!(x, Reaction::Rotate { .. })) == 1,
        ),
        (
            "manual archive gives a vacant lease and one alarm",
            count(|x| matches!(x, Reaction::Vacant { alarm: true, .. })) == 1,
        ),
        (
            "old permission prompt gives one BLOCKED row",
            count(|x| matches!(x, Reaction::Blocked { .. })) == 1,
        ),
        (
            "unsupported model gives a spawn refusal",
            count(|x| matches!(x, Reaction::SpawnRefused { .. })) == 1,
        ),
    ];
    let mut bad = 0;
    for (what, ok) in checks {
        println!("step 1: {} {what}", if ok { "ok  " } else { "FAIL" });
        bad += usize::from(!ok);
    }
    // F-101 (DSK-26): a session's turn end goes through the desk check.
    let turns = a.check_turn_ends(0)?;
    let verdict = |n: usize| turns.get(n).map(|(_, v)| v.clone());
    let sends_after_refusal = a.daemon().sends_to(
        &turns
            .first()
            .map(|(t, _)| t.session.clone())
            .unwrap_or_default(),
    );
    let desk_checks = [
        (
            "turn end with a URL passes the desk check",
            verdict(0) == Some(TurnVerdict::Passed),
        ),
        (
            "turn end that asks the owner outside the desk is refused",
            matches!(verdict(1), Some(TurnVerdict::Refused { .. })) && sends_after_refusal == 1,
        ),
    ];
    for (what, ok) in desk_checks {
        println!("step 1: {} {what}", if ok { "ok  " } else { "FAIL" });
        bad += usize::from(!ok);
    }
    let mut sends_to_retired = 0;
    for (id, l) in &leases {
        if l.state == super::LeaseState::Retired {
            let _ = a.send(id, "wake up");
            sends_to_retired += a.daemon().sends_to(id);
        }
    }
    let ok = sends_to_retired == 0;
    println!(
        "step 1: {} zero send calls to a retired session ({sends_to_retired})",
        if ok { "ok  " } else { "FAIL" }
    );
    bad += usize::from(!ok);

    // Step 2: the conformance suite on fake and on cli.
    let cli_dir = home.join("drill-cli");
    let cli = cli::CliAdapter::new(&cli_dir, vec!["sleep".into(), "30".into()])?;
    let cli_exit = cli::CliAdapter::new(&home.join("drill-cli-exit"), vec!["true".into()])?;
    let fake_exit = FakeAdapter::exiting();
    for (name, adapter, exiter) in [
        (
            "fake",
            &FakeAdapter::new() as &dyn Adapter,
            &fake_exit as &dyn Adapter,
        ),
        ("cli", &cli as &dyn Adapter, &cli_exit as &dyn Adapter),
    ] {
        match conformance(adapter, exiter) {
            Ok(()) => println!("step 2: ok   conformance on {name}"),
            Err(e) => {
                println!("step 2: FAIL conformance on {name}: {e}");
                bad += 1;
            }
        }
    }
    if bad > 0 {
        return fail(ERR, format!("drill adapter: {bad} check(s) failed"));
    }
    println!("drill adapter: steps 1-2 passed; step 3 is `rolekit doctor` on this home");
    Ok(())
}

/// Step 4 (`OUT-3`, F-75): outward send with a probe that times out becomes `uncertain`, raises
/// one alarm, and 3 later `tick` calls send nothing.
pub fn run_step4() -> Res<()> {
    #[derive(Default)]
    struct CountingChannel {
        sends: usize,
    }
    impl SendChannel for CountingChannel {
        fn send(&mut self, _: &str) -> Result<(), String> {
            self.sends += 1;
            Ok(())
        }
    }
    struct TimeoutProbe;
    impl Probe for TimeoutProbe {
        fn read_back(&mut self, _: &str) -> Result<Option<String>, String> {
            Err("probe timed out".into())
        }
    }
    #[derive(Default)]
    struct CountingAlarm {
        count: usize,
    }
    impl Alarm for CountingAlarm {
        fn raise(&mut self, _: &str) {
            self.count += 1;
        }
    }

    let mut receipt = Receipt::new("out-drill-1", "email", "drill payload", "rev-1");
    let approved = receipt.approve("drill payload", "rev-1");
    let mut channel = CountingChannel::default();
    let mut probe = TimeoutProbe;
    let mut alarm = CountingAlarm::default();
    receipt.send_once(&mut channel, &mut probe, &mut alarm);
    let sends_after_first = channel.sends;
    for _ in 0..3 {
        receipt.tick(&mut channel, &mut probe, &mut alarm);
    }
    let ok = approved
        && receipt.status == Status::Uncertain
        && alarm.count == 1
        && sends_after_first == 1
        && channel.sends == 1;
    println!(
        "step 4: {} outward probe timeout -> uncertain, {} alarm, 3 ticks sent {}",
        if ok { "ok  " } else { "FAIL" },
        alarm.count,
        channel.sends - sends_after_first
    );
    if !ok {
        return fail(
            ERR,
            format!(
                "drill adapter step 4 failed: status={:?} alarms={} sends={}",
                receipt.status, alarm.count, channel.sends
            ),
        );
    }
    Ok(())
}

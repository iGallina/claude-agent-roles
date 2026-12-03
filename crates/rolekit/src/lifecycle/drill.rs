//! `rolekit drill replace-holder`: the Phase 3 exit drill. In-memory stores and the `fake` runner,
//! so it needs no account, no model and no network. Each step asserts; the first failure exits `1`.
use super::archive::closer;
use super::authority::{Caller, ack_cmd, archive_cmd, rotate_cmd};
use super::mem::{MemLeases, MemMessages};
use super::model::*;
use super::observe::{FakeDone, FakeObserver, MemInputs, Policy};
use super::rotate::Deps;
use super::tick::tick;
use crate::error::{ERR, Res, USAGE, fail};
use crate::runner::{Agent, Fake, Runner};
use crate::state::Kind;

fn check(ok: bool, what: &str) -> Res<()> {
    if ok {
        println!("  ok: {what}");
        Ok(())
    } else {
        fail(ERR, format!("drill failed: {what}"))
    }
}

pub fn run(args: &[String]) -> Res<()> {
    match args {
        [name] if name == "replace-holder" => replace_holder(),
        _ => fail(USAGE, "usage: rolekit drill replace-holder"),
    }
}

fn bind(
    leases: &MemLeases,
    runner: &Fake,
    key: &str,
    parent: Option<&str>,
    kind: Kind,
) -> Res<String> {
    let session = runner.spawn(&[format!("role={key}")])?;
    let b = Bind {
        role_key: key.into(),
        session: session.clone(),
        spawned_by_role: parent.map(String::from),
        reply_to_role: parent.map(String::from),
        scope: "drill".into(),
        kind,
        done_when: None,
    };
    leases.bind(b)?;
    Ok(session)
}

fn replace_holder() -> Res<()> {
    let (leases, msgs, runner) = (MemLeases::new(), MemMessages::new(), Fake::in_memory());
    let (obs, inputs, done) = (FakeObserver::new(), MemInputs::new(), FakeDone::default());
    let d = || Deps {
        leases: &leases,
        msgs: &msgs,
        runner: &runner,
        obs: &obs,
        notes: &inputs,
        state: &inputs,
        done: &done,
    };
    let policy = Policy::new(100_000);

    println!(
        "step 1: bind pm+x (generation 1), two children, one pending report; A cannot take a turn"
    );
    let a = bind(&leases, &runner, "pm+x", None, Kind::Perennial)?;
    bind(
        &leases,
        &runner,
        "worker+one",
        Some("pm+x"),
        Kind::Ephemeral,
    )?;
    bind(
        &leases,
        &runner,
        "worker+two",
        Some("pm+x"),
        Kind::Ephemeral,
    )?;
    inputs.put_state("pm+x", "NEXT: review the open report");
    let row = msgs.enqueue(Message {
        id: 0,
        kind: "report".into(),
        from_role: "worker+one".into(),
        to_role: "pm+x".into(),
        generation: 1,
        status: MsgStatus::Queued,
        payload_path: "payloads/report-1.md".into(),
        origin: Some("owner: finish the review".into()),
    });
    obs.cannot_take_turn(&a);

    println!("step 2: tick rotates with zero calls to A");
    let r = tick(&d(), &policy)?;
    r.lines.iter().for_each(|l| println!("  {l}"));
    let b = leases.current("pm+x").expect("lease");
    check(
        b.generation == 2 && b.state == LeaseState::Active && b.holder_session_id != a,
        "pm+x has holder B at generation 2",
    )?;
    check(
        runner.inbox(&a).is_empty(),
        "the fake adapter shows zero send calls to A",
    )?;
    check(
        runner
            .inbox(&b.holder_session_id)
            .iter()
            .any(|t| t.starts_with(&format!("ROW {} report", row.id))),
        "the report reached B",
    )?;

    println!("step 3: two concurrent operator rotations leave one active lease");
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                gate.wait();
                let _ = rotate_cmd(&d(), &Caller::Operator, "pm+x");
            });
        }
    });
    let active = leases
        .all()
        .iter()
        .filter(|l| l.role_key == "pm+x" && l.state == LeaseState::Active)
        .count();
    check(active == 1, "exactly one active lease for pm+x")?;

    println!("step 4: a stale ack as A exits 2 and changes no row");
    let before = msgs.get(row.id);
    let e = ack_cmd(&d(), &Caller::Session(a.clone()), row.id).err();
    check(
        e.as_ref().map(|e| e.code) == Some(REFUSED),
        "ack as generation 1 exits 2",
    )?;
    check(msgs.get(row.id) == before, "the row status did not change")?;

    println!("step 5: the closer spares a healthy lease; archive lists both children first");
    let holder = leases.current("pm+x").expect("lease").holder_session_id;
    check(
        closer(&d(), std::slice::from_ref(&holder))?.is_empty(),
        "the closer archived nothing",
    )?;
    let mut listed = vec![];
    archive_cmd(&d(), &Caller::Operator, "pm+x", &mut |l| {
        println!("  {l}");
        listed.push(l.to_string());
    })?;
    check(
        listed
            == [
                "child worker+one generation 1",
                "child worker+two generation 1",
            ],
        "both child leases listed before the archive",
    )?;
    check(
        runner.inspect(&holder)? == Agent::Archived
            && leases.current("pm+x").map(|l| l.state) == Some(LeaseState::Retired),
        "pm+x is archived",
    )?;

    println!("step 6: a holder archived outside rolekit gives one alarm over two ticks");
    let y = bind(&leases, &runner, "pm+y", None, Kind::Perennial)?;
    runner.archive(&y)?;
    let lines: Vec<String> = (0..2)
        .flat_map(|_| tick(&d(), &policy).map(|r| r.lines).unwrap_or_default())
        .collect();
    lines.iter().for_each(|l| println!("  {l}"));
    check(
        leases.current("pm+y").map(|l| l.state) == Some(LeaseState::Vacant),
        "pm+y is vacant",
    )?;
    check(
        lines.iter().filter(|l| l.starts_with("ALARM pm+y")).count() == 1,
        "exactly one alarm",
    )?;

    println!("step 7: rotate and archive with a session identity exit 2 and change no state");
    let z = bind(&leases, &runner, "pm+z", None, Kind::Perennial)?;
    let (snapshot, me) = (leases.all(), Caller::Session(z.clone()));
    check(
        rotate_cmd(&d(), &me, "pm+z").err().map(|e| e.code) == Some(REFUSED),
        "rotate exits 2",
    )?;
    check(
        archive_cmd(&d(), &me, "pm+z", &mut |_| {})
            .err()
            .map(|e| e.code)
            == Some(REFUSED),
        "archive exits 2",
    )?;
    check(
        leases.all() == snapshot && runner.inspect(&z)? == Agent::Live,
        "no state changed",
    )?;

    println!("drill replace-holder: ok");
    Ok(())
}

//! `rolekit drill replace-holder`: the Phase 3 exit drill. It runs through the SQL stores of a
//! sandbox home (the tables `leases`, `messages` and `events`) and the `fake` runner, so it needs
//! no account, no model and no network. Each step asserts; the first failure exits `1`.
use super::archive::closer;
use super::authority::{Caller, archive_cmd, rotate_cmd};
use super::model::*;
use super::observe::{FileInputs, ShellDoneWhen};
use super::rotate::Deps;
use super::tick::tick;
use crate::error::{ERR, Fail, Res, USAGE, fail};
use crate::runner::{Agent, Fake, Runner};
use crate::state::{Kind, Roster};
use crate::wiring_lifecycle::{Observation, SqlLeases, SqlMessages, policy};
use std::path::Path;

fn check(ok: bool, what: &str) -> Res<()> {
    if ok {
        println!("  ok: {what}");
        Ok(())
    } else {
        fail(ERR, format!("drill failed: {what}"))
    }
}

/// Keys the drill binds. A home that holds one of them has run the drill before.
const KEYS: [&str; 5] = ["pm+x", "pm+y", "pm+z", "worker+one", "worker+two"];

pub fn run(args: &[String]) -> Res<()> {
    match args {
        [name] if name == "replace-holder" => {
            let home = crate::guard::check()?;
            crate::drill::require_sandbox(&home)?;
            replace_holder(&home)
        }
        _ => fail(USAGE, "usage: rolekit drill replace-holder"),
    }
}

/// Build the dependencies over one new connection and run `f` on them.
fn with<T>(home: &Path, runner: &Fake, f: impl FnOnce(&Deps) -> T) -> Res<T> {
    let conn = crate::ledger::open(home)?;
    let roster = Roster::load(home)?;
    let now = crate::clock::now()?;
    let leases = SqlLeases::new(&conn, &roster, now.clone());
    let msgs = SqlMessages { conn: &conn, now };
    let inputs = FileInputs {
        home: home.to_path_buf(),
    };
    let done = ShellDoneWhen::in_dir(home);
    let d = Deps {
        leases: &leases,
        msgs: &msgs,
        runner,
        obs: &Observation { home, runner },
        notes: &inputs,
        state: &inputs,
        done: &done,
    };
    Ok(f(&d))
}

fn bind(home: &Path, runner: &Fake, key: &str, parent: Option<&str>, kind: Kind) -> Res<String> {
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
    with(home, runner, |d| d.leases.bind(b))??;
    Ok(session)
}

fn replace_holder(home: &Path) -> Res<()> {
    let runner = Fake::persisted(home)?;
    let used = with(home, &runner, |d| {
        KEYS.iter().any(|k| d.leases.current(k).is_some())
    })?;
    if used {
        return fail(
            REFUSED,
            "refused GEN-2: this sandbox home ran the drill before. Valid: rolekit init --sandbox in a new ROLEKIT_HOME",
        );
    }
    let roster = Roster::load(home)?;
    let pol = policy(&roster);
    let current = |k: &str| with(home, &runner, |d| d.leases.current(k));
    let all = || with(home, &runner, |d| d.leases.all());
    let tick_lines =
        || -> Res<Vec<String>> { with(home, &runner, |d| tick(d, &pol))?.map(|r| r.lines) };

    println!(
        "step 1: bind pm+x (generation 1), two children, one pending report; A cannot take a turn"
    );
    let a = bind(home, &runner, "pm+x", None, Kind::Perennial)?;
    bind(home, &runner, "worker+one", Some("pm+x"), Kind::Ephemeral)?;
    bind(home, &runner, "worker+two", Some("pm+x"), Kind::Ephemeral)?;
    std::fs::create_dir_all(home.join("state")).map_err(|e| Fail {
        code: ERR,
        msg: format!("state dir: {e}"),
    })?;
    crate::store::write_atomic(
        &home.join("state"),
        "pm+x.md",
        b"NEXT: review the open report",
    )?;
    let row = with(home, &runner, |d| {
        d.msgs.enqueue(Message {
            id: 0,
            kind: "report".into(),
            from_role: "worker+one".into(),
            to_role: "pm+x".into(),
            generation: 1,
            status: MsgStatus::Queued,
            payload_path: "payloads/report-1.md".into(),
            scope: "drill".into(),
            report_state: Some("DONE".into()),
            origin: Some("owner: finish the review".into()),
        })
    })?;
    runner.push_event("turn_failure", &a)?;

    println!("step 2: tick rotates with zero calls to A");
    let lines = tick_lines()?;
    lines.iter().for_each(|l| println!("  {l}"));
    let b = current("pm+x")?.expect("lease");
    check(
        b.generation == 2 && b.state == LeaseState::Active && b.holder_session_id != a,
        "pm+x has holder B at generation 2",
    )?;
    check(
        runner.inbox(&a).is_empty(),
        "the fake adapter shows zero send calls to A",
    )?;
    let to_b = runner.inbox(&b.holder_session_id);
    check(
        to_b.iter()
            .any(|t| t.contains("NEXT: review the open report")),
        "the state file reached B",
    )?;
    check(
        to_b.iter()
            .any(|t| t.starts_with(&format!("rolekit row {} delivery=", row.id))),
        "the report reached B",
    )?;

    println!("step 3: two concurrent operator rotations leave one active lease");
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                gate.wait();
                let _ = with(home, &runner, |d| rotate_cmd(d, &Caller::Operator, "pm+x"));
            });
        }
    });
    let active = all()?
        .iter()
        .filter(|l| l.role_key == "pm+x" && l.state == LeaseState::Active)
        .count();
    check(active == 1, "exactly one active lease for pm+x")?;

    println!("step 4: a stale ack as A exits 2 and changes no row");
    let get = || with(home, &runner, |d| d.msgs.get(row.id));
    let before = get()?;
    // F-07: the one ack path, `ledger::verbs::ack_at`, with the lease of A (now retired).
    let e = {
        let conn = crate::ledger::open(home)?;
        let stale = crate::leases::by_session(&conn, &a)?.expect("the lease of A");
        let ledger_roster = crate::ledger::cli::FileRoster::load(home)?;
        let events = crate::wiring::DbEvents { conn: &conn };
        let admission = crate::wiring::RosterAdmission(Roster::load(home)?);
        let door = crate::door::RealDoor::cwd();
        let l = crate::ledger::Ledger {
            conn: &conn,
            now: crate::clock::now_secs()?,
            roster: &ledger_roster,
            door: &door,
            admission: &admission,
            events: &events,
            runner: &runner,
        };
        crate::ledger::verbs::ack_at(&l, &stale, row.id as i64).err()
    };
    check(
        e.as_ref().map(|e| e.code) == Some(REFUSED),
        "ack as generation 1 exits 2",
    )?;
    check(get()? == before, "the row status did not change")?;

    println!("step 5: the closer spares a healthy lease; archive lists both children first");
    let holder = current("pm+x")?.expect("lease").holder_session_id;
    let spared = with(home, &runner, |d| closer(d, std::slice::from_ref(&holder)))??;
    check(spared.is_empty(), "the closer archived nothing")?;
    let mut listed = vec![];
    with(home, &runner, |d| {
        archive_cmd(d, &Caller::Operator, "pm+x", &mut |l| {
            println!("  {l}");
            listed.push(l.to_string());
        })
    })??;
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
            && current("pm+x")?.map(|l| l.state) == Some(LeaseState::Retired),
        "pm+x is archived",
    )?;

    println!("step 6: a holder archived outside rolekit gives one alarm over two ticks");
    let y = bind(home, &runner, "pm+y", None, Kind::Perennial)?;
    runner.archive(&y)?;
    let mut lines = tick_lines()?;
    lines.extend(tick_lines()?);
    lines.iter().for_each(|l| println!("  {l}"));
    check(
        current("pm+y")?.map(|l| l.state) == Some(LeaseState::Vacant),
        "pm+y is vacant",
    )?;
    check(
        lines.iter().filter(|l| l.starts_with("ALARM pm+y")).count() == 1,
        "exactly one alarm",
    )?;

    println!("step 7: rotate and archive with a session identity exit 2 and change no state");
    let z = bind(home, &runner, "pm+z", None, Kind::Perennial)?;
    let (snapshot, me) = (all()?, Caller::Session(z.clone()));
    let rotated = with(home, &runner, |d| rotate_cmd(d, &me, "pm+z"))?;
    check(
        rotated.err().map(|e| e.code) == Some(REFUSED),
        "rotate exits 2",
    )?;
    let archived = with(home, &runner, |d| archive_cmd(d, &me, "pm+z", &mut |_| {}))?;
    check(
        archived.err().map(|e| e.code) == Some(REFUSED),
        "archive exits 2",
    )?;
    check(
        all()? == snapshot && runner.inspect(&z)? == Agent::Live,
        "no state changed",
    )?;

    println!("drill replace-holder: ok");
    Ok(())
}

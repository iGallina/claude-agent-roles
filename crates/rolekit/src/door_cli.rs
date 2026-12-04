//! Commands of the door and origin lane: `decided`, `approval record|check`, `door mark-reversible`,
//! and the drill `door-replay`. `ledger::cli` builds the ledger and the caller, then calls `run`.
use crate::door::RealDoor;
use crate::error::{ERR, Fail, OK, Res, USAGE, fail, refuse_why};
use crate::leases::{self, Bind};
use crate::ledger::caller::Caller;
use crate::ledger::traits::{AllowAll, AskSpec, MemEvents, TestRoster};
use crate::ledger::{Ledger, deliver, open, tick, verbs};
use crate::origin;
use crate::runner::{Fake, Runner};
use std::collections::BTreeMap;

/// Commands that `ledger::cli` hands to this module.
pub const COMMANDS: [&str; 3] = ["decided", "approval", "door"];

pub const USAGE_LINES: &str = "  decided                                                 asks decided without you, with their undo
  approval record --key ASK-<id> --origin <FILE>          operator: bind the owner's words to the payload
  approval check --key ASK-<id>                           exit 0 only when the approved payload is unchanged
  door mark-reversible --key ASK-<id>                     operator: an `unknown` result was reversible";

/// `--flag value` pairs after the subcommand; any other token exits `2`.
fn flags(rest: &[String], allowed: &[&str], valid_cmd: &str) -> Res<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let mut it = rest.iter();
    while let Some(x) = it.next() {
        match (allowed.contains(&x.as_str()), it.next()) {
            (true, Some(v)) => {
                out.insert(x.clone(), v.clone());
            }
            _ => {
                return refuse_why("VRB-1", format!("unexpected {x:?}"), valid_cmd);
            }
        }
    }
    Ok(out)
}

fn need<'a>(f: &'a BTreeMap<String, String>, k: &str) -> Res<&'a str> {
    f.get(k).map(String::as_str).ok_or(Fail {
        code: USAGE,
        msg: format!("missing {k}"),
    })
}

pub fn run(l: &Ledger, who: &Caller, cmd: &str, rest: &[String]) -> Res<i32> {
    match (cmd, rest.split_first()) {
        ("decided", None) => {
            let scope = match who {
                Caller::Session(lease) => Some(lease.scope.as_str()),
                Caller::Operator => None,
            };
            for line in origin::decided_lines(l.conn, l.now, scope)? {
                println!("{line}");
            }
        }
        ("approval", Some((sub, args))) if sub == "record" => {
            let f = flags(
                args,
                &["--key", "--origin"],
                "rolekit approval record --key ASK-<id> --origin <FILE>",
            )?;
            let m = origin::approval_record(l, who, need(&f, "--key")?, need(&f, "--origin")?)?;
            println!("row {}", m.id);
        }
        ("approval", Some((sub, args))) if sub == "check" => {
            let f = flags(args, &["--key"], "rolekit approval check --key ASK-<id>")?;
            origin::approval_check(l, who, need(&f, "--key")?)?;
            println!("approved");
        }
        ("door", Some((sub, args))) if sub == "mark-reversible" => {
            let f = flags(
                args,
                &["--key"],
                "rolekit door mark-reversible --key ASK-<id>",
            )?;
            origin::mark_reversible(l, who, need(&f, "--key")?)?;
        }
        _ => return fail(USAGE, format!("usage:\n{USAGE_LINES}")),
    }
    Ok(OK)
}

// ---- drill door-replay ----

const T0: i64 = 1_769_860_800; // 2026-01-31T12:00:00Z
const SCOPE: &str = "drill";

fn check(cond: bool, what: &str) -> Res<()> {
    if cond {
        Ok(())
    } else {
        fail(ERR, format!("drill failed: {what}"))
    }
}

fn io(e: impl std::fmt::Display) -> Fail {
    Fail {
        code: ERR,
        msg: e.to_string(),
    }
}

/// `rolekit drill door-replay`: the three audited cases and the `unknown` count, offline, in a
/// temporary store, with the `fake` adapter and an injected clock (plan Phase 2, drill 2).
pub fn drill(rest: &[String]) -> Res<i32> {
    if rest != ["door-replay"] {
        return fail(USAGE, "usage: rolekit drill door-replay");
    }
    for line in door_replay()? {
        println!("{line}");
    }
    Ok(OK)
}

fn door_replay() -> Res<Vec<String>> {
    let dir = tempfile::tempdir().map_err(io)?;
    let home = dir.path();
    let conn = open(home)?;
    let fake = Fake::in_memory();
    let (roster, events) = (TestRoster::standard(), MemEvents::default());
    let door = RealDoor::all();
    let at = |t: i64| Ledger {
        conn: &conn,
        now: t,
        roster: &roster,
        door: &door,
        admission: &AllowAll,
        events: &events,
        runner: &fake,
    };
    let l = at(T0);
    let now = crate::clock::rfc3339(T0);
    let bind = |key: &str, parent: Option<&str>| -> Res<Caller> {
        let id = fake.spawn(&[])?;
        let lease = leases::bind(
            &conn,
            &Bind {
                role_key: key,
                session_id: &id,
                spawned_by_role: parent,
                reply_to_role: parent,
                scope: SCOPE,
            },
            &now,
        )?;
        Ok(Caller::Session(lease))
    };
    bind("pm+x", None)?;
    let worker = bind("worker+a", Some("pm+x"))?;
    let write = |name: &str, body: &str| -> Res<String> {
        let p = home.join(name);
        std::fs::write(&p, body).map_err(io)?;
        Ok(p.to_string_lossy().to_string())
    };
    let ask = |l: &Ledger, effect: &str, door: Option<&str>, raise: bool, due: Option<&str>| {
        let body = serde_json::json!({"options": [{"label": "go", "effect": effect, "undo": null, "door": door}], "recommended": 0, "raise": raise});
        let path = write(
            &format!("opt-{}.json", l.conn.last_insert_rowid()),
            &body.to_string(),
        )?;
        let spec = AskSpec::parse(&body.to_string())?;
        let verdict = l.door.classify(&spec)?;
        let (m, line) = verbs::ask(l, &worker, &spec, due, None)?;
        let extra = origin::after_ask(l.conn, home, &m, &verdict.rule, None, &path)?;
        Ok::<_, Fail>((m, line, extra, verdict))
    };

    // 1. Case A: a two-way effect proceeds with no owner touch, and is decided for 24 hours.
    let before = origin::decided_lines(&conn, T0, None)?.len();
    let (a, line, _, _) = ask(&l, "spawn-researcher", None, false, None)?;
    check(line == "PROCEED", "step 1: PROCEED")?;
    let decided: serde_json::Value =
        serde_json::from_str(a.decided.as_deref().unwrap_or("null")).map_err(io)?;
    check(
        decided["rule"] == "spawn-researcher"
            && decided["override_until"] == crate::clock::rfc3339(T0 + 86_400),
        "step 1: decided record with override_until = created_at + 24h",
    )?;
    check(
        origin::decided_lines(&conn, T0, None)?.len() == before + 1,
        "step 1: one new line in the decided list",
    )?;
    check(
        a.to_role.is_none(),
        "step 1: no row has the owner as receiver",
    )?;

    // 2. Case B: a deploy waits, also after due_at.
    let (b, line, extra, _) = ask(&l, "deploy", None, false, Some("10m"))?;
    check(line == format!("WAIT ASK-{}", b.id), "step 2: WAIT <key>")?;
    check(
        extra.first().is_some_and(|x| x.contains("continue")),
        "step 2: continue line",
    )?;
    deliver::deliver(&l)?;
    tick::tick(&at(T0 + 11 * 60))?;
    let state = verbs::get(&l, b.id)?.expect("row");
    check(
        state.decided.is_none() && state.status != "closed",
        "step 2: no option applied after due_at",
    )?;
    let key = format!("ASK-{}", b.id);
    check(
        origin::approval_check(&l, &worker, &key).is_err(),
        "step 2: no approval yet",
    )?;

    // 3. Case B, approval: the origin binds the payload and reaches the worker in 1 hop.
    let owner = write(
        "approval.json",
        r#"{"who":"owner","at":"2026-01-31T12:00:00Z","verbatim":"Approved: deploy now.","source":"drill://approval/1"}"#,
    )?;
    let ap = origin::approval_record(&l, &Caller::Operator, &key, &owner)?;
    deliver::deliver(&l)?;
    let ap = verbs::get(&l, ap.id)?.expect("row");
    check(
        ap.to_role.as_deref() == Some("worker+a") && ap.status == "delivered",
        "step 3: the approval reaches the worker",
    )?;
    check(
        origin::approval_check(&l, &worker, &key).is_ok(),
        "step 3: approval check exits 0",
    )?;
    let path = state.payload_path.clone().unwrap_or_default();
    let mut bytes = std::fs::read(&path).map_err(io)?;
    if let Some(last) = bytes.last_mut() {
        *last ^= 1;
    }
    std::fs::write(&path, bytes).map_err(io)?;
    check(
        origin::approval_check(&l, &worker, &key).is_err(),
        "step 3: one byte changed, approval check exits 2",
    )?;

    // 4. Case C: a worktree edit proceeds; a deploy marked two-way is refused; --raise waits.
    let (_, line, _, _) = ask(&l, "worktree-write", None, false, None)?;
    check(line == "PROCEED", "step 4: worktree-write proceeds")?;
    let lowered = ask(&l, "deploy", Some("two-way"), false, None);
    check(
        lowered.is_err_and(|e| e.code == 2 && e.msg.contains("DOOR-7")),
        "step 4: a lowered door exits 2",
    )?;
    let (_, line, _, _) = ask(&l, "worktree-write", None, true, None)?;
    check(line.starts_with("WAIT "), "step 4: --raise waits")?;

    // 5. An effect that the table does not list waits as `unknown`; the mark counts.
    let (u, line, extra, v) = ask(&l, "tune-the-cache", None, false, None)?;
    check(
        line.starts_with("WAIT ")
            && v.rule == "unknown"
            && extra.iter().any(|x| x == "rule unknown"),
        "step 5: WAIT with rule unknown",
    )?;
    check(
        origin::false_one_way(&conn)? == 0,
        "step 5: false_one_way 0",
    )?;
    origin::mark_reversible(&l, &Caller::Operator, &format!("ASK-{}", u.id))?;
    check(
        origin::false_one_way(&conn)? == 1,
        "step 5: false_one_way 1",
    )?;

    Ok((1..=5)
        .map(|n| format!("step {n} ok"))
        .chain(["door-replay: ok".to_string()])
        .collect())
}

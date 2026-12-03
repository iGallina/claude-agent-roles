//! Command line of the ledger verbs. A session verb takes no receiver, no stamp and no origin: any
//! other flag exits `2` (VRB-1, VRB-2, ORG-1). Registered from `cli.rs` with `dispatch`.
use super::caller::{self, Caller};
use super::traits::{AskSpec, RosterView};
use super::{Ledger, addr, deliver, drill, open, refuse, status, verbs};
use crate::clock;
use crate::error::{DRIFT, ERR, Fail, OK, Res, fail};
use crate::runner::Runner;
use std::collections::BTreeMap;
use std::path::Path;

/// Commands this module owns.
pub const COMMANDS: [&str; 14] = [
    "report", "ask", "answer", "escalate", "delegate", "pending", "ack", "send", "deliver",
    "status", "drill", "decided", "approval", "door",
];

pub const USAGE: &str =
    "  report --status <DONE|BLOCKED|PARTIAL> [--payload P]   to the reply_to_role of the caller
  ask --options <JSON> [--due 10m] [--raise] [--topic T]  PROCEED, or WAIT ASK-<id>
  answer --id <ID> --payload <P>                          to the sender of row <ID>
  escalate --payload <P>                                  to the parent of reply_to_role
  delegate --role <ROLE_KEY> --payload <P>                to a child role
  pending | ack --id <ID>                                 rows for the caller role, receipts
  send --to-role <ROLE_KEY> --payload <P> [--scope S] [--origin F]   operator only
  deliver | status | drill lost-reply";

/// Roster for the CLI: `<home>/roster.json` or the `solo` preset; an optional `parent` for each role.
pub struct FileRoster(BTreeMap<String, Option<String>>);

impl FileRoster {
    pub fn load(home: &Path) -> Res<FileRoster> {
        let text = match std::fs::read_to_string(home.join("roster.json")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                include_str!("../../../../presets/solo.json").to_string()
            }
            Err(e) => return fail(DRIFT, format!("roster.json unreadable: {e}")),
        };
        let v: serde_json::Value =
            serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("roster invalid: {e}")))?;
        let roles = v.get("roles").and_then(|r| r.as_object()).ok_or(Fail {
            code: DRIFT,
            msg: "roster has no roles".into(),
        })?;
        Ok(FileRoster(
            roles
                .iter()
                .map(|(k, r)| {
                    (
                        k.clone(),
                        r.get("parent").and_then(|p| p.as_str()).map(String::from),
                    )
                })
                .collect(),
        ))
    }
}

impl RosterView for FileRoster {
    fn has_type(&self, t: &str) -> bool {
        self.0.contains_key(t)
    }
    fn parent(&self, key: &str) -> Option<String> {
        let t = addr::role_type(key);
        let rest = key.strip_prefix(t).unwrap_or("");
        self.0.get(t)?.as_ref().map(|p| format!("{p}{rest}"))
    }
}

struct Parsed {
    flags: BTreeMap<String, String>,
    raise: bool,
}

fn parse(cmd: &str, rest: &[String], allowed: &[&str], bools: &[&str]) -> Res<Parsed> {
    let mut p = Parsed {
        flags: BTreeMap::new(),
        raise: false,
    };
    let mut it = rest.iter();
    while let Some(x) = it.next() {
        if bools.contains(&x.as_str()) {
            p.raise = true;
        } else if allowed.contains(&x.as_str()) {
            let Some(v) = it.next() else {
                return fail(crate::error::USAGE, format!("{x} needs a value"));
            };
            p.flags.insert(x.clone(), v.clone());
        } else {
            return Err(refuse(
                "VRB-1",
                format!(
                    "`{cmd}` takes no {x:?}: code computes receiver, stamps and origin. usage:\n{USAGE}"
                ),
            ));
        }
    }
    Ok(p)
}

fn need<'a>(p: &'a Parsed, flag: &str) -> Res<&'a str> {
    p.flags.get(flag).map(String::as_str).ok_or(Fail {
        code: crate::error::USAGE,
        msg: format!("missing {flag}"),
    })
}

fn id_arg(p: &Parsed) -> Res<i64> {
    need(p, "--id")?
        .trim_start_matches("ASK-")
        .parse()
        .or_else(|_| fail(crate::error::USAGE, "--id is not a row id"))
}

/// Runs a ledger command. `None` when `cmd` is not one of `COMMANDS`.
pub fn dispatch(cmd: &str, rest: &[String], home: &Path, runner: &dyn Runner) -> Option<Res<i32>> {
    COMMANDS
        .contains(&cmd)
        .then(|| run(cmd, rest, home, runner))
}

fn run(cmd: &str, rest: &[String], home: &Path, runner: &dyn Runner) -> Res<i32> {
    if cmd == "drill" {
        return drill::command(rest);
    }
    // Parse the whole line first: a refused line touches no store.
    const KEY: &str = "--idempotency-key";
    let p = match cmd {
        "report" => parse(cmd, rest, &["--status", "--payload", KEY], &[])?,
        "ask" => parse(
            cmd,
            rest,
            &["--options", "--due", "--topic", KEY],
            &["--raise"],
        )?,
        "answer" => parse(cmd, rest, &["--id", "--payload", KEY], &[])?,
        "escalate" => parse(cmd, rest, &["--payload", KEY], &[])?,
        "delegate" => parse(cmd, rest, &["--role", "--payload", KEY], &[])?,
        "ack" => parse(cmd, rest, &["--id"], &[])?,
        "send" => parse(
            cmd,
            rest,
            &["--to-role", "--payload", "--scope", "--origin", KEY],
            &[],
        )?,
        "approval" | "door" | "decided" => Parsed {
            flags: BTreeMap::new(),
            raise: false,
        },
        _ => parse(cmd, rest, &[], &[])?,
    };
    if cmd == "send" {
        addr::parse(need(&p, "--to-role")?)?;
    }
    let conn = open(home)?;
    let roster = FileRoster::load(home)?;
    let events = crate::wiring::DbEvents { conn: &conn };
    let admission = crate::wiring::RosterAdmission(crate::state::Roster::load(home)?);
    let real_door = crate::door::RealDoor::cwd();
    let l = Ledger {
        conn: &conn,
        now: clock::now_secs()?,
        roster: &roster,
        door: &real_door,
        admission: &admission,
        events: &events,
        runner,
    };
    let who = caller::from_env(&conn)?;
    let key = p.flags.get(KEY).map(String::as_str);
    if crate::door_cli::COMMANDS.contains(&cmd) {
        return crate::door_cli::run(&l, &who, cmd, rest);
    }
    match cmd {
        "report" => {
            println!(
                "row {}",
                verbs::report(
                    &l,
                    &who,
                    need(&p, "--status")?,
                    p.flags.get("--payload").map(String::as_str),
                    key
                )?
                .id
            )
        }
        "ask" => {
            let path = need(&p, "--options")?;
            let text = std::fs::read_to_string(path)
                .or_else(|e| fail(ERR, format!("--options unreadable: {e}")))?;
            let mut spec = AskSpec::parse(&text)?;
            spec.raise |= p.raise;
            let topic = p.flags.get("--topic").map(String::as_str);
            if let Some(t) = topic {
                crate::door::check_topic(t)?;
            }
            let verdict = l.door.classify(&spec)?;
            let (m, line) = verbs::ask(
                &l,
                &who,
                &spec,
                p.flags.get("--due").map(String::as_str),
                key,
            )?;
            println!("{line}");
            for extra in crate::origin::after_ask(&conn, home, &m, &verdict.rule, topic, path)? {
                println!("{extra}");
            }
        }
        "answer" => println!(
            "row {}",
            verbs::answer(&l, &who, id_arg(&p)?, need(&p, "--payload")?, key)?.id
        ),
        "escalate" => println!(
            "row {}",
            verbs::escalate(&l, &who, need(&p, "--payload")?, key)?.id
        ),
        "delegate" => {
            let role = need(&p, "--role")?;
            let row = verbs::delegate(&l, &who, role, need(&p, "--payload")?, key)?;
            crate::origin::brief_with_origin(&conn, home, &row)?;
            crate::wiring::spawn_child(&conn, runner, who.lease("delegate")?, role)?;
            println!("row {}", row.id)
        }
        "pending" => {
            for m in verbs::pending(&l, &who)? {
                println!("{} {} {} {}", m.id, m.kind, m.from_role, m.status);
            }
        }
        "ack" => {
            verbs::ack(&l, &who, id_arg(&p)?)?;
        }
        "send" => {
            let m = verbs::send(
                &l,
                &who,
                need(&p, "--to-role")?,
                need(&p, "--payload")?,
                p.flags.get("--scope").map(String::as_str),
                key,
            )?;
            if let Some(f) = p.flags.get("--origin") {
                crate::origin::stamp(&conn, m.id, &crate::origin::read_origin(f)?)?;
            }
            println!("row {}", m.id);
        }
        "deliver" => {
            if matches!(who, Caller::Session(_)) {
                return Err(refuse("VRB-4", "deliver is an operator command"));
            }
            let d = deliver::deliver(&l)?;
            for a in &d.alarms {
                println!("{a}");
            }
            for r in &d.refused {
                eprintln!("rolekit: {r}");
            }
            println!("delivered {}", d.delivered.len());
            if !d.refused.is_empty() {
                return Ok(crate::error::NONE);
            }
        }
        "status" => {
            for line in status::lines(&l)? {
                println!("{line}");
            }
        }
        _ => unreachable!("COMMANDS lists the verbs"),
    }
    Ok(OK)
}

/// The ledger part of `rolekit tick` at `now` (seconds): `stopped-no-report` rows and overdue-ask
/// alarms. Called by the one `tick` command in `cli.rs`.
pub fn tick(home: &Path, runner: &dyn Runner, now: i64) -> Res<Vec<String>> {
    let conn = open(home)?;
    let roster = FileRoster::load(home)?;
    let events = crate::wiring::DbEvents { conn: &conn };
    let admission = crate::wiring::RosterAdmission(crate::state::Roster::load(home)?);
    let real_door = crate::door::RealDoor::all();
    let l = Ledger {
        conn: &conn,
        now,
        roster: &roster,
        door: &real_door,
        admission: &admission,
        events: &events,
        runner,
    };
    let mut lines = super::tick::tick(&l)?;
    lines.extend(crate::origin::route_stale_waits(&l)?);
    Ok(lines)
}

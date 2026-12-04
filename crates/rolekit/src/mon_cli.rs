//! Commands of the monitor and the store: `init`, `monitor`, `beat`, `tick`, `drill`. The guard has
//! run before any of these. Refusals exit 2, other errors exit 1 (GEN-3).
use crate::error::{ERR, Fail, OK, Res, fail};
use crate::monitor::{self, Beat, Quiet, REFUSED};
use crate::{clock, db, drill};
use std::path::Path;

pub const COMMANDS: &[&str] = &["init", "monitor", "beat", "tick", "drill"];

pub const USAGE_TEXT: &str = "  init [--sandbox]                     make the store (--sandbox marks it for tests and drills)
  monitor register <name> --scope S --interval SECS --late-after N
  monitor require-canary <name>
  beat <name> --ok --count N --proof P [--canary] | --fail --reason R | --needs-hands --runbook STEP
  tick [--now TIME]                    print the alarms that are due
  drill blind-reader                   the Phase 1 exit drill (sandbox home, fake adapter)
  version                              version and git SHA
env: ROLEKIT_QUIET_HOURS (UTC hours, e.g. 22-07: hold non-critical alarms)";

struct Flags {
    pos: Vec<String>,
    vals: Vec<(String, String)>,
    bools: Vec<String>,
}

impl Flags {
    fn parse(rest: &[String], value_flags: &[&str], bool_flags: &[&str]) -> Res<Flags> {
        let mut f = Flags {
            pos: vec![],
            vals: vec![],
            bools: vec![],
        };
        let mut it = rest.iter();
        while let Some(x) = it.next() {
            if value_flags.contains(&x.as_str()) {
                let Some(v) = it.next() else {
                    return fail(ERR, format!("{x} needs a value"));
                };
                f.vals.push((x.clone(), v.clone()));
            } else if bool_flags.contains(&x.as_str()) {
                f.bools.push(x.clone());
            } else if x.starts_with("--") {
                return fail(ERR, format!("unknown flag {x}"));
            } else {
                f.pos.push(x.clone());
            }
        }
        Ok(f)
    }
    fn val(&self, k: &str) -> Option<&str> {
        self.vals
            .iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    fn need(&self, k: &str) -> Res<&str> {
        self.val(k).ok_or_else(|| Fail {
            code: ERR,
            msg: format!("missing {k}"),
        })
    }
    fn has(&self, k: &str) -> bool {
        self.bools.iter().any(|b| b == k)
    }
    fn one_pos(&self, what: &str) -> Res<&str> {
        match self.pos.as_slice() {
            [p] => Ok(p),
            _ => fail(ERR, format!("expected {what}")),
        }
    }
}

fn int(s: &str, flag: &str) -> Res<i64> {
    s.parse::<i64>()
        .or_else(|_| fail(ERR, format!("{flag} must be an integer, got {s:?}")))
}

fn print_all(lines: Vec<String>) -> Res<i32> {
    for l in lines {
        println!("{l}");
    }
    Ok(OK)
}

pub fn run(home: &Path, cmd: &str, rest: &[String]) -> Res<i32> {
    match cmd {
        "init" => {
            let f = Flags::parse(rest, &[], &["--sandbox"])?;
            if !f.pos.is_empty() {
                return fail(ERR, "init takes only --sandbox");
            }
            db::init(home, f.has("--sandbox"))?;
            Ok(OK)
        }
        "monitor" => {
            let Some((sub, rest)) = rest.split_first() else {
                return fail(ERR, "monitor needs register or require-canary");
            };
            match sub.as_str() {
                "register" => {
                    let f = Flags::parse(rest, &["--scope", "--interval", "--late-after"], &[])?;
                    let name = f.one_pos("one monitor name")?;
                    let (interval, late) = (
                        int(f.need("--interval")?, "--interval")?,
                        int(f.need("--late-after")?, "--late-after")?,
                    );
                    let at = clock::now_secs()?;
                    monitor::register(
                        &mut db::open(home)?,
                        name,
                        f.need("--scope")?,
                        interval,
                        late,
                        at,
                    )?;
                    Ok(OK)
                }
                "require-canary" => {
                    let f = Flags::parse(rest, &[], &[])?;
                    monitor::require_canary(
                        &mut db::open(home)?,
                        f.one_pos("one monitor name")?,
                        clock::now_secs()?,
                    )?;
                    Ok(OK)
                }
                other => fail(ERR, format!("unknown monitor command {other:?}")),
            }
        }
        "beat" => {
            let f = Flags::parse(
                rest,
                &["--count", "--proof", "--reason", "--runbook"],
                &["--ok", "--fail", "--needs-hands", "--canary"],
            )?;
            let name = f.one_pos("one monitor name")?;
            let kinds = ["--ok", "--fail", "--needs-hands"]
                .iter()
                .filter(|k| f.has(k))
                .count();
            if kinds != 1 {
                return fail(ERR, "beat needs exactly one of --ok, --fail, --needs-hands");
            }
            if f.has("--canary") && !f.has("--ok") {
                return fail(ERR, "--canary goes with --ok");
            }
            let nonempty = |k: &str| -> Res<String> {
                match f.need(k)? {
                    "" => fail(ERR, format!("{k} must not be empty")),
                    v => Ok(v.to_string()),
                }
            };
            let b = if f.has("--ok") {
                let count = int(f.need("--count")?, "--count")?;
                if count < 0 {
                    return fail(ERR, "--count must not be negative");
                }
                Beat::Ok {
                    count,
                    proof: nonempty("--proof")?,
                    canary: f.has("--canary"),
                }
            } else if f.has("--fail") {
                Beat::Fail {
                    reason: nonempty("--reason")?,
                }
            } else {
                Beat::NeedsHands {
                    runbook: nonempty("--runbook")?,
                }
            };
            let (at, quiet) = (clock::now_secs()?, Quiet::from_env()?);
            print_all(monitor::beat(&mut db::open(home)?, name, b, at, quiet)?)
        }
        "tick" => {
            let f = Flags::parse(rest, &["--now"], &[])?;
            if !f.pos.is_empty() {
                return fail(ERR, "tick takes only --now");
            }
            if f.vals.len() > 1 {
                return fail(ERR, "tick takes --now once");
            }
            let at = match f.val("--now") {
                Some(t) => {
                    // GEN-5: the operator sets the clock of a tick; a session does not.
                    if std::env::var("ROLEKIT_SESSION").is_ok_and(|s| !s.is_empty()) {
                        return crate::error::refuse_why(
                            "GEN-5",
                            "a session does not set the clock",
                            "rolekit tick",
                        );
                    }
                    let at = clock::parse_rfc3339(t).ok_or_else(|| Fail {
                        code: ERR,
                        msg: format!("--now is not an RFC 3339 time: {t:?}"),
                    })?;
                    // One clock for the whole tick: the ledger, lifecycle, spawn and desk parts too.
                    clock::set_now(at);
                    at
                }
                None => clock::now_secs()?,
            };
            print_all(monitor::tick(&mut db::open(home)?, at, Quiet::from_env()?)?)
        }
        "drill" => {
            let f = Flags::parse(rest, &[], &[])?;
            if f.pos != ["blind-reader"] {
                return fail(ERR, "usage: rolekit drill blind-reader");
            }
            drill::require_sandbox(home)?;
            let lines = drill::blind_reader(home)?;
            print_all(lines)
        }
        _ => unreachable!("COMMANDS lists the commands"),
    }
}

/// The exit code of a refusal, for the callers that match on it.
pub const REFUSAL: i32 = REFUSED;

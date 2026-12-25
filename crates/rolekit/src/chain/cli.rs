//! `rolekit chain start`: a session with a lease becomes the owner of a new chain; `chain cancel`
//! lets that owner stop it.
use super::admit::admit;
use super::cancel::cancel;
use super::{DoneCheck, Spec, StepCfg, start};
use crate::error::{Fail, OK, Res, USAGE};
use crate::ledger::Ledger;
use crate::ledger::caller::Caller;
use crate::runner::Runner;
use std::collections::BTreeMap;
use std::path::Path;

pub const USAGE_LINE: &str = "usage: rolekit chain start --id ID --repo DIR --branch B --brief FILE \
--verdict FILE --worker PROVIDER/MODEL --reviewer PROVIDER/MODEL [--final PROVIDER/MODEL] \
[--fix PROVIDER/MODEL] [--step 2h] [--worker-role TYPE] [--reviewer-role TYPE]\n\
       rolekit chain cancel --id ID";

/// Runs `f` with the ledger of `home`, wired as the other verbs wire it.
pub(super) fn with_ledger<T>(
    home: &Path,
    runner: &dyn Runner,
    now: i64,
    f: impl FnOnce(&Ledger) -> Res<T>,
) -> Res<T> {
    let conn = crate::ledger::open(home)?;
    let roster = crate::ledger::cli::FileRoster::load(home)?;
    let events = crate::wiring::DbEvents { conn: &conn };
    let admission = crate::wiring::RosterAdmission(crate::state::Roster::load(home)?);
    let door = crate::door::RealDoor::all();
    f(&Ledger {
        conn: &conn,
        now,
        roster: &roster,
        door: &door,
        admission: &admission,
        events: &events,
        runner,
    })
}

fn usage(why: &str) -> Fail {
    Fail {
        code: USAGE,
        msg: format!("{why}\n{USAGE_LINE}"),
    }
}

/// Parses `chain start`. The preset and options of a step come from the roster of the home, when
/// it has the role type; the provider and model come from the line.
fn parse(home: &Path, rest: &[String]) -> Res<Spec> {
    let [sub, flags @ ..] = rest else {
        return Err(usage("missing subcommand"));
    };
    if sub != "start" {
        return Err(usage("unknown subcommand"));
    }
    let mut got = BTreeMap::new();
    for pair in flags.chunks(2) {
        let [flag, value] = pair else {
            return Err(usage("a flag without a value"));
        };
        let known = [
            "--id",
            "--repo",
            "--branch",
            "--brief",
            "--verdict",
            "--worker",
            "--reviewer",
            "--final",
            "--fix",
            "--step",
            "--worker-role",
            "--reviewer-role",
        ];
        if !known.contains(&flag.as_str()) || got.insert(flag.as_str(), value.clone()).is_some() {
            return Err(usage(&format!("unknown or repeated flag {flag}")));
        }
    }
    let need = |f: &str| {
        got.get(f)
            .cloned()
            .ok_or_else(|| usage(&format!("missing {f}")))
    };
    // The tick runs from another directory: store absolute paths.
    let abs = |f: &str| -> Res<String> {
        let p = std::path::absolute(need(f)?).map_err(|e| usage(&format!("{f}: {e}")))?;
        Ok(p.to_string_lossy().into())
    };
    let roster = crate::spawn::spec::SpawnRoster::load(home, None)?;
    let roles = crate::state::Roster::load(home)?.roles;
    let dir = std::path::absolute(home).map_err(|e| usage(&format!("home: {e}")))?;
    // Both child roles default to the one ephemeral role of the shipped rosters that writes files.
    let role = |f: &str| got.get(f).cloned().unwrap_or_else(|| "task-worker".into());
    let (worker_role, reviewer_role) = (role("--worker-role"), role("--reviewer-role"));
    let step = |role: &str, value: &str| -> StepCfg {
        let (provider, model) = value.split_once('/').unwrap_or((value, ""));
        let spec = roster.roles.get(role);
        StepCfg {
            provider: provider.into(),
            model: model.into(),
            preset: spec
                .and_then(|r| r.permission_preset.clone())
                .unwrap_or_default(),
            options: spec
                .map(|r| {
                    r.options
                        .iter()
                        .map(|(k, v)| {
                            let text = v.as_str().map_or_else(|| v.to_string(), String::from);
                            (k.clone(), text)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            pool: spec.and_then(|r| r.pool.clone()),
            done_when: roles
                .get(role)
                .and_then(|r| r.done_when.clone())
                .filter(|c| !c.trim().is_empty())
                .map(|command| DoneCheck {
                    command,
                    dir: dir.to_string_lossy().into(),
                }),
        }
    };
    let worker = need("--worker")?;
    Ok(Spec {
        id: need("--id")?,
        owner: String::new(),
        scope: String::new(),
        repo: abs("--repo")?,
        branch: need("--branch")?,
        brief_path: abs("--brief")?,
        verdict_path: abs("--verdict")?,
        step_secs: match got.get("--step") {
            Some(d) => crate::ledger::parse_duration(d)?,
            None => 2 * 3600,
        },
        worker: step(&worker_role, &worker),
        reviewer: step(&reviewer_role, &need("--reviewer")?),
        fix: step(&worker_role, got.get("--fix").unwrap_or(&worker)),
        final_reviewer: got.get("--final").map(|v| step(&reviewer_role, v)),
        worker_role: worker_role.clone(),
        reviewer_role: reviewer_role.clone(),
    })
}

/// The `chain` command. The owner and the scope are those of the caller's lease.
pub fn run(home: &Path, rest: &[String], runner: &dyn Runner) -> Res<i32> {
    if let [sub, flags @ ..] = rest
        && sub == "cancel"
    {
        return cancel_cmd(home, flags, runner);
    }
    let mut spec = parse(home, rest)?;
    let now = crate::clock::now_secs()?;
    with_ledger(home, runner, now, |l| {
        let Caller::Session(lease) = crate::ledger::caller::from_env(l.conn)? else {
            return Err(crate::ledger::refuse(
                "GEN-6",
                "`chain start` needs a session with a lease: it is the owner of the chain",
            ));
        };
        spec.owner = lease.role_key;
        spec.scope = lease.scope;
        // The desk gate, once for the whole chain (DSK-7, DSK-10).
        if let Some(line) = crate::desk::cli::spawn_gate(home, Some(&spec.scope), l.now)? {
            return Err(Fail {
                code: crate::error::NONE,
                msg: line,
            });
        }
        let roster = crate::spawn::spec::SpawnRoster::load(home, None)?;
        admit(l, &roster, &spec)?;
        start(l, &spec)
    })?;
    println!("chain {} started", spec.id);
    Ok(OK)
}

fn cancel_cmd(home: &Path, flags: &[String], runner: &dyn Runner) -> Res<i32> {
    let [flag, id] = flags else {
        return Err(usage("cancel takes --id ID"));
    };
    if flag != "--id" {
        return Err(usage(&format!("unknown flag {flag}")));
    }
    let now = crate::clock::now_secs()?;
    with_ledger(home, runner, now, |l| {
        let Caller::Session(lease) = crate::ledger::caller::from_env(l.conn)? else {
            return Err(crate::ledger::refuse(
                "GEN-6",
                "`chain cancel` needs the session of the owner of the chain",
            ));
        };
        cancel(l, id, &lease)
    })?;
    println!("chain {id} cancelled");
    Ok(OK)
}

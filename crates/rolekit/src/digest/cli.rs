//! `rolekit digest tick|fallback`: the two jobs of the live digest, on only with a `digest.json`
//! in the home. `rolekit digest replay --timeline <PATH>`: runs a timeline through the rules,
//! offline, and prints the deliveries.
use super::live;
use super::replay::{self, Timeline};
use crate::error::{ERR, OK, Res, USAGE, fail};
use std::path::Path;

const HELP: &str = "usage: rolekit digest tick|fallback|replay --timeline <PATH>";

type Job = fn(&Path, &dyn crate::runner::Runner, i64) -> Res<Vec<String>>;

fn job(home: &Path, run: Job) -> Res<i32> {
    if std::env::var("ROLEKIT_SESSION").is_ok_and(|s| !s.trim().is_empty()) {
        return Err(crate::ledger::refuse(
            "VRB-4",
            "digest jobs are operator commands",
        ));
    }
    let runner = crate::runner::from_env(home)?;
    for line in run(home, runner.as_ref(), crate::clock::now_secs()?)? {
        println!("{line}");
    }
    Ok(OK)
}

fn run(args: &[String], home: &Path) -> Res<i32> {
    match args {
        [verb] if verb == "tick" => return job(home, live::tick),
        [verb] if verb == "fallback" => return job(home, live::fallback),
        _ => {}
    }
    let [verb, flag, path] = args else {
        return fail(USAGE, HELP);
    };
    if verb != "replay" || flag != "--timeline" {
        return fail(USAGE, HELP);
    }
    let text = std::fs::read_to_string(path).or_else(|e| fail(ERR, format!("{path}: {e}")))?;
    let timeline: Timeline =
        serde_json::from_str(&text).or_else(|e| fail(ERR, format!("{path}: {e}")))?;
    let out = serde_json::to_string(&replay::run(timeline))
        .or_else(|e| fail(ERR, format!("digest replay: {e}")))?;
    println!("{out}");
    Ok(OK)
}

pub fn dispatch(cmd: &str, args: &[String], home: &Path) -> Option<Res<i32>> {
    (cmd == "digest").then(|| run(args, home))
}

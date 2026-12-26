//! `rolekit digest replay --timeline <PATH>`: runs a timeline through the rules, offline, and
//! prints the deliveries. Nothing else of the digest is wired to a command: it is off until a
//! delivery path calls [`super::store::tick`].
use super::replay::{self, Timeline};
use crate::error::{ERR, OK, Res, USAGE, fail};

fn run(args: &[String]) -> Res<i32> {
    let [verb, flag, path] = args else {
        return fail(USAGE, "usage: rolekit digest replay --timeline <PATH>");
    };
    if verb != "replay" || flag != "--timeline" {
        return fail(USAGE, "usage: rolekit digest replay --timeline <PATH>");
    }
    let text = std::fs::read_to_string(path).or_else(|e| fail(ERR, format!("{path}: {e}")))?;
    let timeline: Timeline =
        serde_json::from_str(&text).or_else(|e| fail(ERR, format!("{path}: {e}")))?;
    let out = serde_json::to_string(&replay::run(timeline))
        .or_else(|e| fail(ERR, format!("digest replay: {e}")))?;
    println!("{out}");
    Ok(OK)
}

pub fn dispatch(cmd: &str, args: &[String]) -> Option<Res<i32>> {
    (cmd == "digest").then(|| run(args))
}

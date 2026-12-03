//! Command dispatch. The guard runs first, except for `--help` and `--version`.
use crate::error::{Fail, OK, Res, USAGE, fail};
use crate::guard;

const USAGE_TEXT: &str = "usage: rolekit <command>\n  (commands arrive with the import commit)";

pub fn main(args: Vec<String>) -> i32 {
    match run(&args) {
        Ok(code) => code,
        Err(Fail { code, msg }) => {
            eprintln!("rolekit: {msg}");
            code
        }
    }
}

fn run(args: &[String]) -> Res<i32> {
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => {
            println!("{USAGE_TEXT}");
            return Ok(OK);
        }
        Some("-V" | "--version" | "version") => {
            println!("rolekit {}", env!("CARGO_PKG_VERSION"));
            return Ok(OK);
        }
        _ => {}
    }
    guard::check()?;
    match args.first() {
        None => {
            println!("{USAGE_TEXT}");
            fail(USAGE, "no command")
        }
        Some(c) => fail(USAGE, format!("unknown command {c:?}")),
    }
}

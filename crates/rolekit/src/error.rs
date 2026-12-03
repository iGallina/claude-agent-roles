//! One error type that carries the process exit code.
use std::fmt;

pub const OK: i32 = 0;
/// Any other error.
pub const ERR: i32 = 1;
/// Zero holders, no such holder, no entry.
pub const NONE: i32 = 2;
/// Two holders, or a holder exists.
pub const MANY: i32 = 2;
/// Drift, or a runner, state or roster error.
pub const DRIFT: i32 = 1;
/// Not in roster (also an invalid key).
pub const ROSTER: i32 = 2;
/// The isolation guard refused to run.
pub const ISOLATION: i32 = 2;
/// Command line misuse.
pub const USAGE: i32 = 1;

#[derive(Debug)]
pub struct Fail {
    pub code: i32,
    pub msg: String,
}

pub fn fail<T>(code: i32, msg: impl Into<String>) -> Result<T, Fail> {
    Err(Fail {
        code,
        msg: msg.into(),
    })
}

/// GEN-3: a refusal names the requirement id and one valid command. Exit code 2.
pub fn refuse<T>(id: &str, valid_cmd: &str) -> Res<T> {
    fail(NONE, format!("refused {id}. Valid: {valid_cmd}"))
}

/// `refuse` with the reason: `refused <id>: <why>. Valid: <valid_cmd>`.
pub fn refuse_why<T>(id: &str, why: impl fmt::Display, valid_cmd: &str) -> Res<T> {
    fail(NONE, format!("refused {id}: {why}. Valid: {valid_cmd}"))
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

pub type Res<T> = Result<T, Fail>;

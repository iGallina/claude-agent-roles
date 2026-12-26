//! What the chain reads: the structured status of a child, the verdict file and the branch head.
//! Code reads statuses, kinds and two lines of the verdict file, never other payload text.
use super::{Step, chain_role};
use crate::error::{ERR, Fail, Res};
use crate::ledger::{Ledger, db};
use crate::runner::Agent;
use rusqlite::OptionalExtension;

/// The structured status of a step (W2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Done,
    Partial,
    Blocked,
    Error,
    Unknown,
}

impl Status {
    pub fn parse(s: &str) -> Status {
        match s {
            "DONE" => Status::Done,
            "PARTIAL" => Status::Partial,
            "BLOCKED" => Status::Blocked,
            "ERROR" => Status::Error,
            _ => Status::Unknown,
        }
    }
}

/// One output of a child, as the chain sees it (W5).
#[derive(Debug, Clone, Default)]
pub struct Raw {
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub permission: bool,
    pub stdout: String,
    /// The session of the child cannot take a turn: stop it. Idle with no report is not broken.
    pub broken: bool,
    /// The ledger row and its payload, when the output is a row.
    pub row: Option<i64>,
    pub payload_path: Option<String>,
}

/// W5: a bad output is never a pass. A timeout and a non-zero exit are `Error`; a child that waits
/// (permission, question) is `Blocked`; output that is not JSON with a `status` string is `Unknown`.
pub fn classify(r: &Raw) -> Status {
    if r.timed_out || r.exit.is_some_and(|c| c != 0) {
        return Status::Error;
    }
    if r.permission {
        return Status::Blocked;
    }
    serde_json::from_str::<serde_json::Value>(&r.stdout)
        .ok()
        .and_then(|v| v.get("status").and_then(|s| s.as_str().map(Status::parse)))
        .unwrap_or(Status::Unknown)
}

/// Where the result of an open step comes from. `None`: the child has not ended yet.
pub trait Probe {
    fn observe(&self, l: &Ledger, step: &Step) -> Res<Option<Raw>>;
}

/// The probe of production: the rows that the child of the open step sent to the chain role. A
/// `report` carries the status, `stopped-no-report` is an error, and any other kind (`ask`,
/// `escalate`, ...) means the child waits for somebody. A stall row is read last: a `report` that
/// came after it says more. The probe only reads: the move that acts on the
/// row closes it, in the same transaction.
pub struct LedgerProbe;

impl Probe for LedgerProbe {
    fn observe(&self, l: &Ledger, step: &Step) -> Res<Option<Raw>> {
        type Row = (i64, String, Option<String>, Option<String>);
        let row: Option<Row> = l
            .conn
            .query_row(
                "SELECT id, kind, report_state, payload_path FROM messages
                 WHERE to_role = ?1 AND from_role = ?2 AND status = 'queued'
                 ORDER BY kind = 'stopped-no-report', id LIMIT 1",
                [&chain_role(&step.chain), &step.role_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db)?;
        let Some((id, kind, state, payload_path)) = row else {
            return Ok(failed_turn(l, step));
        };
        let mut raw = Raw {
            row: Some(id),
            payload_path,
            ..Raw::default()
        };
        match kind.as_str() {
            "report" => {
                raw.stdout = serde_json::json!({ "status": state.unwrap_or_default() }).to_string();
            }
            "stopped-no-report" => {
                raw.exit = Some(1);
                raw.broken = down(l, step);
            }
            _ => raw.permission = true,
        }
        Ok(Some(raw))
    }
}

/// The turn of the child failed, or its session is gone. A runner that cannot say is asked again
/// on the next tick.
fn down(l: &Ledger, step: &Step) -> bool {
    let holder = crate::leases::active(l.conn, &step.role_key)
        .ok()
        .flatten()
        .and_then(|x| x.holder_session_id);
    l.runner
        .inspect_detail(holder.as_deref().unwrap_or(&step.session))
        .is_ok_and(|d| d.state != Agent::Live || !d.turn_healthy)
}

/// A child with no row is read only when it is down.
fn failed_turn(l: &Ledger, step: &Step) -> Option<Raw> {
    down(l, step).then(|| Raw {
        exit: Some(1),
        broken: true,
        ..Raw::default()
    })
}

/// A reviewer verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    Changes,
}

/// Reads a verdict file: line 1 `VERDICT: APPROVE|CHANGES`, line 2 `HEAD: <sha>`. `Err` carries the
/// reason that wakes the owner: the file is missing, holds no verdict or more than one, has no head
/// on line 2, or a verdict word that code does not know.
pub fn read_verdict(path: &str) -> Result<(Verdict, String), &'static str> {
    let text = std::fs::read_to_string(path).map_err(|_| "verdict-missing")?;
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    if lines.iter().filter(|l| l.starts_with("VERDICT:")).count() > 1 {
        return Err("two-verdicts");
    }
    let word = lines
        .first()
        .and_then(|l| l.strip_prefix("VERDICT:"))
        .map(str::trim)
        .ok_or("verdict-missing")?;
    let head = lines
        .get(1)
        .and_then(|l| l.strip_prefix("HEAD:"))
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or("verdict-no-head")?;
    let v = match word {
        "APPROVE" => Verdict::Approve,
        "CHANGES" => Verdict::Changes,
        _ => return Err("verdict-unknown"),
    };
    Ok((v, head.to_string()))
}

/// The head of a branch: what a reviewer verdict must name.
pub trait Heads {
    fn head(&self, repo: &str, branch: &str) -> Res<String>;
}

/// The head of a branch from git: `git -C <repo> rev-parse <branch>`.
pub struct GitHeads;

impl Heads for GitHeads {
    fn head(&self, repo: &str, branch: &str) -> Res<String> {
        let fail = |msg: String| Fail { code: ERR, msg };
        let out = std::process::Command::new("git")
            .args(["-C", repo, "rev-parse", "--verify"])
            .arg(format!("{branch}^{{commit}}"))
            .output()
            .map_err(|e| fail(format!("git: {e}")))?;
        if !out.status.success() {
            return Err(fail(format!("git rev-parse {branch} failed in {repo}")));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

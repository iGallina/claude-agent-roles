//! The chain (rolekit v0.2.0, R2): a worker, a reviewer, a fix loop of at most three rounds, and
//! one report with a verdict to the owner. Code, not a supervisor, moves it from step to step.
use crate::adapters::SpawnSpec;
use crate::error::Res;
use crate::leases::{self, Bind};
use crate::ledger::verbs::{NewMsg, enqueue};
use crate::ledger::{Ledger, db};
use rusqlite::params;

/// The migration fragment of this area (`chains`, `chain_steps`).
pub const MIGRATION: &str = include_str!("chain.sql");

/// The cap of the fix loop.
pub const MAX_FIX_ROUNDS: i64 = 3;

#[derive(Debug, Clone)]
pub struct Spec {
    pub id: String,
    pub owner: String,
    pub scope: String,
    pub repo: String,
    pub branch: String,
    pub verdict_path: String,
    pub brief_path: String,
    pub step_secs: i64,
}

/// The role key that receives the reports of the children: a report of a step goes to the chain,
/// never to the owner, so the owner wakes once per chain (W7).
pub fn chain_role(id: &str) -> String {
    format!("chain+{id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Worker,
    Reviewer,
    Fix,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Worker => "worker",
            Kind::Reviewer => "reviewer",
            Kind::Fix => "fix",
        }
    }
}

/// Role key of the child of a step: `worker+c1`, `reviewer+c1-r1`, `worker+c1-fix1`.
fn child_key(id: &str, kind: Kind, round: i64) -> String {
    match kind {
        Kind::Worker => format!("worker+{id}"),
        Kind::Reviewer => format!("reviewer+{id}-r{round}"),
        Kind::Fix => format!("worker+{id}-fix{round}"),
    }
}

/// Opens one step: starts the child through the runner (the `spawn command` setting of the paseo
/// adapter applies there), binds its lease with the chain as `reply_to_role`, and writes the row
/// with its deadline.
fn open_step(l: &Ledger, s: &Spec, kind: Kind, round: i64) -> Res<()> {
    let seq: i64 = l
        .conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM chain_steps WHERE chain = ?1",
            [&s.id],
            |r| r.get(0),
        )
        .map_err(db)?;
    if kind == Kind::Reviewer {
        // A verdict of an earlier round must not read as the verdict of this one.
        let _ = std::fs::remove_file(&s.verdict_path);
    }
    let key = child_key(&s.id, kind, round);
    let spec = SpawnSpec {
        role: key.clone(),
        provider: String::new(),
        model: String::new(),
        options: Default::default(),
        preset: String::new(),
        labels: vec![
            format!("role={key}"),
            format!("spawned_by_role={}", s.owner),
            format!("scope={}", s.scope),
        ],
        prompt_path: s.brief_path.clone(),
    };
    let session = l.runner.spawn_spec(&spec)?;
    let bound = leases::bind(
        l.conn,
        &Bind {
            role_key: &key,
            session_id: &session,
            spawned_by_role: Some(&s.owner),
            reply_to_role: Some(&chain_role(&s.id)),
            scope: &s.scope,
        },
        &l.now_text(),
    );
    if let Err(e) = bound {
        let _ = l.runner.archive(&session);
        return Err(e);
    }
    l.conn
        .execute(
            "INSERT INTO chain_steps (chain, seq, kind, round, role_key, session, deadline_at, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'open')",
            params![s.id, seq, kind.as_str(), round, key, session, l.now + s.step_secs],
        )
        .map_err(db)?;
    Ok(())
}

/// Starts a chain: the row of the chain and its first step, the worker.
pub fn start(l: &Ledger, s: &Spec) -> Res<()> {
    l.conn
        .execute(
            "INSERT INTO chains (id, owner, scope, repo, branch, verdict_path, brief_path, step_secs, state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'open', ?9)",
            params![s.id, s.owner, s.scope, s.repo, s.branch, s.verdict_path, s.brief_path, s.step_secs, l.now_text()],
        )
        .map_err(db)?;
    open_step(l, s, Kind::Worker, 0)
}

/// The one row that wakes the owner of a chain, once: the chain leaves `open` in the same call, so
/// a later tick finds nothing to wake (no silent retry, W7).
fn wake_owner(
    l: &Ledger,
    s: &Spec,
    kind: &str,
    why: &str,
    verdict: Option<&str>,
    report_state: Option<&str>,
) -> Res<()> {
    enqueue(
        l,
        NewMsg {
            kind,
            from_role: &chain_role(&s.id),
            to_role: Some(&s.owner),
            reply_to_role: Some(&s.owner),
            scope: &s.scope,
            generation: 1,
            status: "queued",
            task: Some(&format!("{}:{why}", s.id)),
            verdict,
            report_state,
            idempotency_key: Some(&format!("chain:{}:wake", s.id)),
            ..NewMsg::default()
        },
    )?;
    l.conn
        .execute("UPDATE chains SET state = 'woken' WHERE id = ?1", [&s.id])
        .map_err(db)?;
    l.events
        .record("alarm_raised", &s.scope, &format!("chain {} {why}", s.id));
    Ok(())
}

fn load(l: &Ledger, id: &str) -> Res<Spec> {
    l.conn
        .query_row(
            "SELECT id, owner, scope, repo, branch, verdict_path, brief_path, step_secs FROM chains WHERE id = ?1",
            [id],
            |r| {
                Ok(Spec {
                    id: r.get(0)?,
                    owner: r.get(1)?,
                    scope: r.get(2)?,
                    repo: r.get(3)?,
                    branch: r.get(4)?,
                    verdict_path: r.get(5)?,
                    brief_path: r.get(6)?,
                    step_secs: r.get(7)?,
                })
            },
        )
        .map_err(db)
}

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

/// What code does after a step (W2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Open this step.
    Open(Kind),
    /// A reviewer is done: read its verdict file.
    Verdict,
    /// Wake the owner: the kind of the row and the reason.
    Wake(&'static str, &'static str),
}

/// W2: the next step from the kind of the step that ended and its status. The owner is entered on
/// partial, blocked, error and unknown; a done worker or fix goes to the reviewer.
pub fn next(kind: Kind, status: Status) -> Next {
    match (kind, status) {
        (Kind::Reviewer, Status::Done) => Next::Verdict,
        (_, Status::Done) => Next::Open(Kind::Reviewer),
        (_, Status::Partial) => Next::Wake("report", "partial"),
        (_, Status::Blocked) => Next::Wake("blocked", "blocked"),
        (_, Status::Error) => Next::Wake("error", "error"),
        (_, Status::Unknown) => Next::Wake("error", "unknown"),
    }
}

/// One output of a child, as the chain sees it (W5).
#[derive(Debug, Clone, Default)]
pub struct Raw {
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub permission: bool,
    pub stdout: String,
}

/// W5: a bad output is never a pass. A timeout and a non-zero exit are `Error`; a permission
/// prompt is `Blocked`; output that is not JSON with a `status` string is `Unknown`.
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

/// The open step of a chain.
#[derive(Debug, Clone)]
pub struct Step {
    pub chain: String,
    pub seq: i64,
    pub kind: Kind,
    pub round: i64,
    pub role_key: String,
    pub session: String,
    pub deadline_at: i64,
}

/// Where the result of an open step comes from. `None`: the child has not ended yet.
pub trait Probe {
    fn observe(&self, l: &Ledger, step: &Step) -> Res<Option<Raw>>;
}

/// The head of a branch: what a reviewer verdict must name.
pub trait Heads {
    fn head(&self, repo: &str, branch: &str) -> Res<String>;
}

fn open_step_of(l: &Ledger, chain: &str) -> Res<Option<Step>> {
    use rusqlite::OptionalExtension;
    l.conn
        .query_row(
            "SELECT chain, seq, kind, round, role_key, session, deadline_at FROM chain_steps
             WHERE chain = ?1 AND state = 'open' ORDER BY seq LIMIT 1",
            [chain],
            |r| {
                let kind: String = r.get(2)?;
                Ok(Step {
                    chain: r.get(0)?,
                    seq: r.get(1)?,
                    kind: match kind.as_str() {
                        "worker" => Kind::Worker,
                        "reviewer" => Kind::Reviewer,
                        _ => Kind::Fix,
                    },
                    round: r.get(3)?,
                    role_key: r.get(4)?,
                    session: r.get(5)?,
                    deadline_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(db)
}

fn close_step(l: &Ledger, st: &Step, result: &str) -> Res<()> {
    l.conn
        .execute(
            "UPDATE chain_steps SET state = 'closed', result = ?3 WHERE chain = ?1 AND seq = ?2",
            params![st.chain, st.seq, result],
        )
        .map_err(db)?;
    Ok(())
}

/// The chain part of `rolekit tick`, called once. Each open chain moves at most one step. Returns
/// one line for each owner wake.
pub fn tick(l: &Ledger, probe: &dyn Probe, heads: &dyn Heads) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    let mut stmt = l
        .conn
        .prepare("SELECT id FROM chains WHERE state = 'open' ORDER BY id")
        .map_err(db)?;
    let ids: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for id in ids {
        let s = load(l, &id)?;
        let Some(step) = open_step_of(l, &id)? else {
            continue;
        };
        let line = match probe.observe(l, &step)? {
            Some(raw) => advance(l, &s, &step, classify(&raw), heads)?,
            None if step.deadline_at < l.now => {
                close_step(l, &step, "deadline")?;
                wake_owner(l, &s, "alarm", "deadline", None, None)?;
                Some(format!("ALARM chain-deadline {id}"))
            }
            None => None,
        };
        lines.extend(line);
    }
    Ok(lines)
}

/// A reviewer verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    Changes,
}

/// Reads the verdict file: line 1 `VERDICT: APPROVE|CHANGES`, line 2 `HEAD: <sha>`. `Err` carries the
/// reason that wakes the owner: the file is missing, holds no verdict or more than one, has no head
/// on line 2, or a verdict word that code does not know. Code reads these two lines and nothing else.
pub fn read_verdict(path: &str) -> Result<(Verdict, String), &'static str> {
    let text = std::fs::read_to_string(path).map_err(|_| "verdict-missing")?;
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let verdicts = lines.iter().filter(|l| l.starts_with("VERDICT:")).count();
    if verdicts > 1 {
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

/// A reviewer is done: compare its verdict file with the head of the branch. Anything but one
/// verdict on the current head wakes the owner.
fn judge(l: &Ledger, s: &Spec, step: &Step, heads: &dyn Heads) -> Res<Option<String>> {
    let woke = |l: &Ledger, why: &'static str| -> Res<Option<String>> {
        wake_owner(l, s, "error", why, None, None)?;
        Ok(Some(format!("ALARM chain-{why} {}", s.id)))
    };
    let (verdict, head) = match read_verdict(&s.verdict_path) {
        Ok(v) => v,
        Err(why) => return woke(l, why),
    };
    if head != heads.head(&s.repo, &s.branch)? {
        return woke(l, "stale-head");
    }
    match verdict {
        Verdict::Approve => {
            wake_owner(l, s, "report", "approved", Some("APPROVE"), Some("DONE"))?;
            l.conn
                .execute("UPDATE chains SET state = 'done' WHERE id = ?1", [&s.id])
                .map_err(db)?;
            Ok(Some(format!("REPORT chain {} APPROVE", s.id)))
        }
        Verdict::Changes => {
            let round = step.round + 1;
            if round > MAX_FIX_ROUNDS {
                wake_owner(l, s, "blocked", "cap-reached", Some("CHANGES"), None)?;
                return Ok(Some(format!("ALARM chain-cap-reached {}", s.id)));
            }
            l.conn
                .execute(
                    "UPDATE chains SET fix_rounds = ?2 WHERE id = ?1",
                    params![s.id, round],
                )
                .map_err(db)?;
            open_step(l, s, Kind::Fix, round)?;
            Ok(None)
        }
    }
}

/// Moves the chain after a step ended with `status`.
fn advance(
    l: &Ledger,
    s: &Spec,
    step: &Step,
    status: Status,
    heads: &dyn Heads,
) -> Res<Option<String>> {
    close_step(l, step, &format!("{status:?}"))?;
    match next(step.kind, status) {
        Next::Open(kind) => {
            open_step(l, s, kind, step.round)?;
            Ok(None)
        }
        Next::Verdict => judge(l, s, step, heads),
        Next::Wake(kind, why) => {
            let rs = (kind == "report").then_some("PARTIAL");
            wake_owner(l, s, kind, why, None, rs)?;
            Ok(Some(format!("ALARM chain-{why} {}", s.id)))
        }
    }
}

#[cfg(test)]
mod spec;

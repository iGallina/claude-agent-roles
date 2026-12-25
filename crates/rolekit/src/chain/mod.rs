//! The chain (rolekit v0.2.0, R2): a worker, a reviewer, an optional final reviewer, a fix loop of
//! at most three rounds, and one report with a verdict to the owner. Code, not a supervisor, moves
//! it from step to step. Each step is a row with a deadline.
//!
//! Flow: worker, reviewer. CHANGES: fix, reviewer. APPROVE: final reviewer (if set) on the same
//! head. Final CHANGES: fix, reviewer, final. The last APPROVE: one report.
pub mod cli;
pub mod probe;
mod steps;
use steps::{open_step, side_file};

use crate::error::Res;
use crate::leases;
use crate::ledger::verbs::{NewMsg, enqueue};
use crate::ledger::{Ledger, db, refuse};
pub use probe::{
    GitHeads, Heads, LedgerProbe, Probe, Raw, Status, Verdict, classify, read_verdict,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The migration fragment of this area (`chains`, `chain_steps`).
pub const MIGRATION: &str = include_str!("chain.sql");

/// The cap of the fix loop: one cap for the whole chain, whichever reviewer asked.
pub const MAX_FIX_ROUNDS: i64 = 3;

/// How one step starts its child. `provider` and `model` are required.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StepCfg {
    pub provider: String,
    pub model: String,
    pub options: BTreeMap<String, String>,
    pub preset: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spec {
    pub id: String,
    pub owner: String,
    pub scope: String,
    pub repo: String,
    pub branch: String,
    /// The verdict file of the reviewer. The final reviewer writes `final_verdict_path`.
    pub verdict_path: String,
    pub brief_path: String,
    pub step_secs: i64,
    /// Roster role types of the children: the workers (and fixers), and the reviewers.
    pub worker_role: String,
    pub reviewer_role: String,
    pub worker: StepCfg,
    pub reviewer: StepCfg,
    pub fix: StepCfg,
    pub final_reviewer: Option<StepCfg>,
}

/// The final reviewer's verdict file: never the reviewer's file.
pub fn final_verdict_path(s: &Spec) -> String {
    format!("{}.final", s.verdict_path)
}

/// The role key that receives the rows of the children: they go to the chain, never to the owner,
/// so the owner wakes once per chain (W7).
pub fn chain_role(id: &str) -> String {
    format!("chain+{id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Worker,
    Reviewer,
    Final,
    Fix,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Worker => "worker",
            Kind::Reviewer => "reviewer",
            Kind::Final => "final",
            Kind::Fix => "fix",
        }
    }
    fn parse(s: &str) -> Kind {
        match s {
            "worker" => Kind::Worker,
            "reviewer" => Kind::Reviewer,
            "final" => Kind::Final,
            _ => Kind::Fix,
        }
    }
}

/// Role key of the child of a step: `<worker role>+c1`, `<reviewer role>+c1-r1`,
/// `<reviewer role>+c1-final1`, `<worker role>+c1-fix1`. `round` is the number of fix rounds so far.
fn child_key(s: &Spec, kind: Kind, round: i64) -> String {
    let (w, r, id) = (&s.worker_role, &s.reviewer_role, &s.id);
    match kind {
        Kind::Worker => format!("{w}+{id}"),
        Kind::Reviewer => format!("{r}+{id}-r{round}"),
        Kind::Final => format!("{r}+{id}-final{round}"),
        Kind::Fix => format!("{w}+{id}-fix{round}"),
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
        (Kind::Reviewer | Kind::Final, Status::Done) => Next::Verdict,
        (_, Status::Done) => Next::Open(Kind::Reviewer),
        (_, Status::Partial) => Next::Wake("report", "partial"),
        (_, Status::Blocked) => Next::Wake("blocked", "blocked"),
        (_, Status::Error) => Next::Wake("error", "error"),
        (_, Status::Unknown) => Next::Wake("error", "unknown"),
    }
}

/// The open step of a chain.
#[derive(Debug, Clone)]
pub struct Step {
    pub chain: String,
    pub seq: i64,
    pub kind: Kind,
    pub role_key: String,
    pub session: String,
    pub deadline_at: i64,
}

/// Refusals that must happen before anything opens.
fn check(l: &Ledger, s: &Spec) -> Res<()> {
    for role in [&s.worker_role, &s.reviewer_role] {
        if !l.roster.has_type(role) {
            return Err(refuse(
                "KEY-4",
                format!("role type {role:?} is not in the roster"),
            ));
        }
    }
    let steps = [
        ("worker", Some(&s.worker)),
        ("reviewer", Some(&s.reviewer)),
        ("fix", Some(&s.fix)),
        ("final reviewer", s.final_reviewer.as_ref()),
    ];
    for (name, cfg) in steps {
        if cfg.is_some_and(|c| c.provider.trim().is_empty() || c.model.trim().is_empty()) {
            return Err(refuse(
                "GEN-3",
                format!("the {name} step needs a provider and a model"),
            ));
        }
    }
    // The longest child key and the chain key must both be role keys.
    for key in [
        chain_role(&s.id),
        child_key(s, Kind::Final, MAX_FIX_ROUNDS),
        child_key(s, Kind::Fix, MAX_FIX_ROUNDS),
    ] {
        crate::ledger::addr::parse(&key)?;
    }
    if s.step_secs <= 0 {
        return Err(refuse("GEN-3", "the step deadline must be positive"));
    }
    Ok(())
}

/// Starts a chain: the row of the chain and its first step, the worker. A refused start leaves
/// nothing behind.
pub fn start(l: &Ledger, s: &Spec) -> Res<()> {
    check(l, s)?;
    let json = serde_json::to_string(s).expect("a spec serializes");
    l.conn
        .execute(
            "INSERT INTO chains (id, owner, scope, spec_json, state, moved_at, created_at)
             VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6)",
            params![s.id, s.owner, s.scope, json, l.now, l.now_text()],
        )
        .map_err(db)?;
    let opened = open_step(l, s, Kind::Worker, 0, None);
    if opened.is_err() {
        l.conn
            .execute("DELETE FROM chains WHERE id = ?1", [&s.id])
            .map_err(db)?;
    }
    opened
}

/// What the owner reads when the chain wakes them.
#[derive(Debug, Default)]
struct Wake<'a> {
    kind: &'a str,
    why: &'a str,
    detail: String,
    verdict: Option<&'a str>,
    report_state: Option<&'a str>,
    child: Raw,
}

/// The one row that wakes the owner of a chain, once: the chain leaves `open` in the same call, so
/// a later tick finds nothing to wake (no silent retry, W7).
fn wake_owner(l: &Ledger, s: &Spec, w: Wake) -> Res<String> {
    let file = side_file(s, "report");
    let mut text = format!("chain: {}\nreason: {}\n", s.id, w.why);
    if let Some(v) = w.verdict {
        text.push_str(&format!("verdict: {v}\n"));
    }
    if let Some(p) = &w.child.payload_path {
        text.push_str(&format!("child payload: {p}\n"));
    }
    if !w.detail.is_empty() {
        text.push_str(&format!("detail: {}\n", w.detail));
    }
    // A file that cannot be written must not keep the owner asleep.
    let payload = std::fs::write(&file, text)
        .ok()
        .map(|()| file.to_string_lossy().into_owned());
    enqueue(
        l,
        NewMsg {
            kind: w.kind,
            from_role: &chain_role(&s.id),
            to_role: Some(&s.owner),
            reply_to_role: Some(&s.owner),
            scope: &s.scope,
            generation: 1,
            status: "queued",
            task: Some(&s.id),
            verdict: w.verdict,
            report_state: w.report_state,
            payload_path: payload.as_deref(),
            parent_id: w.child.row,
            idempotency_key: Some(&format!("chain:{}:wake", s.id)),
            ..NewMsg::default()
        },
    )?;
    let state = if w.report_state == Some("DONE") {
        "done"
    } else {
        "woken"
    };
    l.conn
        .execute(
            "UPDATE chains SET state = ?2 WHERE id = ?1",
            params![s.id, state],
        )
        .map_err(db)?;
    l.events.record(
        "alarm_raised",
        &s.scope,
        &format!("chain {} {}", s.id, w.why),
    );
    Ok(format!("CHAIN {} {}", s.id, w.why))
}

fn open_step_of(l: &Ledger, chain: &str) -> Res<Option<Step>> {
    l.conn
        .query_row(
            "SELECT chain, seq, kind, role_key, session, deadline_at FROM chain_steps
             WHERE chain = ?1 AND state = 'open' ORDER BY seq LIMIT 1",
            [chain],
            |r| {
                let kind: String = r.get(2)?;
                Ok(Step {
                    chain: r.get(0)?,
                    seq: r.get(1)?,
                    kind: Kind::parse(&kind),
                    role_key: r.get(3)?,
                    session: r.get(4)?,
                    deadline_at: r.get(5)?,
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
    l.conn
        .execute(
            "UPDATE chains SET moved_at = ?2 WHERE id = ?1",
            params![st.chain, l.now],
        )
        .map_err(db)?;
    Ok(())
}

/// The chain part of `rolekit tick`, called once. Each open chain moves at most one step. An error
/// in one chain wakes its owner and leaves the other chains and the rest of the tick running.
/// Returns one line for each owner wake.
pub fn tick(l: &Ledger, probe: &dyn Probe, heads: &dyn Heads) -> Res<Vec<String>> {
    let mut stmt = l
        .conn
        .prepare("SELECT id, spec_json FROM chains WHERE state = 'open' ORDER BY id")
        .map_err(db)?;
    let chains: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let mut lines = Vec::new();
    for (id, json) in chains {
        let Ok(s) = serde_json::from_str::<Spec>(&json) else {
            lines.push(format!("ALARM chain {id}: its stored spec does not parse"));
            continue;
        };
        match move_chain(l, &s, probe, heads) {
            Ok(line) => lines.extend(line),
            Err(e) => {
                let wake = Wake {
                    kind: "error",
                    why: "chain-error",
                    detail: e.msg,
                    ..Wake::default()
                };
                lines.push(
                    wake_owner(l, &s, wake)
                        .unwrap_or_else(|e| format!("ALARM chain {id}: {}", e.msg)),
                );
            }
        }
    }
    Ok(lines)
}

fn move_chain(l: &Ledger, s: &Spec, probe: &dyn Probe, heads: &dyn Heads) -> Res<Option<String>> {
    let simple = |kind, why| Wake {
        kind,
        why,
        ..Wake::default()
    };
    let Some(step) = open_step_of(l, &s.id)? else {
        // A spawn takes time and another tick may run meanwhile. Only a chain that stayed with no
        // open step for a whole step deadline is dead (a crash between two writes).
        let moved: i64 = l
            .conn
            .query_row("SELECT moved_at FROM chains WHERE id = ?1", [&s.id], |r| {
                r.get(0)
            })
            .map_err(db)?;
        if moved + s.step_secs >= l.now {
            return Ok(None);
        }
        return wake_owner(l, s, simple("error", "no-open-step")).map(Some);
    };
    let Some(raw) = probe.observe(l, &step)? else {
        if step.deadline_at < l.now {
            close_step(l, &step, "deadline")?;
            return wake_owner(l, s, simple("alarm", "deadline")).map(Some);
        }
        return Ok(None);
    };
    let status = classify(&raw);
    close_step(l, &step, &format!("{status:?}"))?;
    if status == Status::Done {
        // The child is finished: free its key and its session.
        leases::retire(l.conn, &step.role_key, &l.now_text())?;
        let _ = l.runner.archive(&step.session);
    }
    let rounds: i64 = l
        .conn
        .query_row(
            "SELECT fix_rounds FROM chains WHERE id = ?1",
            [&s.id],
            |r| r.get(0),
        )
        .map_err(db)?;
    match next(step.kind, status) {
        Next::Open(kind) => open_step(l, s, kind, rounds, None).map(|()| None),
        Next::Verdict => judge(l, s, step.kind, rounds, heads),
        Next::Wake(kind, why) => {
            let wake = Wake {
                report_state: (kind == "report").then_some("PARTIAL"),
                child: raw,
                ..simple(kind, why)
            };
            wake_owner(l, s, wake).map(Some)
        }
    }
}

/// A reviewer is done: compare its verdict file with the head of the branch. Anything but one
/// verdict on the current head wakes the owner. The final reviewer opens only here, after a
/// reviewer APPROVE on the current head.
fn judge(l: &Ledger, s: &Spec, who: Kind, rounds: i64, heads: &dyn Heads) -> Res<Option<String>> {
    let woke = |why: &str| {
        let wake = Wake {
            kind: "error",
            why,
            ..Wake::default()
        };
        wake_owner(l, s, wake).map(Some)
    };
    let file = if who == Kind::Final {
        final_verdict_path(s)
    } else {
        s.verdict_path.clone()
    };
    let (verdict, head) = match read_verdict(&file) {
        Ok(v) => v,
        Err(why) => return woke(why),
    };
    if head != heads.head(&s.repo, &s.branch)? {
        return woke("stale-head");
    }
    if who == Kind::Final {
        let approved: Option<String> = l
            .conn
            .query_row(
                "SELECT approved_head FROM chains WHERE id = ?1",
                [&s.id],
                |r| r.get(0),
            )
            .map_err(db)?;
        if approved.as_deref() != Some(head.as_str()) {
            return woke("stale-head");
        }
    }
    match verdict {
        Verdict::Approve if who == Kind::Reviewer && s.final_reviewer.is_some() => {
            l.conn
                .execute(
                    "UPDATE chains SET approved_head = ?2 WHERE id = ?1",
                    params![s.id, head],
                )
                .map_err(db)?;
            open_step(l, s, Kind::Final, rounds, None).map(|()| None)
        }
        Verdict::Approve => {
            let wake = Wake {
                kind: "report",
                why: "approved",
                detail: format!("review findings: {file}"),
                verdict: Some("APPROVE"),
                report_state: Some("DONE"),
                ..Wake::default()
            };
            wake_owner(l, s, wake).map(Some)
        }
        Verdict::Changes if rounds >= MAX_FIX_ROUNDS => {
            let wake = Wake {
                kind: "blocked",
                why: "cap-reached",
                detail: format!("review findings: {file}"),
                verdict: Some("CHANGES"),
                ..Wake::default()
            };
            wake_owner(l, s, wake).map(Some)
        }
        Verdict::Changes => {
            l.conn
                .execute(
                    "UPDATE chains SET fix_rounds = ?2 WHERE id = ?1",
                    params![s.id, rounds + 1],
                )
                .map_err(db)?;
            open_step(l, s, Kind::Fix, rounds + 1, Some(&file)).map(|()| None)
        }
    }
}

/// The one call from `rolekit tick` (`cli.rs`): the chain part, with the real probe and git.
pub fn tick_home(
    home: &std::path::Path,
    runner: &dyn crate::runner::Runner,
    now: i64,
) -> Res<Vec<String>> {
    cli::with_ledger(home, runner, now, |l| tick(l, &LedgerProbe, &GitHeads))
}

#[cfg(test)]
mod spec;

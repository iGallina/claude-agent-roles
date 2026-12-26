//! The chain (rolekit v0.2.0, R2): a worker, a reviewer, an optional final reviewer, a fix loop of
//! at most three rounds, and one report with a verdict to the owner. Code, not a supervisor, moves
//! it from step to step. Each step is a row with a deadline.
//!
//! Flow: worker, reviewer. CHANGES: fix, reviewer. APPROVE: final reviewer (if set) on the same
//! head. Final CHANGES: fix, reviewer, final. The last APPROVE: one report.
mod admit;
mod cancel;
pub mod cli;
mod moves;
mod open;
pub mod probe;
mod wake;
pub use moves::tick;

use crate::error::Res;
use crate::ledger::{Ledger, db, refuse};
pub use probe::{
    GitHeads, Heads, LedgerProbe, Probe, Raw, Status, Verdict, classify, read_verdict,
};
use rusqlite::params;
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
    /// The pool the roster binds the role to.
    pub pool: Option<String>,
    /// The check of the role (LIF-8): a DONE child is archived only after it exits 0.
    pub done_when: Option<DoneCheck>,
}

/// A `done_when` command and the directory it runs in (the home, as in the lifecycle).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoneCheck {
    pub command: String,
    pub dir: String,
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

/// Stops a child, also in a turn. `Some`: what to tell, because it is still live. A session that
/// is gone already is stopped, whatever the runner answered.
fn stop(l: &Ledger, session: &str) -> Option<String> {
    let left = crate::runner::still_live(session, l.runner.discard(session));
    left.filter(|_| {
        !matches!(
            l.runner.inspect(session),
            Ok(crate::runner::Agent::Archived | crate::runner::Agent::NotFound)
        )
    })
}

/// Every key that a child of the chain can take, over all fix rounds.
fn child_keys(s: &Spec) -> Vec<String> {
    let mut keys = vec![child_key(s, Kind::Worker, 0)];
    for round in 0..=MAX_FIX_ROUNDS {
        keys.push(child_key(s, Kind::Reviewer, round));
        if s.final_reviewer.is_some() {
            keys.push(child_key(s, Kind::Final, round));
        }
        if round > 0 {
            keys.push(child_key(s, Kind::Fix, round));
        }
    }
    keys
}

/// Starts a chain: the row of the chain and its first step, the worker. A refused start leaves
/// nothing behind.
pub fn start(l: &Ledger, s: &Spec) -> Res<()> {
    check(l, s)?;
    let json = serde_json::to_string(s).expect("a spec serializes");
    let step = moves::write(l, || {
        for key in child_keys(s) {
            open::free(l, &key)?;
        }
        l.conn
            .execute(
                "INSERT INTO chains (id, owner, scope, spec_json, state, moved_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6)",
                params![s.id, s.owner, s.scope, json, l.now, l.now_text()],
            )
            .map_err(db)?;
        open::insert_pending(l, s, Kind::Worker, 0)
    })?
    .ok_or_else(moves::busy)?;
    let opened = match open::open(l, s, &step) {
        // The first child starts now or never: a full or closed pool refuses the start.
        Ok(Some(refusal)) => Err(refusal),
        other => other.map(|_| ()),
    };
    if opened.is_err() {
        for sql in [
            "DELETE FROM chain_steps WHERE chain = ?1",
            "DELETE FROM chains WHERE id = ?1",
        ] {
            l.conn.execute(sql, [&s.id]).map_err(db)?;
        }
    }
    opened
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
mod faults;
#[cfg(test)]
mod spec;

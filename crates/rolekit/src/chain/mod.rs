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
fn wake_owner(l: &Ledger, s: &Spec, kind: &str, why: &str, verdict: Option<&str>) -> Res<()> {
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

/// The chain part of `rolekit tick`, called once. Returns one line for each owner wake.
pub fn tick(l: &Ledger) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    let mut st = l
        .conn
        .prepare(
            "SELECT DISTINCT c.id FROM chains c JOIN chain_steps s ON s.chain = c.id
             WHERE c.state = 'open' AND s.state = 'open' AND s.deadline_at < ?1 ORDER BY c.id",
        )
        .map_err(db)?;
    let due: Vec<String> = st
        .query_map([l.now], |r| r.get(0))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    for id in due {
        let s = load(l, &id)?;
        wake_owner(l, &s, "alarm", "deadline", None)?;
        lines.push(format!("ALARM chain-deadline {id}"));
    }
    Ok(lines)
}

#[cfg(test)]
mod spec;

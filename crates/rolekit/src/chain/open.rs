//! Opening one step. A step is first a `pending` row, written in the same transaction as the move
//! that asked for it; the child then starts with no lock held; a second transaction binds the lease
//! and makes the step `open`. `opening` marks a spawn in flight: it is never started again.
//! The pool slot is taken with the lease; a full or closed pool leaves the step `pending`.
use super::admit::pool_now;
use super::moves::{busy, write};
use super::{Kind, Spec, Step, StepCfg, chain_role, child_key, final_verdict_path};
use crate::adapters::SpawnSpec;
use crate::error::{ERR, Fail, NONE, Res};
use crate::leases::{self, Bind};
use crate::ledger::{Ledger, db};
use crate::pools::Pool;
use rusqlite::{OptionalExtension, params};
use std::path::PathBuf;

/// Tries of the bind of a started child against a busy store, before the child is archived.
const BIND_TRIES: u32 = 3;

/// A generated file beside the verdict file.
pub(super) fn side_file(s: &Spec, name: &str) -> PathBuf {
    std::path::Path::new(&s.verdict_path).with_file_name(format!("{}.{name}.md", s.id))
}

pub(super) fn cfg(s: &Spec, kind: Kind) -> &StepCfg {
    match (kind, &s.final_reviewer) {
        (Kind::Worker, _) => &s.worker,
        (Kind::Fix, _) => &s.fix,
        (Kind::Final, Some(f)) => f,
        _ => &s.reviewer,
    }
}

/// The brief of one step: what this child does, on top of the brief of the chain.
fn brief(s: &Spec, kind: Kind, findings: &str) -> String {
    let report = "End with `rolekit report --status DONE` (or PARTIAL or BLOCKED).";
    let task = format!(
        "Repository: {}\nBranch: {}\nTask brief: {}\n",
        s.repo, s.branch, s.brief_path
    );
    match kind {
        Kind::Worker => format!("{task}\nDo the task and commit on the branch. {report}\n"),
        Kind::Fix => format!(
            "{task}\nRead the review findings in {findings} and fix them. Commit on the branch. {report}\n"
        ),
        Kind::Reviewer | Kind::Final => {
            let (who, file) = if kind == Kind::Final {
                ("final reviewer", final_verdict_path(s))
            } else {
                ("reviewer", s.verdict_path.clone())
            };
            format!(
                "{task}\nYou are the {who}. Review the branch head against the task brief. Change no code.\n\
                 Write the file {file}:\nline 1: `VERDICT: APPROVE` or `VERDICT: CHANGES`\n\
                 line 2: `HEAD: <full commit sha that you reviewed>`\nfindings from line 3.\n{report}\n"
            )
        }
    }
}

/// The verdict file of the review that asked for the fix.
fn findings(l: &Ledger, s: &Spec) -> Res<String> {
    let last: Option<String> = l
        .conn
        .query_row(
            "SELECT kind FROM chain_steps WHERE chain = ?1 AND kind IN ('reviewer','final')
             ORDER BY seq DESC LIMIT 1",
            [&s.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    Ok(if last.as_deref() == Some("final") {
        final_verdict_path(s)
    } else {
        s.verdict_path.clone()
    })
}

/// Writes the row of the next step, `pending`. The caller holds the write transaction.
pub(super) fn insert_pending(l: &Ledger, s: &Spec, kind: Kind, round: i64) -> Res<Step> {
    let seq: i64 = l
        .conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM chain_steps WHERE chain = ?1",
            [&s.id],
            |r| r.get(0),
        )
        .map_err(db)?;
    let step = Step {
        chain: s.id.clone(),
        seq,
        kind,
        role_key: child_key(s, kind, round),
        session: String::new(),
        deadline_at: l.now + s.step_secs,
    };
    l.conn
        .execute(
            "INSERT INTO chain_steps (chain, seq, kind, role_key, session, deadline_at, state)
             VALUES (?1, ?2, ?3, ?4, '', ?5, 'pending')",
            params![s.id, seq, kind.as_str(), step.role_key, step.deadline_at],
        )
        .map_err(db)?;
    Ok(step)
}

/// Starts the child of a `pending` step. `Some`: the pool refused it and the step stays `pending`.
/// A busy store also leaves it `pending` for the next tick.
pub(super) fn open(l: &Ledger, s: &Spec, step: &Step) -> Res<Option<Fail>> {
    let claimed = write(l, || match pool_now(l, s, cfg(s, step.kind)) {
        Err(e) if e.code == NONE => Ok(Claim::Refused(e)),
        Err(e) => Err(e),
        // Another tick may hold the step already.
        Ok(pool) => Ok(if set_state(l, step, "pending", "opening")? {
            Claim::Mine(pool)
        } else {
            Claim::Taken
        }),
    })?;
    let pool = match claimed {
        Some(Claim::Mine(pool)) => pool,
        Some(Claim::Refused(e)) => return Ok(Some(e)),
        Some(Claim::Taken) | None => return Ok(None),
    };
    let session = start_child(l, s, step, pool.as_ref())?;
    let mut bound = Ok(None);
    for _ in 0..BIND_TRIES {
        bound = write(l, || bind(l, s, step, &session, pool.as_ref()));
        if !matches!(bound, Ok(None)) {
            break;
        }
    }
    if matches!(bound, Ok(Some(Bound::Done))) {
        return Ok(None);
    }
    let _ = l.runner.archive(&session);
    match bound? {
        // The chain or the step moved meanwhile: the child had nothing to do.
        Some(Bound::Done | Bound::Moved) => Ok(None),
        // The pool filled while the child started.
        Some(Bound::Refused(e)) => Ok(Some(e)),
        None => Err(Fail {
            code: ERR,
            msg: format!(
                "{} started, but its lease was not bound: {}",
                step.role_key,
                busy().msg
            ),
        }),
    }
}

enum Claim {
    /// The step is this tick's to open, on this pool.
    Mine(Option<Pool>),
    Taken,
    Refused(Fail),
}

enum Bound {
    Done,
    Moved,
    Refused(Fail),
}

/// Moves a step from one state to another. `false`: it was not in `from`.
fn set_state(l: &Ledger, step: &Step, from: &str, to: &str) -> Res<bool> {
    let changed = l
        .conn
        .execute(
            "UPDATE chain_steps SET state = ?4 WHERE chain = ?1 AND seq = ?2 AND state = ?3",
            params![step.chain, step.seq, from, to],
        )
        .map_err(db)?;
    Ok(changed == 1)
}

/// Deletes the verdict file of an earlier round. Only "there is none" may be ignored.
fn remove_stale(path: &str) -> Res<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Fail {
            code: ERR,
            msg: format!("the stale verdict file {path} cannot be deleted: {e}"),
        }),
        _ => Ok(()),
    }
}

/// Writes the brief and starts the session (the `spawn command` setting of the paseo adapter
/// applies there).
fn start_child(l: &Ledger, s: &Spec, step: &Step, pool: Option<&Pool>) -> Res<String> {
    let (cfg, kind, key) = (cfg(s, step.kind), step.kind, &step.role_key);
    // A verdict of an earlier round must not read as the verdict of this one.
    match kind {
        Kind::Reviewer => remove_stale(&s.verdict_path)?,
        Kind::Final => remove_stale(&final_verdict_path(s))?,
        _ => {}
    }
    let file = if kind == Kind::Fix {
        findings(l, s)?
    } else {
        String::new()
    };
    let prompt = side_file(s, key);
    std::fs::write(&prompt, brief(s, kind, &file)).map_err(|e| Fail {
        code: ERR,
        msg: format!("{}: {e}", prompt.display()),
    })?;
    let mut labels = vec![
        format!("role={key}"),
        format!("spawned_by_role={}", s.owner),
        format!("scope={}", s.scope),
    ];
    labels.extend(pool.into_iter().flat_map(Pool::labels));
    l.runner.spawn_spec(&SpawnSpec {
        role: key.clone(),
        provider: cfg.provider.clone(),
        model: cfg.model.clone(),
        options: cfg.options.clone(),
        preset: cfg.preset.clone(),
        labels,
        prompt_path: prompt.to_string_lossy().into(),
    })
}

/// Lease, pool slot and `open` row in one transaction.
fn bind(l: &Ledger, s: &Spec, step: &Step, session: &str, chosen: Option<&Pool>) -> Res<Bound> {
    let live: bool = l
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM chain_steps t JOIN chains c ON c.id = t.chain
             WHERE t.chain = ?1 AND t.seq = ?2 AND t.state = 'opening' AND c.state = 'open')",
            params![s.id, step.seq],
            |r| r.get(0),
        )
        .map_err(db)?;
    if !live {
        return Ok(Bound::Moved);
    }
    // The slot goes to the pool that the labels of the child already name.
    let mut wanted = cfg(s, step.kind).clone();
    wanted.pool = chosen.map(|p| p.name.clone()).or(wanted.pool);
    let pool = match pool_now(l, s, &wanted) {
        Err(e) if e.code == NONE => {
            set_state(l, step, "opening", "pending")?;
            return Ok(Bound::Refused(e));
        }
        other => other?,
    };
    l.conn
        .execute(
            "UPDATE chain_steps SET state = 'open', session = ?3, deadline_at = ?4
             WHERE chain = ?1 AND seq = ?2",
            params![s.id, step.seq, session, l.now + s.step_secs],
        )
        .map_err(db)?;
    leases::bind_in(
        l.conn,
        &Bind {
            role_key: &step.role_key,
            session_id: session,
            spawned_by_role: Some(&s.owner),
            reply_to_role: Some(&chain_role(&s.id)),
            scope: &s.scope,
        },
        &l.now_text(),
    )?;
    if let Some(p) = &pool {
        crate::pools::bind_pool(l.conn, &step.role_key, &p.name, &s.scope)?;
    }
    Ok(Bound::Done)
}

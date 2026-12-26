//! Opening one step. A step is first a `pending` row, written in the same transaction as the move
//! that asked for it; the child then starts with no lock held; a second transaction binds the lease
//! and makes the step `open`. `opening` marks a spawn in flight: it is never started again.
//! The claim reserves the key and the pool slot (`spawn::reserve`), so a full or closed pool is
//! met before the spawn and leaves the step `pending`. A child that is not bound is stopped.
use super::admit::pool_now;
use super::moves::{busy, write};
use super::wake::tell_of_orphan;
use super::{Kind, Spec, Step, StepCfg, chain_role, child_key, final_verdict_path};
use crate::adapters::SpawnSpec;
use crate::error::{ERR, Fail, NONE, Res};
use crate::leases::{self, Bind};
use crate::ledger::{Ledger, db, refuse};
use crate::pools::Pool;
use crate::runner::still_live;
use crate::spawn::reserve;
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
/// A busy store also leaves it `pending` for the next tick. An `Err` that says a session is still
/// live ends the chain: the step must not start a second child.
pub(super) fn open(l: &Ledger, s: &Spec, step: &Step) -> Res<Option<Fail>> {
    let token = reserve::next_token();
    let claimed = write(l, || claim(l, s, step, &token))?;
    let pool = match claimed {
        Some(Claim::Mine(pool)) => pool,
        Some(Claim::Refused(e)) => return Ok(Some(e)),
        Some(Claim::Taken) | None => return Ok(None),
    };
    let session = start_child(l, s, step, pool.as_ref())
        .inspect_err(|_| reserve::release(l.conn, &step.role_key, &token))?;
    let mut bound = Ok(None);
    for _ in 0..BIND_TRIES {
        bound = write(l, || bind(l, s, step, &session, pool.as_ref(), &token));
        if !matches!(bound, Ok(None)) {
            break;
        }
    }
    if matches!(bound, Ok(Some(Bound::Done))) {
        return Ok(None);
    }
    // No lease names this child, so nothing else will ever stop it.
    reserve::release(l.conn, &step.role_key, &token);
    let left = still_live(&session, l.runner.discard(&session));
    let fail = |why: String| {
        let msg = match &left {
            Some(left) => format!("{why}; {left}"),
            None => why,
        };
        Err(Fail { code: ERR, msg })
    };
    match bound {
        Err(e) => fail(e.msg),
        Ok(None) => fail(format!(
            "{} started, but its lease was not bound: {}",
            step.role_key,
            busy().msg
        )),
        // The chain or the step moved meanwhile: the child had nothing to do.
        Ok(Some(Bound::Done | Bound::Moved)) => match &left {
            None => Ok(None),
            Some(left) => {
                write(l, || tell_of_orphan(l, s, &session, left))?;
                fail(format!(
                    "{} was started after its step ended",
                    step.role_key
                ))
            }
        },
        Ok(Some(Bound::Refused(e))) => {
            if left.is_some() {
                return fail(e.msg);
            }
            write(l, || set_state(l, step, "opening", "pending"))?;
            Ok(Some(e))
        }
    }
}

/// A key with a holder, or a spawn in progress, takes no child (LSE-1).
pub(super) fn free(l: &Ledger, key: &str) -> Res<()> {
    let held: bool = l
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM leases WHERE role_key = ?1
             AND state IN ('active','rotating'))",
            [key],
            |r| r.get(0),
        )
        .map_err(db)?;
    if held || reserve::active(l.conn, key, l.now)?.is_some() {
        return Err(refuse(
            "LSE-1",
            format!("{key} is held by another session or spawn. valid: rolekit status"),
        ));
    }
    Ok(())
}

/// Takes the step, its key and a pool slot, before anything starts.
fn claim(l: &Ledger, s: &Spec, step: &Step, token: &str) -> Res<Claim> {
    // `l.now` is the start of the tick, and earlier spawns may have run since: the reservation
    // lives from now. The row of a dead process is dropped before the pool counts it.
    let now = l.now.max(crate::clock::now_secs()?);
    reserve::purge_expired(l.conn, now)?;
    let pool = match pool_now(l, s, cfg(s, step.kind)) {
        Err(e) if e.code == NONE => return Ok(Claim::Refused(e)),
        other => other?,
    };
    // Another tick may hold the step already.
    if !set_state(l, step, "pending", "opening")? {
        return Ok(Claim::Taken);
    }
    let name = pool.as_ref().map(|p| p.name.as_str());
    let key = &step.role_key;
    free(l, key)?;
    if !reserve::insert(l.conn, key, name, &s.scope, token, now, reserve::ttl_secs())? {
        return Err(refuse(
            "LSE-1",
            format!("{key} already has a spawn in progress. valid: rolekit status"),
        ));
    }
    Ok(Claim::Mine(pool))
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

/// Lease, pool slot and `open` row in one transaction. The pool is not asked again: the
/// reservation of the claim holds the slot.
fn bind(
    l: &Ledger,
    s: &Spec,
    step: &Step,
    session: &str,
    pool: Option<&Pool>,
    token: &str,
) -> Res<Bound> {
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
    if !reserve::claim(l.conn, &step.role_key, token)? {
        return Ok(Bound::Refused(refuse(
            "LSE-1",
            format!(
                "the spawn reservation of {} expired or was replaced",
                step.role_key
            ),
        )));
    }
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
    if let Some(p) = pool {
        crate::pools::bind_pool(l.conn, &step.role_key, &p.name, &s.scope)?;
    }
    Ok(Bound::Done)
}

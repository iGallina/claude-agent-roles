//! Opening one step. A step is first a `pending` row, written in the same transaction as the move
//! that asked for it; the child then starts with no lock held; a second transaction binds the lease
//! and makes the step `open`. `opening` marks a spawn in flight: it is never started again.
use super::moves::{busy, write};
use super::{Kind, Spec, Step, StepCfg, chain_role, child_key, final_verdict_path};
use crate::adapters::SpawnSpec;
use crate::error::{ERR, Fail, Res};
use crate::leases::{self, Bind};
use crate::ledger::{Ledger, db};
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

/// Starts the child of a `pending` step. A busy store leaves the step `pending` for the next tick.
pub(super) fn open(l: &Ledger, s: &Spec, step: &Step) -> Res<()> {
    let claimed = write(l, || {
        l.conn
            .execute(
                "UPDATE chain_steps SET state = 'opening' WHERE chain = ?1 AND seq = ?2
                 AND state = 'pending'",
                params![s.id, step.seq],
            )
            .map_err(db)
    })?;
    if claimed != Some(1) {
        return Ok(());
    }
    let (session, key) = (start_child(l, s, step)?, &step.role_key);
    let mut bound = Ok(None);
    for _ in 0..BIND_TRIES {
        bound = write(l, || bind(l, s, step, &session));
        if !matches!(bound, Ok(None)) {
            break;
        }
    }
    match bound {
        Ok(Some(true)) => Ok(()),
        // The chain or the step moved meanwhile: the child has nothing to do.
        Ok(Some(false)) => {
            let _ = l.runner.archive(&session);
            Ok(())
        }
        Ok(None) => {
            let _ = l.runner.archive(&session);
            Err(Fail {
                code: ERR,
                msg: format!("{key} started, but its lease was not bound: {}", busy().msg),
            })
        }
        Err(e) => {
            let _ = l.runner.archive(&session);
            Err(e)
        }
    }
}

/// Writes the brief and starts the session (the `spawn command` setting of the paseo adapter
/// applies there).
fn start_child(l: &Ledger, s: &Spec, step: &Step) -> Res<String> {
    let (cfg, kind, key) = (cfg(s, step.kind), step.kind, &step.role_key);
    // A verdict of an earlier round must not read as the verdict of this one.
    match kind {
        Kind::Reviewer => drop(std::fs::remove_file(&s.verdict_path)),
        Kind::Final => drop(std::fs::remove_file(final_verdict_path(s))),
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
    l.runner.spawn_spec(&SpawnSpec {
        role: key.clone(),
        provider: cfg.provider.clone(),
        model: cfg.model.clone(),
        options: cfg.options.clone(),
        preset: cfg.preset.clone(),
        labels: vec![
            format!("role={key}"),
            format!("spawned_by_role={}", s.owner),
            format!("scope={}", s.scope),
        ],
        prompt_path: prompt.to_string_lossy().into(),
    })
}

/// Lease and `open` row in one transaction. `false`: the step is not waiting for this child.
fn bind(l: &Ledger, s: &Spec, step: &Step, session: &str) -> Res<bool> {
    let changed = l
        .conn
        .execute(
            "UPDATE chain_steps SET state = 'open', session = ?3, deadline_at = ?4
             WHERE chain = ?1 AND seq = ?2 AND state = 'opening'
             AND EXISTS (SELECT 1 FROM chains WHERE id = ?1 AND state = 'open')",
            params![s.id, step.seq, session, l.now + s.step_secs],
        )
        .map_err(db)?;
    if changed == 0 {
        return Ok(false);
    }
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
    Ok(true)
}

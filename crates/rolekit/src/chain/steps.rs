//! Opening one step: its brief, its child, its lease and its row with a deadline.
use super::{Kind, Spec, chain_role, child_key, final_verdict_path};
use crate::adapters::SpawnSpec;
use crate::error::Res;
use crate::leases::{self, Bind};
use crate::ledger::{Ledger, db};
use rusqlite::params;
use std::path::PathBuf;

/// A generated file beside the verdict file.
pub(super) fn side_file(s: &Spec, name: &str) -> PathBuf {
    std::path::Path::new(&s.verdict_path).with_file_name(format!("{}.{name}.md", s.id))
}

/// The brief of one step: what this child does, on top of the brief of the chain.
fn brief(s: &Spec, kind: Kind, findings: Option<&str>) -> String {
    let report = "End with `rolekit report --status DONE` (or PARTIAL or BLOCKED).";
    let task = format!(
        "Repository: {}\nBranch: {}\nTask brief: {}\n",
        s.repo, s.branch, s.brief_path
    );
    match kind {
        Kind::Worker => format!("{task}\nDo the task and commit on the branch. {report}\n"),
        Kind::Fix => format!(
            "{task}\nRead the review findings in {} and fix them. Commit on the branch. {report}\n",
            findings.unwrap_or_default()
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

/// Opens one step: writes its brief, starts the child through the runner (the `spawn command`
/// setting of the paseo adapter applies there), binds its lease with the chain as `reply_to_role`,
/// and writes the row with its deadline.
pub(super) fn open_step(
    l: &Ledger,
    s: &Spec,
    kind: Kind,
    round: i64,
    findings: Option<&str>,
) -> Res<()> {
    let seq: i64 = l
        .conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM chain_steps WHERE chain = ?1",
            [&s.id],
            |r| r.get(0),
        )
        .map_err(db)?;
    let cfg = match (kind, &s.final_reviewer) {
        (Kind::Worker, _) => &s.worker,
        (Kind::Fix, _) => &s.fix,
        (Kind::Final, Some(f)) => f,
        _ => &s.reviewer,
    };
    // A verdict of an earlier round must not read as the verdict of this one.
    match kind {
        Kind::Reviewer => drop(std::fs::remove_file(&s.verdict_path)),
        Kind::Final => drop(std::fs::remove_file(final_verdict_path(s))),
        _ => {}
    }
    let key = child_key(&s.id, kind, round);
    let prompt = side_file(s, &key);
    std::fs::write(&prompt, brief(s, kind, findings)).map_err(|e| crate::error::Fail {
        code: crate::error::ERR,
        msg: format!("{}: {e}", prompt.display()),
    })?;
    let session = l.runner.spawn_spec(&SpawnSpec {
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
    })?;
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
            "INSERT INTO chain_steps (chain, seq, kind, role_key, session, deadline_at, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open')",
            params![s.id, seq, kind.as_str(), key, session, l.now + s.step_secs],
        )
        .map_err(db)?;
    Ok(())
}

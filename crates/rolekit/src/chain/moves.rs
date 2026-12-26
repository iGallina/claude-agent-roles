//! The tick of the chain: each open chain moves at most one step, and each move is one write
//! transaction. Slow reads (the verdict file, the branch head) run before it, with no lock held.
use super::admit::pool_now;
use super::open::{cfg, insert_pending, open, side_file};
use super::probe::{Heads, Probe, Raw, Status, Verdict, classify, read_verdict};
use super::wake::{Target, Wake, wake_owner};
use super::{
    Kind, MAX_FIX_ROUNDS, Next, Spec, Step, StepCfg, chain_role, final_verdict_path, next,
};
use crate::error::{ERR, Fail, Res};
use crate::leases;
use crate::ledger::{Ledger, db};
use crate::lifecycle::observe::{DoneWhen, ShellDoneWhen};
use rusqlite::{ErrorCode, OptionalExtension, params};
use std::path::Path;

pub(super) fn busy() -> Fail {
    Fail {
        code: ERR,
        msg: "the store is busy; retry".into(),
    }
}

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// Runs `f` in one write transaction. `None`: another writer holds the store, nothing was done.
pub(super) fn write<T>(l: &Ledger, f: impl FnOnce() -> Res<T>) -> Res<Option<T>> {
    if let Err(e) = l.conn.execute_batch("BEGIN IMMEDIATE") {
        return if is_busy(&e) { Ok(None) } else { Err(db(e)) };
    }
    let out = f().and_then(|v| {
        l.conn.execute_batch("COMMIT").map_err(db)?;
        Ok(v)
    });
    if out.is_err() {
        let _ = l.conn.execute_batch("ROLLBACK");
    }
    out.map(Some)
}

/// The chain part of `rolekit tick`, called once. An error in one chain wakes its owner and leaves
/// the other chains and the rest of the tick running. Returns one line for each owner wake.
pub fn tick(l: &Ledger, probe: &dyn Probe, heads: &dyn Heads) -> Res<Vec<String>> {
    let mut stmt = l
        .conn
        .prepare("SELECT id, owner, scope, spec_json FROM chains WHERE state = 'open' ORDER BY id")
        .map_err(db)?;
    let chains: Vec<(String, String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let mut lines = Vec::new();
    for (id, owner, scope, json) in chains {
        let Ok(s) = serde_json::from_str::<Spec>(&json) else {
            // The columns name the owner; the report file needs the spec, so the row carries none.
            let t = Target {
                id: &id,
                owner: &owner,
                scope: &scope,
                file: None,
            };
            let wake = Wake::new("error", "spec-unreadable");
            match end(l, &t, None, wake) {
                Ok(line) => lines.extend(line),
                Err(e) => lines.push(format!("ALARM chain {id}: {}", e.msg)),
            }
            continue;
        };
        match move_chain(l, &s, probe, heads) {
            Ok(line) => lines.extend(line),
            Err(e) => {
                let wake = Wake {
                    detail: e.msg,
                    ..Wake::new("error", "chain-error")
                };
                let reason = wake.detail.clone();
                match end(l, &target(&s), None, wake) {
                    Ok(Some(line)) => lines.push(line),
                    // The chain had already ended, or the store is busy: the reason must show.
                    Ok(None) => lines.push(format!("ALARM chain {id}: {reason}")),
                    Err(e) => lines.push(format!("ALARM chain {id}: {}; {reason}", e.msg)),
                }
            }
        }
    }
    Ok(lines)
}

fn target(s: &Spec) -> Target<'_> {
    Target {
        id: &s.id,
        owner: &s.owner,
        scope: &s.scope,
        file: Some(side_file(s, "report")),
    }
}

/// Closes a step that is still in `state`. `false`: another tick moved it.
fn close(l: &Ledger, st: &Step, state: &str, result: &str) -> Res<bool> {
    let n = l
        .conn
        .execute(
            "UPDATE chain_steps SET state = 'closed', result = ?3
             WHERE chain = ?1 AND seq = ?2 AND state = ?4",
            params![st.chain, st.seq, result, state],
        )
        .map_err(db)?;
    l.conn
        .execute(
            "UPDATE chains SET moved_at = ?2 WHERE id = ?1",
            params![st.chain, l.now],
        )
        .map_err(db)?;
    Ok(n == 1)
}

/// Ends the chain with one wake, unless it already left `open` or its step moved. `at` is the step
/// and the state the caller saw; `None` closes whatever step is not closed.
fn end(l: &Ledger, t: &Target, at: Option<(&Step, &str)>, mut wake: Wake) -> Res<Option<String>> {
    let done = write(l, || {
        if !is_open(l, t.id)? {
            return Ok(None);
        }
        // The wake names the step it is about, also when the caller holds none (an error).
        wake.step = match at {
            Some((step, _)) => Some((step.kind, step.role_key.clone())),
            None => current(l, t.id)?.map(|(step, _)| (step.kind, step.role_key)),
        };
        if let Some((step, state)) = at {
            if !close(l, step, state, wake.why)? {
                return Ok(None);
            }
        } else {
            l.conn
                .execute(
                    "UPDATE chain_steps SET state = 'closed', result = ?2
                     WHERE chain = ?1 AND state <> 'closed'",
                    params![t.id, wake.why],
                )
                .map_err(db)?;
        }
        wake_owner(l, t, wake).map(Some)
    })?;
    Ok(done.flatten())
}

fn is_open(l: &Ledger, chain: &str) -> Res<bool> {
    l.conn
        .query_row(
            "SELECT state = 'open' FROM chains WHERE id = ?1",
            [chain],
            |r| r.get(0),
        )
        .map_err(db)
}

/// The step of a chain that is not closed, with its state.
fn current(l: &Ledger, chain: &str) -> Res<Option<(Step, String)>> {
    l.conn
        .query_row(
            "SELECT chain, seq, kind, role_key, session, deadline_at, state FROM chain_steps
             WHERE chain = ?1 AND state <> 'closed' ORDER BY seq LIMIT 1",
            [chain],
            |r| {
                let kind: String = r.get(2)?;
                let step = Step {
                    chain: r.get(0)?,
                    seq: r.get(1)?,
                    kind: Kind::parse(&kind),
                    role_key: r.get(3)?,
                    session: r.get(4)?,
                    deadline_at: r.get(5)?,
                };
                Ok((step, r.get(6)?))
            },
        )
        .optional()
        .map_err(db)
}

fn move_chain(l: &Ledger, s: &Spec, probe: &dyn Probe, heads: &dyn Heads) -> Res<Option<String>> {
    let Some((step, state)) = current(l, &s.id)? else {
        // Only a chain that stayed with no step for a whole step deadline is dead.
        let moved: i64 = l
            .conn
            .query_row("SELECT moved_at FROM chains WHERE id = ?1", [&s.id], |r| {
                r.get(0)
            })
            .map_err(db)?;
        if moved + s.step_secs >= l.now {
            return Ok(None);
        }
        return end(l, &target(s), None, Wake::new("error", "no-open-step"));
    };
    let late = step.deadline_at < l.now;
    match state.as_str() {
        "pending" if late => expired(l, s, &step),
        "pending" => open(l, s, &step).map(|_| None),
        // A spawn in flight. Past the deadline it is lost: never start it again.
        "opening" if late => end(
            l,
            &target(s),
            Some((&step, "opening")),
            Wake::new("error", "not-opened"),
        ),
        "opening" => Ok(None),
        _ => match probe.observe(l, &step)? {
            Some(raw) => act(l, s, &step, raw, heads),
            None if late => end(
                l,
                &target(s),
                Some((&step, "open")),
                Wake::new("alarm", "deadline"),
            ),
            None => Ok(None),
        },
    }
}

/// A step that stayed `pending` past its deadline: the owner reads why the pool refused it.
fn expired(l: &Ledger, s: &Spec, step: &Step) -> Res<Option<String>> {
    let wake = match pool_now(l, s, cfg(s, step.kind)) {
        Err(e) => Wake {
            detail: e.msg,
            ..Wake::new("error", "pool-refused")
        },
        Ok(_) => Wake::new("error", "not-opened"),
    };
    end(l, &target(s), Some((step, "pending")), wake)
}

/// What a finished step leads to, decided before the write.
enum Move {
    /// Open the next step, with the fix rounds so far and the head the reviewer approved.
    Open(Kind, i64, Option<String>),
    Wake(Wake),
}

fn act(l: &Ledger, s: &Spec, step: &Step, raw: Raw, heads: &dyn Heads) -> Res<Option<String>> {
    let status = classify(&raw);
    let (rounds, approved): (i64, Option<String>) = l
        .conn
        .query_row(
            "SELECT fix_rounds, approved_head FROM chains WHERE id = ?1",
            [&s.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db)?;
    let (row, broken) = (raw.row, raw.broken);
    // The check of the role runs first, with no lock held: a failed one keeps the child.
    let unaccepted = match status {
        Status::Done => unaccepted(cfg(s, step.kind))?,
        _ => None,
    };
    let accepted = unaccepted.is_none();
    let decided = match next(step.kind, status) {
        _ if !accepted => Move::Wake(Wake {
            detail: unaccepted.unwrap_or_default(),
            child: raw,
            ..Wake::new("error", "done-when-failed")
        }),
        Next::Open(kind) => Move::Open(kind, rounds, None),
        Next::Verdict => judge(s, step.kind, rounds, approved.as_deref(), heads)?,
        Next::Wake(kind, why) => Move::Wake(Wake {
            report_state: (kind == "report").then_some("PARTIAL"),
            child: raw,
            ..Wake::new(kind, why)
        }),
    };
    let mut line = None;
    let mut pending = None;
    let mut archive = false;
    write(l, || {
        // Another tick may have taken the row or the step since they were read.
        if !is_open(l, &s.id)?
            || !unread(l, row)?
            || !close(l, step, "open", &format!("{status:?}"))?
        {
            return Ok(());
        }
        if let Some(id) = row {
            l.conn
                .execute("UPDATE messages SET status = 'closed' WHERE id = ?1", [id])
                .map_err(db)?;
            // What this child's stall rows said is answered by the row that was read.
            l.conn
                .execute(
                    "UPDATE messages SET status = 'closed' WHERE to_role = ?1 AND from_role = ?2
                     AND kind = 'stopped-no-report' AND status = 'queued'",
                    params![chain_role(&s.id), step.role_key],
                )
                .map_err(db)?;
        }
        if (accepted && status == Status::Done) || broken {
            // The child is finished or broken: free its key; archive its session after the commit.
            leases::retire(l.conn, &step.role_key, &l.now_text())?;
            archive = true;
        }
        match decided {
            Move::Open(kind, rounds, approved) => {
                l.conn
                    .execute(
                        "UPDATE chains SET fix_rounds = ?2,
                         approved_head = COALESCE(?3, approved_head) WHERE id = ?1",
                        params![s.id, rounds, approved],
                    )
                    .map_err(db)?;
                pending = Some(insert_pending(l, s, kind, rounds)?);
            }
            Move::Wake(mut wake) => {
                wake.step = Some((step.kind, step.role_key.clone()));
                line = Some(wake_owner(l, &target(s), wake)?);
            }
        }
        Ok(())
    })?;
    if archive {
        let _ = l.runner.archive(&step.session);
    }
    if let Some(next) = pending {
        // A refusal of the pool keeps the step `pending`: later ticks try again.
        open(l, s, &next)?;
    }
    Ok(line)
}

/// `Some`: why the DONE of this child is not accepted (LIF-8).
fn unaccepted(cfg: &StepCfg) -> Res<Option<String>> {
    let Some(check) = &cfg.done_when else {
        return Ok(None);
    };
    let code = ShellDoneWhen::in_dir(Path::new(&check.dir)).exit_code(&check.command)?;
    Ok((code != 0).then(|| format!("done_when exited {code}: {}", check.command)))
}

/// The row of a child that nobody has read yet (`true` when the result is no row).
fn unread(l: &Ledger, row: Option<i64>) -> Res<bool> {
    let Some(id) = row else {
        return Ok(true);
    };
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND status = 'queued')",
            [id],
            |r| r.get(0),
        )
        .map_err(db)
}

/// A reviewer is done: compare its verdict file with the head of the branch. Anything but one
/// verdict on the current head wakes the owner. The final reviewer opens only here, after a
/// reviewer APPROVE on the current head.
fn judge(s: &Spec, who: Kind, rounds: i64, approved: Option<&str>, heads: &dyn Heads) -> Res<Move> {
    let woke = |why| Ok(Move::Wake(Wake::new("error", why)));
    let file = if who == Kind::Final {
        final_verdict_path(s)
    } else {
        s.verdict_path.clone()
    };
    let (verdict, head) = match read_verdict(&file) {
        Ok(v) => v,
        Err(why) => return woke(why),
    };
    if head != heads.head(&s.repo, &s.branch)? || (who == Kind::Final && approved != Some(&head)) {
        return woke("stale-head");
    }
    let findings = format!("review findings: {file}");
    Ok(match verdict {
        Verdict::Approve if who == Kind::Reviewer && s.final_reviewer.is_some() => {
            Move::Open(Kind::Final, rounds, Some(head))
        }
        Verdict::Approve => Move::Wake(Wake {
            detail: findings,
            verdict: Some("APPROVE"),
            report_state: Some("DONE"),
            ..Wake::new("report", "approved")
        }),
        Verdict::Changes if rounds >= MAX_FIX_ROUNDS => Move::Wake(Wake {
            detail: findings,
            verdict: Some("CHANGES"),
            ..Wake::new("blocked", "cap-reached")
        }),
        Verdict::Changes => Move::Open(Kind::Fix, rounds + 1, None),
    })
}

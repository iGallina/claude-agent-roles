//! `tick`: apply the roster thresholds (`LIF-7`, `LIF-8`). Code decides time and executor.
use super::archive::archive_role;
use super::archive::closer;
use super::model::*;
use super::observe::{Failure, Policy};
use super::rotate::{Deps, recover, rotate_cold};
use crate::error::Res;
use crate::runner::Agent;
use crate::state::Kind;

/// Marks on one generation of a role: it had its one replacement, and its hold is told.
const REPLACED: &str = "replaced";
const HELD: &str = "held";

#[derive(Debug, Default)]
pub struct TickReport {
    /// Lines for stdout, in order: `ALARM <role_key> vacant`, `ROTATED ...`, `ARCHIVED ...`.
    pub lines: Vec<String>,
    pub errors: Vec<String>,
}

pub fn tick(d: &Deps, policy: &Policy) -> Res<TickReport> {
    let mut r = TickReport::default();
    // LIF-4: a rotation that a crash left half done is finished or undone before anything else.
    for old in d.leases.stale_rotating() {
        match recover(d, &old) {
            Ok(l) => r.lines.push(l),
            Err(e) => r.errors.push(format!("{}: {e}", old.role_key)),
        }
    }
    let active = d.leases.active();
    // An empty list that a store error caused is an error, not a quiet tick.
    d.leases.take_error()?;
    for lease in active {
        let (key, sid) = (lease.role_key.as_str(), lease.holder_session_id.as_str());
        // LIF-7: a holder that is gone, or archived outside rolekit, makes the lease vacant once.
        if d.runner.inspect(sid)? != Agent::Live {
            if d.leases.set_vacant(key, lease.generation) {
                r.lines.push(format!("ALARM {key} vacant"));
            }
            continue;
        }
        let obs = d.obs.observe(sid)?;
        // LIF-8: an ephemeral role is archived only after its report and its `done_when` exit 0.
        if lease.kind == Kind::Ephemeral {
            let accepted = match &lease.done_when {
                Some(cmd) if d.msgs.has_report_from(key, lease.generation) => {
                    d.done.exit_code(cmd)? == 0
                }
                _ => false,
            };
            if accepted {
                match archive_role(d, key, &mut |l| r.lines.push(l.to_string())) {
                    Ok(_) => r.lines.push(format!("ARCHIVED {key}")),
                    Err(e) => r.errors.push(format!("{key}: {e}")),
                }
                continue;
            }
        }
        // A chain child is the chain's to stop: a rotation would give it no brief and the roster
        // model. The chain tick wakes the owner when its turn fails.
        let of_chain = lease
            .reply_to_role
            .as_deref()
            .is_some_and(|r| r.starts_with("chain+"));
        if of_chain {
            continue;
        }
        let generation = lease.generation;
        // A usage limit is no reason to rotate, and an unknown cause is not guessed: hold the role
        // with one alarm. Any other failure gets one replacement, then the owner decides.
        if !obs.can_take_turn {
            let why = match d.obs.failure(sid) {
                Failure::Limit => Some("usage limit"),
                Failure::Unknown => Some("turn failed, cause unknown"),
                Failure::Other if d.state.mark(key, generation, REPLACED) => None,
                Failure::Other => Some("turn failed after one replacement, the owner decides"),
            };
            if let Some(why) = why {
                let first = d
                    .leases
                    .claim_held_alarm(key, generation)?
                    .unwrap_or_else(|| d.state.mark(key, generation, HELD));
                if first {
                    r.lines.push(format!("ALARM {key} held ({why})"));
                }
                continue;
            }
        } else if d.state.marked(key, generation, HELD) && d.obs.failure(sid) != Failure::Limit {
            // The episode is over: the next one raises its own alarm.
            d.state.unmark(key, generation, HELD);
        }
        let reason = if !obs.can_take_turn {
            Some(("cannot-take-turn", false))
        } else if obs.context_used > policy.budget_for(key) {
            Some(("context-budget", true))
        } else {
            None
        };
        if let Some((why, healthy)) = reason {
            match rotate_cold(d, key, lease.generation, healthy) {
                Ok(n) => {
                    // The replacement of a failed holder is never replaced for failing.
                    if !healthy {
                        d.state.mark(key, n.generation, REPLACED);
                    }
                    r.lines
                        .push(format!("ROTATED {key} generation {} ({why})", n.generation));
                }
                // A concurrent rotation already replaced this holder.
                Err(e) if e.code == REFUSED => r.lines.push(format!("SKIPPED {key}: {e}")),
                Err(e) => r.errors.push(format!("{key}: {e}")),
            }
        }
    }
    // LIF-5: a live session that no lease holds any more is closed. The closer spares an active holder.
    // H-05: the line names the retired role and generation (STO-5), never the session id.
    let retired: Vec<Lease> = d
        .leases
        .all()
        .into_iter()
        .filter(|l| l.state == LeaseState::Retired && !l.holder_session_id.is_empty())
        .collect();
    let strays: Vec<String> = retired
        .iter()
        .map(|l| l.holder_session_id.clone())
        .filter(|s| d.runner.inspect(s).ok() == Some(Agent::Live))
        .collect();
    d.leases.take_error()?;
    match closer(d, &strays) {
        Ok(done) => {
            for sid in done {
                if let Some(l) = retired.iter().find(|l| l.holder_session_id == sid) {
                    r.lines
                        .push(format!("CLOSED {} generation {}", l.role_key, l.generation));
                }
            }
        }
        Err(e) => r.errors.push(format!("closer: {e}")),
    }
    Ok(r)
}

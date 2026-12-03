//! `tick`: apply the roster thresholds (`LIF-7`, `LIF-8`). Code decides time and executor.
use super::archive::archive_role;
use super::model::*;
use super::observe::Policy;
use super::rotate::{Deps, rotate_cold};
use crate::error::Res;
use crate::runner::Agent;
use crate::state::Kind;

#[derive(Debug, Default)]
pub struct TickReport {
    /// Lines for stdout, in order: `ALARM <role_key> vacant`, `ROTATED ...`, `ARCHIVED ...`.
    pub lines: Vec<String>,
    pub errors: Vec<String>,
}

pub fn tick(d: &Deps, policy: &Policy) -> Res<TickReport> {
    let mut r = TickReport::default();
    for lease in d.leases.active() {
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
                Some(cmd) if d.msgs.has_report_from(key) => d.done.exit_code(cmd)? == 0,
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
        let reason = if !obs.can_take_turn {
            Some(("cannot-take-turn", false))
        } else if obs.context_used > policy.budget_for(key) {
            Some(("context-budget", true))
        } else {
            None
        };
        if let Some((why, healthy)) = reason {
            match rotate_cold(d, key, lease.generation, healthy) {
                Ok(n) => r
                    .lines
                    .push(format!("ROTATED {key} generation {} ({why})", n.generation)),
                // A concurrent rotation already replaced this holder.
                Err(e) if e.code == REFUSED => r.lines.push(format!("SKIPPED {key}: {e}")),
                Err(e) => r.errors.push(format!("{key}: {e}")),
            }
        }
    }
    Ok(r)
}

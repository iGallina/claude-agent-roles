//! Archive transition (`LIF-6`) and the closer (`LIF-5`).
use super::model::*;
use super::rotate::Deps;
use crate::error::Res;

/// `active` to `retired`. Each active child lease goes to `out` before the parent is archived.
pub fn archive_role(d: &Deps, role_key: &str, out: &mut dyn FnMut(&str)) -> Res<Lease> {
    let Some(lease) = d
        .leases
        .current(role_key)
        .filter(|l| l.state == LeaseState::Active)
    else {
        return refuse(
            "LSE-3",
            &format!("{role_key} has no active lease"),
            "rolekit status",
        );
    };
    let children: Vec<Lease> = d
        .leases
        .active()
        .into_iter()
        .filter(|l| l.spawned_by_role.as_deref() == Some(role_key) && l.scope == lease.scope)
        .collect();
    for c in &children {
        out(&format!("child {} generation {}", c.role_key, c.generation));
    }
    let retired = d.leases.retire(role_key, lease.generation)?;
    d.runner.archive(&lease.holder_session_id)?;
    Ok(retired)
}

/// The closer archives a session only when no `active` or `rotating` lease names it as holder.
/// Returns the sessions it archived.
pub fn closer(d: &Deps, candidates: &[String]) -> Res<Vec<String>> {
    let mut done = Vec::new();
    for s in candidates {
        let lease = d.leases.find_by_session(s);
        // A store error reads as "no lease": it must never make an active holder look free.
        d.leases.take_error()?;
        let holds =
            lease.is_some_and(|l| matches!(l.state, LeaseState::Active | LeaseState::Rotating));
        if !holds {
            d.runner.archive(s)?;
            done.push(s.clone());
        }
    }
    Ok(done)
}

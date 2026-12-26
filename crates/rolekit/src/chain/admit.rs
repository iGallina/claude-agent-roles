//! Admission of the children of a chain, before anything opens: the same rules as a `delegate`,
//! checked with the provider, model and options of each STEP. Capacity is not checked here: the
//! pool slot is taken when each step opens (`open.rs`).
use super::open::cfg;
use super::{Kind, Spec, StepCfg, child_key};
use crate::error::Res;
use crate::ledger::verbs::pool_for_role;
use crate::ledger::verbs::{ChildAsk, check_child};
use crate::ledger::{Ledger, addr, refuse};
use crate::pools::{Pool, get_pool, list_pools};
use crate::spawn::spec::SpawnRoster;

pub(super) fn admit(l: &Ledger, roster: &SpawnRoster, s: &Spec) -> Res<()> {
    let steps = [Kind::Worker, Kind::Reviewer, Kind::Fix, Kind::Final];
    for kind in steps {
        if kind == Kind::Final && s.final_reviewer.is_none() {
            continue;
        }
        let cfg = cfg(s, kind);
        let key = child_key(s, kind, 1);
        l.admission.admit(&s.owner, &key)?;
        let options = cfg
            .options
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        let ask = ChildAsk {
            provider: &cfg.provider,
            model: &cfg.model,
            options: &options,
            preset: &cfg.preset,
        };
        check_child(l.conn, roster, &s.owner, &key, &ask)?;
        check_provider(roster, &key, &cfg.provider)?;
        check_pool_fits(l, s, cfg)?;
    }
    Ok(())
}

/// SPN-4: a role with a provider list takes no other provider. With an empty list the provider is
/// the value of the step.
fn check_provider(roster: &SpawnRoster, key: &str, provider: &str) -> Res<()> {
    let allowed = roster
        .roles
        .get(addr::role_type(key))
        .map_or(&[][..], |r| &r.allowed_providers);
    if allowed.is_empty() || allowed.iter().any(|p| p == provider) {
        return Ok(());
    }
    Err(refuse(
        "SPN-4",
        format!("the roster does not allow provider {provider:?} for {key}. valid: {allowed:?}"),
    ))
}

/// The facts of a pool that time does not change: it exists, serves the provider of the step and
/// allows the scope. A store with no pool has no gate.
fn check_pool_fits(l: &Ledger, s: &Spec, cfg: &StepCfg) -> Res<()> {
    let all = list_pools(l.conn)?;
    if all.is_empty() {
        return Ok(());
    }
    let named = match &cfg.pool {
        Some(name) => Some(get_pool(l.conn, name)?.ok_or_else(|| {
            refuse(
                "SPN-4",
                format!("pool {name:?} does not exist. valid: rolekit pool list"),
            )
        })?),
        None => None,
    };
    let candidates: Vec<&Pool> = match &named {
        Some(p) => vec![p],
        None => all.iter().collect(),
    };
    if !candidates.iter().any(|p| p.provider == cfg.provider) {
        return Err(refuse(
            "SPN-4",
            format!(
                "no pool of this role serves provider {:?}. valid: rolekit pool list",
                cfg.provider
            ),
        ));
    }
    if !candidates
        .iter()
        .any(|p| p.provider == cfg.provider && p.allows_scope(&s.scope))
    {
        return Err(refuse(
            "SPN-2",
            format!(
                "no pool of this role allows scope {:?}. valid: rolekit pool list",
                s.scope
            ),
        ));
    }
    Ok(())
}

/// The pool the next child of `cfg` takes now; `None`: the store has no pool.
pub(super) fn pool_now(l: &Ledger, s: &Spec, cfg: &StepCfg) -> Res<Option<Pool>> {
    pool_for_role(
        l.conn,
        l.now,
        &s.scope,
        std::slice::from_ref(&cfg.provider),
        cfg.pool.as_deref(),
    )
}

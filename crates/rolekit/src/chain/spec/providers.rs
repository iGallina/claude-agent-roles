//! A step never moves the work to a provider that the roster does not allow (SPN-4).
use super::super::admit::admit;
use super::*;
use crate::spawn::spec::SpawnRoster;

/// `worker` and `reviewer`, both spawnable by `pm`, with `allowed` as the worker's providers.
fn roster(allowed: &[&str]) -> SpawnRoster {
    let mut r = SpawnRoster::default_roster();
    let mut worker = r.roles["worker"].clone();
    worker.unattended = false;
    let mut reviewer = worker.clone();
    reviewer.allowed_providers.clear();
    worker.allowed_providers = allowed.iter().map(|p| p.to_string()).collect();
    r.roles.insert("worker".into(), worker);
    r.roles.insert("reviewer".into(), reviewer);
    r.roles
        .get_mut("pm")
        .unwrap()
        .may_spawn
        .push("reviewer".into());
    r
}

/// Every step on an allowed provider, except the worker step on `provider-b`.
fn spec_on_b() -> Spec {
    let on = |provider: &str, model: &str| StepCfg {
        provider: provider.into(),
        model: model.into(),
        ..StepCfg::default()
    };
    Spec {
        worker: on("provider-b", "model-b1"),
        reviewer: on("provider-a", "model-a1"),
        fix: on("provider-a", "model-a1"),
        ..spec()
    }
}

#[test]
fn a_step_on_a_provider_the_role_does_not_allow_is_refused_at_start() {
    let w = World::new();
    let e = admit(&w.at(T0), &roster(&["provider-a"]), &spec_on_b()).unwrap_err();
    assert!(
        e.msg.contains("SPN-4") && e.msg.contains("provider-b"),
        "{}",
        e.msg
    );
}

#[test]
fn a_role_with_no_provider_list_takes_the_provider_of_the_step() {
    let w = World::new();
    admit(&w.at(T0), &roster(&[]), &spec_on_b()).unwrap();
}

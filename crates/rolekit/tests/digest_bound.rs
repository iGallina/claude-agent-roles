//! The digest door dates a new role from its lease. The child gets its brief while it is spawned,
//! so the lease must carry the time the spawn began, not the time it was committed.
mod common;
use common::{Box_, T0};

#[test]
fn a_spawned_lease_is_bound_at_the_start_of_the_spawn() {
    let b = Box_::sandbox();
    b.db()
        .execute(
            "INSERT INTO pools(name,provider,account,scope,allowed_scopes,wip_limit,active_wip,updated_at)
             VALUES('build','prov','test','default','[\"default\",\"sandbox\"]',2,0,?1)",
            [T0],
        )
        .unwrap();
    let roster = serde_json::json!({
        "roles": {"worker": {"kind":"ephemeral","provider":"prov","model":"","pool":"build",
            "scope":"default","unattended":true,"permission_preset":"worker"}},
        "provider_model_map": {"prov": {"options": [], "models": []}}
    });
    std::fs::write(b.path().join("roster.json"), roster.to_string()).unwrap();
    let r = b.run_at(T0, &["spawn", "--role", "worker+a"], &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let bound: String = b
        .db()
        .query_row("SELECT updated_at FROM leases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bound, T0);
}

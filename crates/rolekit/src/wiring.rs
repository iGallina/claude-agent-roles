//! Glue between the lane modules: code that joins two lanes lives here, not in a lane module.
use crate::clock;
use crate::error::{NONE, Res, fail};
use crate::leases;
use std::path::Path;

/// The scope of a lease that the operator `set` binds.
pub const SET_SCOPE: &str = "default";

/// Operator `set`: after the key store records the holder, bind the lease of `role_key` to
/// `session_id` (LSE-1, LSE-2). An earlier `active` lease of a gone holder becomes `vacant` first:
/// `set` has already refused a live holder. A seed key outside the SPEC grammar (`<role>/<task>`)
/// keeps its key-store entry only: the ledger cannot address it (KEY-5).
pub fn bind_on_set(home: &Path, role_key: &str, session_id: &str) -> Res<()> {
    bind_on_set_scoped(home, role_key, session_id, SET_SCOPE)
}

/// `set` with a scope (MSG-6): the lease takes `scope`, not the default.
pub fn bind_on_set_scoped(home: &Path, role_key: &str, session_id: &str, scope: &str) -> Res<()> {
    if crate::ledger::addr::parse(role_key).is_err() {
        return Ok(());
    }
    let conn = crate::ledger::open(home)?;
    let at = clock::now()?;
    leases::vacate(&conn, role_key, &at)?;
    leases::bind(
        &conn,
        &leases::Bind {
            role_key,
            session_id,
            spawned_by_role: None,
            reply_to_role: None,
            scope,
        },
        &at,
    )?;
    use crate::ledger::traits::EventSink;
    DbEvents { conn: &conn }.record("lease_bound", scope, &format!("{role_key} by set"));
    Ok(())
}

/// Operator `retire`: the `active` lease of `role_key` becomes `retired`.
pub fn retire_lease(home: &Path, role_key: &str) -> Res<()> {
    if crate::ledger::addr::parse(role_key).is_err() {
        return Ok(());
    }
    let conn = crate::ledger::open(home)?;
    if leases::retire(&conn, role_key, &clock::now()?)? {
        use crate::ledger::traits::EventSink;
        DbEvents { conn: &conn }.record("lease_retired", "default", role_key);
    }
    Ok(())
}

/// `delegate`: when the child role key has no `active` lease, start a session for it with the
/// labels `role`, `spawned_by_role`, `scope` (SPN-7) and bind its lease, `reply_to_role` = the
/// parent. The ledger row was enqueued first; `deliver` gives it to this holder.
pub fn spawn_child(
    conn: &rusqlite::Connection,
    runner: &dyn crate::runner::Runner,
    parent: &leases::Lease,
    child: &str,
) -> Res<Option<String>> {
    if leases::active(conn, child)?.is_some() {
        return Ok(None);
    }
    let labels = vec![
        format!("role={child}"),
        format!("spawned_by_role={}", parent.role_key),
        format!("scope={}", parent.scope),
    ];
    let sid = runner.spawn(&labels)?;
    leases::bind(
        conn,
        &leases::Bind {
            role_key: child,
            session_id: &sid,
            spawned_by_role: Some(&parent.role_key),
            reply_to_role: Some(&parent.role_key),
            scope: &parent.scope,
        },
        &clock::now()?,
    )?;
    use crate::ledger::traits::EventSink;
    DbEvents { conn }.record(
        "lease_bound",
        &parent.scope,
        &format!("{child} by delegate"),
    );
    Ok(Some(sid))
}

/// The ledger's `EventSink` over the Phase 1 `events` table (STO-3). A failed append is printed
/// to stderr: the verb that caused it has already committed.
pub struct DbEvents<'a> {
    pub conn: &'a rusqlite::Connection,
}

impl crate::ledger::traits::EventSink for DbEvents<'_> {
    fn record(&self, kind: &str, scope: &str, detail: &str) {
        let at = clock::now().unwrap_or_default();
        if let Err(e) = self.conn.execute(
            "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, ?2, 'ledger', ?3, ?4)",
            rusqlite::params![scope, kind, serde_json::json!({ "detail": detail }).to_string(), at],
        ) {
            eprintln!("rolekit: events append failed: {e}");
        }
    }
}

/// `whoami` for a session that holds a lease but no key-store entry (a delegated child).
pub fn lease_key_of(home: &Path, session_id: &str) -> Res<Option<String>> {
    let conn = crate::ledger::open(home)?;
    Ok(leases::by_session(&conn, session_id)?
        .filter(|l| l.state == "active")
        .map(|l| l.role_key))
}

/// Operator `set`: refuse a key whose `active` lease holder is a live session other than `id`
/// (LSE-1). Runs before the key store is written, so a refusal leaves no partial state. It finds
/// holders that the seed label check misses: a delegated child carries `role=<role key>`.
pub fn refuse_live_lease(
    home: &Path,
    runner: &dyn crate::runner::Runner,
    role_key: &str,
    id: &str,
) -> Res<()> {
    if crate::ledger::addr::parse(role_key).is_err() || !home.join(crate::db::DB_FILE).exists() {
        return Ok(());
    }
    let conn = crate::ledger::open(home)?;
    let Some(holder) = leases::active(&conn, role_key)?.and_then(|l| l.holder_session_id) else {
        return Ok(());
    };
    if holder != id && runner.inspect(&holder)? == crate::runner::Agent::Live {
        return fail(
            NONE,
            format!(
                "LSE-1: {role_key} has a live lease holder: {holder}. rolekit retire {role_key} first"
            ),
        );
    }
    Ok(())
}

/// Spawn admission for `delegate` from the roster `may_spawn` edges (SPN-1). Pool gates stay with
/// `rolekit spawn`.
pub struct RosterAdmission(pub crate::state::Roster);

impl crate::ledger::traits::Admission for RosterAdmission {
    fn admit(&self, parent_role: &str, child_role: &str) -> Res<()> {
        let (p, c) = (
            crate::ledger::addr::role_type(parent_role),
            crate::ledger::addr::role_type(child_role),
        );
        if self
            .0
            .roles
            .get(p)
            .is_some_and(|r| r.may_spawn.iter().any(|t| t == c))
        {
            return Ok(());
        }
        Err(crate::ledger::refuse(
            "SPN-1",
            format!(
                "{parent_role} has no may_spawn edge to {c}; valid: rolekit escalate --payload <PATH>"
            ),
        ))
    }
}

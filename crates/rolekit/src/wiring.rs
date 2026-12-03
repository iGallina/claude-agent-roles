//! Glue between the lane modules: code that joins two lanes lives here, not in a lane module.
use crate::clock;
use crate::error::Res;
use crate::leases;
use std::path::Path;

/// The scope of a lease that the operator `set` binds.
pub const SET_SCOPE: &str = "default";

/// Operator `set`: after the key store records the holder, bind the lease of `role_key` to
/// `session_id` (LSE-1, LSE-2). An earlier `active` lease of a gone holder becomes `vacant` first:
/// `set` has already refused a live holder. A seed key outside the SPEC grammar (`<role>/<task>`)
/// keeps its key-store entry only: the ledger cannot address it (KEY-5).
pub fn bind_on_set(home: &Path, role_key: &str, session_id: &str) -> Res<()> {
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
            scope: SET_SCOPE,
        },
        &at,
    )?;
    Ok(())
}

/// Operator `retire`: the `active` lease of `role_key` becomes `retired`.
pub fn retire_lease(home: &Path, role_key: &str) -> Res<()> {
    if crate::ledger::addr::parse(role_key).is_err() {
        return Ok(());
    }
    let conn = crate::ledger::open(home)?;
    leases::retire(&conn, role_key, &clock::now()?)?;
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

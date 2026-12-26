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
    Ok(())
}

/// The lease lookup of the `paseo` adapter. It reads only, so it works while another call holds
/// the write lock. A store that cannot be read counts as held: nothing is then archived.
pub fn lease_lookup(home: &Path) -> Box<dyn Fn(&str) -> bool + Send + Sync> {
    let db = home.join(crate::ledger::DB_FILE);
    Box::new(move |id| {
        if !db.exists() {
            return false;
        }
        let held = || -> rusqlite::Result<bool> {
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM leases \
                     WHERE holder_session_id = ?1 AND state != 'retired')",
                    [id],
                    |r| r.get(0),
                )
        };
        held().unwrap_or(true)
    })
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

/// `delegate`: when the child role key has no `active` lease, start a session for it from a full
/// spawn spec (role, the provider of its pool, model, options, preset, the labels `role`,
/// `spawned_by_role`, `scope` (SPN-7), and the brief), take its pool slot and bind its lease,
/// `reply_to_role` = the parent. The caller holds the write transaction: the row, the session, the
/// pool slot and the lease commit together. The row was enqueued first; `deliver` gives it to this
/// holder.
pub fn spawn_child(
    conn: &rusqlite::Connection,
    runner: &dyn crate::runner::Runner,
    roster: &crate::spawn::spec::SpawnRoster,
    parent: &leases::Lease,
    child: &str,
    brief: &str,
) -> Res<Option<String>> {
    if leases::active(conn, child)?.is_some() {
        return Ok(None);
    }
    let pool = crate::ledger::verbs::check_delegate_spawn(
        conn,
        clock::now_secs()?,
        roster,
        parent,
        child,
    )?;
    spawn_child_with_pool(conn, runner, roster, parent, child, brief, pool)
}

/// Builds the `SpawnSpec` for a delegated child session (SPN-7, pool and account labels).
pub fn child_spawn_spec(
    roster: &crate::spawn::spec::SpawnRoster,
    parent: &leases::Lease,
    child: &str,
    brief: &str,
    pool: Option<&crate::pools::Pool>,
) -> crate::adapters::SpawnSpec {
    let role = roster
        .roles
        .get(crate::ledger::addr::role_type(child))
        .cloned();
    let mut labels = vec![
        format!("role={child}"),
        format!("spawned_by_role={}", parent.role_key),
        format!("scope={}", parent.scope),
    ];
    labels.extend(pool.into_iter().flat_map(crate::pools::Pool::labels));
    crate::adapters::SpawnSpec {
        role: child.to_string(),
        provider: pool
            .map(|p| p.provider.clone())
            .or_else(|| role.as_ref().map(|r| r.provider.clone()))
            .unwrap_or_default(),
        model: role.as_ref().map(|r| r.model.clone()).unwrap_or_default(),
        options: role
            .as_ref()
            .map(|r| {
                r.options
                    .iter()
                    .map(|(k, v)| {
                        let text = match v {
                            serde_json::Value::String(t) => t.clone(),
                            other => other.to_string(),
                        };
                        (k.clone(), text)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        preset: role
            .as_ref()
            .and_then(|r| r.permission_preset.clone())
            .unwrap_or_default(),
        labels,
        prompt_path: brief.to_string(),
    }
}

/// Starts a child session for `delegate` using the pool already selected by admission (F-26).
pub fn spawn_child_with_pool(
    conn: &rusqlite::Connection,
    runner: &dyn crate::runner::Runner,
    roster: &crate::spawn::spec::SpawnRoster,
    parent: &leases::Lease,
    child: &str,
    brief: &str,
    pool: Option<crate::pools::Pool>,
) -> Res<Option<String>> {
    if leases::active(conn, child)?.is_some() {
        return Ok(None);
    }
    let spec = child_spawn_spec(roster, parent, child, brief, pool.as_ref());
    // The child gets its brief while it starts: its lease is bound from here.
    let at = clock::now()?;
    let sid = runner.spawn_spec(&spec)?;
    let bound = leases::bind_in(
        conn,
        &leases::Bind {
            role_key: child,
            session_id: &sid,
            spawned_by_role: Some(&parent.role_key),
            reply_to_role: Some(&parent.role_key),
            scope: &parent.scope,
        },
        &at,
    )
    .and_then(|_| match &pool {
        Some(p) => crate::pools::bind_pool(conn, child, &p.name, &parent.scope),
        None => Ok(()),
    });
    if let Err(mut e) = bound {
        // The transaction rolls back; the session that started must not outlive it.
        if let Some(left) = crate::runner::still_live(&sid, runner.discard(&sid)) {
            e.msg = format!("{}; {left}", e.msg);
        }
        return Err(e);
    }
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
        return crate::error::refuse_why(
            "LSE-1",
            format!("{role_key} has a live lease holder: {holder}"),
            &format!("rolekit retire {role_key}"),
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

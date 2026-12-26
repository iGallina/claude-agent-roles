//! Provider and account capacity pools (`pools` SQLite table, Phase 4).
//!
//! Keeps our migration fragment in `spawn/schema_pools.sql` and provides `open_test_db()`
//! (in-memory SQLite) plus `open_db(home)` (WAL mode under `ROLEKIT_HOME`).
use crate::clock;
use crate::error::{ERR, Res, fail};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

pub const SCHEMA_SQL: &str = include_str!("spawn/schema_pools.sql");
pub const DB_FILE: &str = "rolekit.db";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pool {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub account: String,
    pub scope: String,
    pub allowed_scopes: Vec<String>,
    #[serde(default)]
    pub closed_until: Option<String>,
    pub wip_limit: i64,
    #[serde(default)]
    pub active_wip: i64,
    pub updated_at: String,
}

impl Pool {
    /// The spawn labels that tell a runner which pool admission chose, and its account when set.
    pub fn labels(&self) -> Vec<String> {
        let mut out = vec![format!("pool={}", self.name)];
        if !self.account.is_empty() {
            out.push(format!("account={}", self.account));
        }
        out
    }

    pub fn allows_scope(&self, scope: &str) -> bool {
        let s = scope.trim();
        !s.is_empty() && self.allowed_scopes.iter().any(|allowed| allowed == s)
    }

    /// Returns `Some(closed_until)` when the pool is closed at `now_secs`, else `None`.
    pub fn is_closed_at(&self, now_secs: i64) -> Res<Option<String>> {
        let Some(until) = &self.closed_until else {
            return Ok(None);
        };
        let Some(until_secs) = clock::parse_rfc3339(until) else {
            return fail(
                ERR,
                format!(
                    "pool {:?} has invalid closed_until RFC 3339 timestamp: {until:?}",
                    self.name
                ),
            );
        };
        if now_secs < until_secs {
            Ok(Some(until.clone()))
        } else {
            Ok(None)
        }
    }

    pub fn has_capacity(&self) -> bool {
        self.active_wip < self.wip_limit
    }
}

pub fn migrate(conn: &Connection) -> Res<()> {
    crate::db::migrate(conn)
}

pub fn open_test_db() -> Res<Connection> {
    let conn = Connection::open_in_memory()
        .or_else(|e| fail(ERR, format!("sqlite in-memory open failed: {e}")))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .or_else(|e| fail(ERR, format!("sqlite pragma failed: {e}")))?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn open_db(home: &Path) -> Res<Connection> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .or_else(|e| fail(ERR, format!("cannot create {}: {e}", home.display())))?;
    let path = home.join(DB_FILE);
    let conn = Connection::open(&path)
        .or_else(|e| fail(ERR, format!("sqlite open {} failed: {e}", path.display())))?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;",
    )
    .or_else(|e| fail(ERR, format!("sqlite pragma failed: {e}")))?;
    migrate(&conn)?;
    Ok(conn)
}

fn row_to_pool(row: &Row<'_>) -> rusqlite::Result<Pool> {
    let scopes_json: String = row.get(4)?;
    let allowed_scopes: Vec<String> = serde_json::from_str(&scopes_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Pool {
        name: row.get(0)?,
        provider: row.get(1)?,
        account: row.get(2)?,
        scope: row.get(3)?,
        allowed_scopes,
        closed_until: row.get(5)?,
        wip_limit: row.get(6)?,
        active_wip: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

pub fn upsert_pool(conn: &Connection, pool: &Pool) -> Res<()> {
    if pool.scope.trim().is_empty() {
        return fail(ERR, "STO-2: pool scope must be non-empty");
    }
    if pool.provider.trim().is_empty() {
        return fail(ERR, "pool provider must be non-empty");
    }
    if pool.wip_limit < 0 || pool.active_wip < 0 {
        return fail(ERR, "pool wip_limit and active_wip must be non-negative");
    }
    if let Some(until) = &pool.closed_until
        && clock::parse_rfc3339(until).is_none()
    {
        return fail(
            ERR,
            format!("closed_until must be RFC 3339 UTC, got {until:?}"),
        );
    }
    let scopes_json = serde_json::to_string(&pool.allowed_scopes)
        .or_else(|e| fail(ERR, format!("serialize allowed_scopes failed: {e}")))?;
    conn.execute(
        "INSERT INTO pools (name, provider, account, scope, allowed_scopes, closed_until, wip_limit, active_wip, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(name) DO UPDATE SET
           provider = excluded.provider,
           account = excluded.account,
           scope = excluded.scope,
           allowed_scopes = excluded.allowed_scopes,
           closed_until = excluded.closed_until,
           wip_limit = excluded.wip_limit,
           active_wip = excluded.active_wip,
           updated_at = excluded.updated_at",
        params![
            pool.name,
            pool.provider,
            pool.account,
            pool.scope,
            scopes_json,
            pool.closed_until,
            pool.wip_limit,
            pool.active_wip,
            pool.updated_at,
        ],
    )
    .or_else(|e| fail(ERR, format!("upsert_pool failed: {e}")))?;
    append_event(
        conn,
        &pool.scope,
        "pool-upsert",
        "operator",
        &format!("pool {} wip_limit {}", pool.name, pool.wip_limit),
        &pool.updated_at,
    )?;
    Ok(())
}

/// `active_wip` as read: the stored count (work the operator declared with `pool upsert`) plus the keys
/// of the pool that still hold an active or rotating lease, plus spawn reservations still in flight
/// (`:now` is the clock: an expired row, left by a killed spawn, holds no slot).
/// `leases` is the source of truth, so an archive or a retire frees the slot with no caller (SPN-6).
const WIP_EXPR: &str = "active_wip + (SELECT count(*) FROM pool_leases pl WHERE pl.pool = pools.name \
     AND EXISTS (SELECT 1 FROM leases l WHERE l.role_key = pl.role_key AND l.state IN ('active','rotating'))) \
     + (SELECT count(*) FROM spawn_reservations sr WHERE sr.pool = pools.name \
     AND sr.expires_at > :now \
     AND NOT EXISTS (SELECT 1 FROM leases l WHERE l.role_key = sr.role_key AND l.state IN ('active','rotating')))";

pub fn get_pool(conn: &Connection, name: &str) -> Res<Option<Pool>> {
    conn.query_row(
        &format!("SELECT name, provider, account, scope, allowed_scopes, closed_until, wip_limit, {WIP_EXPR}, updated_at
         FROM pools WHERE name = :name"),
        named_params! {":name": name, ":now": clock::now()?},
        row_to_pool,
    )
    .optional()
    .or_else(|e| fail(ERR, format!("get_pool failed: {e}")))
}

pub fn list_pools(conn: &Connection) -> Res<Vec<Pool>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name, provider, account, scope, allowed_scopes, closed_until, wip_limit, {WIP_EXPR}, updated_at
             FROM pools ORDER BY name ASC"
        ))
        .or_else(|e| fail(ERR, format!("list_pools prepare failed: {e}")))?;
    let rows = stmt
        .query_map(named_params! {":now": clock::now()?}, row_to_pool)
        .or_else(|e| fail(ERR, format!("list_pools query failed: {e}")))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.or_else(|e| fail(ERR, format!("list_pools row failed: {e}")))?);
    }
    Ok(out)
}

pub fn close_pool(conn: &Connection, name: &str, closed_until: &str, now: &str) -> Res<()> {
    if clock::parse_rfc3339(closed_until).is_none() {
        return fail(
            ERR,
            format!("closed_until must be RFC 3339 UTC, got {closed_until:?}"),
        );
    }
    let changed = conn
        .execute(
            "UPDATE pools SET closed_until = ?2, updated_at = ?3 WHERE name = ?1",
            params![name, closed_until, now],
        )
        .or_else(|e| fail(ERR, format!("close_pool failed: {e}")))?;
    if changed == 0 {
        return fail(ERR, format!("pool {name:?} not found"));
    }
    pool_event(
        conn,
        name,
        "pool-closed",
        &format!("until {closed_until}"),
        now,
    )?;
    Ok(())
}

pub fn reopen_pool(conn: &Connection, name: &str, now: &str) -> Res<()> {
    let changed = conn
        .execute(
            "UPDATE pools SET closed_until = NULL, updated_at = ?2 WHERE name = ?1",
            params![name, now],
        )
        .or_else(|e| fail(ERR, format!("reopen_pool failed: {e}")))?;
    if changed == 0 {
        return fail(ERR, format!("pool {name:?} not found"));
    }
    pool_event(conn, name, "pool-reopened", "reopened", now)?;
    Ok(())
}

/// The pool that `role_key` holds a slot of.
pub fn bound_pool(conn: &Connection, role_key: &str) -> Res<Option<String>> {
    conn.query_row(
        "SELECT pool FROM pool_leases WHERE role_key = ?1",
        params![role_key],
        |r| r.get(0),
    )
    .optional()
    .or_else(|e| fail(ERR, format!("bound_pool failed: {e}")))
}

/// Records that `role_key` runs on `pool` (replaces an earlier pool of the same key).
pub fn bind_pool(conn: &Connection, role_key: &str, pool: &str, scope: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO pool_leases(role_key, pool, scope) VALUES(?1, ?2, ?3)
         ON CONFLICT(role_key) DO UPDATE SET pool = excluded.pool, scope = excluded.scope",
        params![role_key, pool, scope],
    )
    .or_else(|e| fail(ERR, format!("bind_pool failed: {e}")))?;
    Ok(())
}

/// STO-3: a pool transition writes one `events` row in the scope of the pool.
fn pool_event(conn: &Connection, name: &str, kind: &str, detail: &str, now: &str) -> Res<()> {
    let scope: String = conn
        .query_row(
            "SELECT scope FROM pools WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )
        .or_else(|e| fail(ERR, format!("pool scope query failed: {e}")))?;
    append_event(
        conn,
        &scope,
        kind,
        "operator",
        &format!("{name}: {detail}"),
        now,
    )
}

pub fn increment_wip(conn: &Connection, name: &str, now: &str) -> Res<()> {
    let changed = conn
        .execute(
            "UPDATE pools SET active_wip = active_wip + 1, updated_at = ?2 WHERE name = ?1",
            params![name, now],
        )
        .or_else(|e| fail(ERR, format!("increment_wip failed: {e}")))?;
    if changed == 0 {
        return fail(ERR, format!("pool {name:?} not found"));
    }
    Ok(())
}

pub fn decrement_wip(conn: &Connection, name: &str, now: &str) -> Res<()> {
    let changed = conn
        .execute(
            "UPDATE pools SET active_wip = CASE WHEN active_wip > 0 THEN active_wip - 1 ELSE 0 END, updated_at = ?2 WHERE name = ?1",
            params![name, now],
        )
        .or_else(|e| fail(ERR, format!("decrement_wip failed: {e}")))?;
    if changed == 0 {
        return fail(ERR, format!("pool {name:?} not found"));
    }
    Ok(())
}

pub fn append_event(
    conn: &Connection,
    scope: &str,
    kind: &str,
    actor: &str,
    detail: &str,
    created_at: &str,
) -> Res<()> {
    if scope.trim().is_empty() {
        return fail(ERR, "STO-2: event scope must be non-empty");
    }
    conn.execute(
        "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            scope,
            kind,
            actor,
            serde_json::json!({ "detail": detail }).to_string(),
            created_at
        ],
    )
    .or_else(|e| fail(ERR, format!("append_event failed: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pool() -> Pool {
        Pool {
            name: "pool-a".into(),
            provider: "provider-a".into(),
            account: "acct-1".into(),
            scope: "client-a".into(),
            allowed_scopes: vec!["client-a".into()],
            closed_until: None,
            wip_limit: 2,
            active_wip: 0,
            updated_at: "2026-01-31T12:00:00Z".into(),
        }
    }

    #[test]
    fn upsert_get_list_and_scope_checks() {
        let conn = open_test_db().unwrap();
        let p = sample_pool();
        upsert_pool(&conn, &p).unwrap();
        let got = get_pool(&conn, "pool-a").unwrap().unwrap();
        assert_eq!(got, p);
        assert!(got.allows_scope("client-a"));
        assert!(!got.allows_scope("client-b"));
        assert_eq!(list_pools(&conn).unwrap().len(), 1);
    }

    #[test]
    fn empty_scope_is_rejected_by_sto2() {
        let conn = open_test_db().unwrap();
        let mut p = sample_pool();
        p.scope = "   ".into();
        assert!(upsert_pool(&conn, &p).is_err());
    }

    #[test]
    fn an_expired_reservation_holds_no_slot() {
        let conn = open_test_db().unwrap();
        upsert_pool(&conn, &sample_pool()).unwrap();
        let before = get_pool(&conn, "pool-a").unwrap().unwrap().active_wip;
        conn.execute(
            "INSERT INTO spawn_reservations (role_key, pool, scope, token, expires_at, created_at)
             VALUES ('role-x', 'pool-a', 'client-a', 't', '2026-01-31T12:00:00Z', '2026-01-31T11:00:00Z')",
            [],
        )
        .unwrap();
        assert_eq!(
            get_pool(&conn, "pool-a").unwrap().unwrap().active_wip,
            before
        );
        assert_eq!(list_pools(&conn).unwrap()[0].active_wip, before);
    }

    #[test]
    fn close_until_and_wip_limits() {
        let conn = open_test_db().unwrap();
        upsert_pool(&conn, &sample_pool()).unwrap();
        close_pool(
            &conn,
            "pool-a",
            "2026-01-31T15:00:00Z",
            "2026-01-31T12:00:00Z",
        )
        .unwrap();
        let p = get_pool(&conn, "pool-a").unwrap().unwrap();
        let t_before = clock::parse_rfc3339("2026-01-31T12:00:00Z").unwrap();
        let t_after = clock::parse_rfc3339("2026-01-31T15:00:00Z").unwrap();
        assert_eq!(
            p.is_closed_at(t_before).unwrap().as_deref(),
            Some("2026-01-31T15:00:00Z")
        );
        assert_eq!(p.is_closed_at(t_after).unwrap(), None);

        assert!(p.has_capacity());
        increment_wip(&conn, "pool-a", "2026-01-31T12:01:00Z").unwrap();
        increment_wip(&conn, "pool-a", "2026-01-31T12:02:00Z").unwrap();
        let full = get_pool(&conn, "pool-a").unwrap().unwrap();
        assert!(!full.has_capacity());
        decrement_wip(&conn, "pool-a", "2026-01-31T12:03:00Z").unwrap();
        assert!(get_pool(&conn, "pool-a").unwrap().unwrap().has_capacity());

        reopen_pool(&conn, "pool-a", "2026-01-31T12:04:00Z").unwrap();
        assert_eq!(
            get_pool(&conn, "pool-a").unwrap().unwrap().closed_until,
            None
        );
    }

    #[test]
    fn events_table_is_append_only() {
        let conn = open_test_db().unwrap();
        append_event(
            &conn,
            "client-a",
            "refused",
            "worker+a",
            "SPN-1",
            "2026-01-31T12:00:00Z",
        )
        .unwrap();
        assert!(
            conn.execute("UPDATE events SET detail_json = 'x'", [])
                .is_err_and(|e| e.to_string().contains("STO-3")),
            "the trigger, not a missing column, refuses the update"
        );
        assert!(
            conn.execute("DELETE FROM events", [])
                .is_err_and(|e| e.to_string().contains("STO-3"))
        );
    }

    #[test]
    fn open_db_uses_wal_mode() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db(dir.path()).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
    }
}

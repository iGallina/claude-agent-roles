//! Short-lived reservations for `spawn` and `delegate` (reserve, run, commit).
//!
//! A spawn reserves the role key (and its pool slot) in one short write transaction, runs the
//! runner wrapper with no write transaction open, then commits the lease and brief row in a
//! second short write transaction. A crash between reserve and commit leaves a row that expires.
use crate::clock;
use crate::error::{ERR, Res, fail};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::atomic::{AtomicU64, Ordering};

/// Grace period added to the spawn time limit so a reservation never expires while a slow
/// wrapper is still within its allowed limit.
pub const GRACE_SECS: i64 = 30;

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Reservation lifetime in seconds: `ROLEKIT_SPAWN_TIMEOUT_SECS` (or the default 120 s limit)
/// plus `GRACE_SECS`.
pub fn ttl_secs() -> i64 {
    let limit = std::env::var("ROLEKIT_SPAWN_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(crate::adapters::paseo::spawn_command::DEFAULT_LIMIT.as_secs());
    i64::try_from(limit)
        .unwrap_or(120)
        .saturating_add(GRACE_SECS)
}

/// Unique token identifying one reservation attempt (never a session id, STO-5).
pub fn next_token() -> String {
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("res-{}-{nanos}-{seq}", std::process::id())
}

/// Removes reservations whose `expires_at <= now`.
pub fn purge_expired(conn: &Connection, now_secs: i64) -> Res<()> {
    let now = clock::rfc3339(now_secs);
    conn.execute(
        "DELETE FROM spawn_reservations WHERE expires_at <= ?1",
        params![now],
    )
    .or_else(|e| fail(ERR, format!("purge spawn reservations failed: {e}")))?;
    Ok(())
}

/// Returns `Some(expires_at)` if `role_key` has an unexpired reservation at `now_secs`.
pub fn active(conn: &Connection, role_key: &str, now_secs: i64) -> Res<Option<String>> {
    let now = clock::rfc3339(now_secs);
    conn.query_row(
        "SELECT expires_at FROM spawn_reservations WHERE role_key = ?1 AND expires_at > ?2",
        params![role_key, now],
        |r| r.get(0),
    )
    .optional()
    .or_else(|e| fail(ERR, format!("query spawn reservation failed: {e}")))
}

/// Whether `role_key` has a live reservation at RFC 3339 UTC timestamp `at`.
pub fn has_live(conn: &Connection, role_key: &str, at: &str) -> Res<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM spawn_reservations WHERE role_key = ?1 AND expires_at > ?2)",
        params![role_key, at],
        |r| r.get(0),
    )
    .or_else(|e| fail(ERR, format!("query spawn reservation failed: {e}")))
}

/// Inserts a reservation for `role_key` after purging expired rows. Returns `true` if inserted,
/// `false` if another live reservation already holds `role_key`.
pub fn insert(
    conn: &Connection,
    role_key: &str,
    pool: Option<&str>,
    scope: &str,
    token: &str,
    now_secs: i64,
    ttl: i64,
) -> Res<bool> {
    purge_expired(conn, now_secs)?;
    let now = clock::rfc3339(now_secs);
    let expires = clock::rfc3339(now_secs.saturating_add(ttl));
    let n = conn
        .execute(
            "INSERT OR IGNORE INTO spawn_reservations (role_key, pool, scope, token, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![role_key, pool, scope, token, expires, now],
        )
        .or_else(|e| fail(ERR, format!("insert spawn reservation failed: {e}")))?;
    Ok(n == 1)
}

/// Consumes the caller's own reservation inside the commit transaction. Returns `false` if the
/// reservation expired and was purged or replaced by another caller.
pub fn claim(conn: &Connection, role_key: &str, token: &str) -> Res<bool> {
    let n = conn
        .execute(
            "DELETE FROM spawn_reservations WHERE role_key = ?1 AND token = ?2",
            params![role_key, token],
        )
        .or_else(|e| fail(ERR, format!("claim spawn reservation failed: {e}")))?;
    Ok(n == 1)
}

/// Best-effort release of the caller's own reservation after a failed runner or commit step.
pub fn release(conn: &Connection, role_key: &str, token: &str) {
    let _ = conn.execute(
        "DELETE FROM spawn_reservations WHERE role_key = ?1 AND token = ?2",
        params![role_key, token],
    );
}

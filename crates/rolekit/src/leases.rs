//! Leases (SPEC Section 8, LSE-1 to LSE-4): one `active` lease for each role key, a generation that
//! grows by 1 on each bind, and the only place that holds a session id (STO-5).
use crate::error::Res;
use crate::ledger::{addr, db, refuse};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub id: i64,
    pub role_key: String,
    pub generation: i64,
    pub state: String,
    pub holder_session_id: Option<String>,
    pub spawned_by_role: Option<String>,
    pub reply_to_role: Option<String>,
    pub scope: String,
}

const COLS: &str =
    "id, role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Lease> {
    Ok(Lease {
        id: r.get(0)?,
        role_key: r.get(1)?,
        generation: r.get(2)?,
        state: r.get(3)?,
        holder_session_id: r.get(4)?,
        spawned_by_role: r.get(5)?,
        reply_to_role: r.get(6)?,
        scope: r.get(7)?,
    })
}

pub struct Bind<'a> {
    pub role_key: &'a str,
    pub session_id: &'a str,
    pub spawned_by_role: Option<&'a str>,
    pub reply_to_role: Option<&'a str>,
    pub scope: &'a str,
}

/// Binds a session to a role key: `generation` + 1, state `active`. A role key with an `active`
/// lease refuses (LSE-1): retire it first. Runs in one write transaction (LSE-2).
pub fn bind(conn: &Connection, b: &Bind, at: &str) -> Res<Lease> {
    check_bind(b)?;
    conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
    let out = bind_inner(conn, b, at);
    conn.execute_batch(if out.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .map_err(db)?;
    out
}

/// `bind` for a caller that already holds the write transaction (`delegate` joins the row, the
/// session start and the lease in one).
pub fn bind_in(conn: &Connection, b: &Bind, at: &str) -> Res<Lease> {
    check_bind(b)?;
    bind_inner(conn, b, at)
}

fn check_bind(b: &Bind) -> Res<()> {
    addr::parse(b.role_key)?;
    for r in [b.spawned_by_role, b.reply_to_role].into_iter().flatten() {
        addr::parse(r)?;
    }
    if b.scope.is_empty() {
        return Err(refuse("STO-2", "a lease needs a non-empty scope"));
    }
    Ok(())
}

/// STO-3: one `events` row for each lease transition, written here so that no caller can skip it.
fn event(conn: &Connection, scope: &str, kind: &str, detail: &str, at: &str) {
    if let Err(e) = conn.execute(
        "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, ?2, 'ledger', ?3, ?4)",
        params![scope, kind, serde_json::json!({ "detail": detail }).to_string(), at],
    ) {
        eprintln!("rolekit: events append failed: {e}");
    }
}

fn bind_inner(conn: &Connection, b: &Bind, at: &str) -> Res<Lease> {
    // LSE-1: a rotating lease still holds the key until the rotation ends.
    let held: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM leases WHERE role_key = ?1 AND state IN ('active','rotating'))",
            [b.role_key],
            |r| r.get(0),
        )
        .map_err(db)?;
    if held {
        return Err(refuse(
            "LSE-1",
            format!(
                "{} already has an active or rotating lease; retire it first",
                b.role_key
            ),
        ));
    }
    if crate::spawn::reserve::has_live(conn, b.role_key, at)? {
        return Err(refuse(
            "LSE-1",
            format!(
                "{} already has a spawn in progress; wait for it or let it expire",
                b.role_key
            ),
        ));
    }
    let taken: Option<String> = conn
        .query_row(
            "SELECT role_key FROM leases WHERE holder_session_id = ?1 AND state = 'active'",
            [b.session_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    if let Some(k) = taken {
        return Err(refuse(
            "LSE-1",
            format!("session already holds {k}; one session, one role key"),
        ));
    }
    let generation: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(generation), 0) + 1 FROM leases WHERE role_key = ?1",
            [b.role_key],
            |r| r.get(0),
        )
        .map_err(db)?;
    conn.execute(
        "INSERT INTO leases (role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope, updated_at)
         VALUES (?1, ?2, 'active', ?3, ?4, ?5, ?6, ?7)",
        params![b.role_key, generation, b.session_id, b.spawned_by_role, b.reply_to_role, b.scope, at],
    )
    .map_err(db)?;
    event(
        conn,
        b.scope,
        "lease_bound",
        &format!("{} generation {generation}", b.role_key),
        at,
    );
    Ok(Lease {
        id: conn.last_insert_rowid(),
        role_key: b.role_key.into(),
        generation,
        state: "active".into(),
        holder_session_id: Some(b.session_id.into()),
        spawned_by_role: b.spawned_by_role.map(Into::into),
        reply_to_role: b.reply_to_role.map(Into::into),
        scope: b.scope.into(),
    })
}

/// The `active` lease of a role key.
pub fn active(conn: &Connection, role_key: &str) -> Res<Option<Lease>> {
    conn.query_row(
        &format!("SELECT {COLS} FROM leases WHERE role_key = ?1 AND state = 'active'"),
        [role_key],
        row,
    )
    .optional()
    .map_err(db)
}

/// The newest lease of a role key in any state (for the scope of an operator send).
pub fn latest(conn: &Connection, role_key: &str) -> Res<Option<Lease>> {
    conn.query_row(
        &format!("SELECT {COLS} FROM leases WHERE role_key = ?1 ORDER BY generation DESC LIMIT 1"),
        [role_key],
        row,
    )
    .optional()
    .map_err(db)
}

/// The lease of one generation of a role key, in any state (a late message of its holder).
pub fn at(conn: &Connection, role_key: &str, generation: i64) -> Res<Option<Lease>> {
    conn.query_row(
        &format!("SELECT {COLS} FROM leases WHERE role_key = ?1 AND generation = ?2"),
        params![role_key, generation],
        row,
    )
    .optional()
    .map_err(db)
}

/// The newest lease that carries this session id, in any state. Callers read the id only here and
/// at adapter calls (STO-5).
pub fn by_session(conn: &Connection, session_id: &str) -> Res<Option<Lease>> {
    conn.query_row(
        &format!("SELECT {COLS} FROM leases WHERE holder_session_id = ?1 ORDER BY (state = 'active') DESC, generation DESC LIMIT 1"),
        [session_id],
        row,
    )
    .optional()
    .map_err(db)
}

/// Active leases whose `reply_to_role` is set (children).
pub fn active_children(conn: &Connection) -> Res<Vec<Lease>> {
    let mut st =
        conn.prepare(&format!("SELECT {COLS} FROM leases WHERE state = 'active' AND reply_to_role IS NOT NULL ORDER BY id")).map_err(db)?;
    st.query_map([], row)
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)
}

fn set_state(conn: &Connection, role_key: &str, from: &str, to: &str, at: &str) -> Res<bool> {
    let scope: Option<String> = conn
        .query_row(
            "SELECT scope FROM leases WHERE role_key = ?1 AND state = ?2",
            params![role_key, from],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    let n = conn
        .execute(
            "UPDATE leases SET state = ?3, updated_at = ?4 WHERE role_key = ?1 AND state = ?2",
            params![role_key, from, to, at],
        )
        .map_err(db)?;
    if let (true, Some(scope)) = (n > 0, scope) {
        event(conn, &scope, &format!("lease_{to}"), role_key, at);
    }
    Ok(n > 0)
}

/// The newest lease of `role_key` is `rotating`: the key is held until the rotation ends (LSE-1).
pub fn is_rotating(conn: &Connection, role_key: &str) -> Res<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM leases WHERE role_key = ?1 AND state = 'rotating')",
        [role_key],
        |r| r.get(0),
    )
    .map_err(db)
}

/// `active` to `retired`. Returns whether a lease was active.
pub fn retire(conn: &Connection, role_key: &str, at: &str) -> Res<bool> {
    set_state(conn, role_key, "active", "retired", at)
}

/// `active` to `vacant`: the holder is gone and the next bind may take the key.
pub fn vacate(conn: &Connection, role_key: &str, at: &str) -> Res<bool> {
    set_state(conn, role_key, "active", "vacant", at)
}

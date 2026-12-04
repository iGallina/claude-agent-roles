//! Holder facts of the operator `set` (name, description) and the reads of `resolve`, `list` and
//! `whoami`: one row for each lease generation, in the store file next to the leases. The session
//! id stays in `leases.holder_session_id` only (STO-5).
use crate::error::Res;
use crate::ledger::db;
use rusqlite::Connection;
use std::path::Path;

const SQL: &str = "CREATE TABLE IF NOT EXISTS holders (
    role_key   TEXT NOT NULL,
    generation INTEGER NOT NULL,
    name       TEXT NOT NULL,
    desc       TEXT NOT NULL,
    set_at     TEXT NOT NULL,
    scope      TEXT NOT NULL CHECK (scope <> ''),
    PRIMARY KEY (role_key, generation)
);";

/// The store with the `holders` table.
pub fn open(home: &Path) -> Res<Connection> {
    let conn = crate::ledger::open_existing(home)?;
    conn.execute_batch(SQL).map_err(db)?;
    Ok(conn)
}

/// A lease with the facts of its `set`.
#[derive(Debug, Clone)]
pub struct Holder {
    pub key: String,
    pub generation: i64,
    pub id: String,
    pub state: String,
    pub scope: String,
    pub name: String,
    pub desc: String,
    pub set_at: String,
    pub changed_at: String,
}

pub fn insert(
    conn: &Connection,
    key: &str,
    generation: i64,
    name: &str,
    desc: &str,
    at: &str,
    scope: &str,
) -> Res<()> {
    conn.execute(
        "INSERT OR REPLACE INTO holders (role_key, generation, name, desc, set_at, scope) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![key, generation, name, desc, at, scope],
    )
    .map_err(db)?;
    Ok(())
}

pub fn remove(conn: &Connection, key: &str, generation: i64) -> Res<()> {
    conn.execute(
        "DELETE FROM holders WHERE role_key = ?1 AND generation = ?2",
        rusqlite::params![key, generation],
    )
    .map_err(db)?;
    Ok(())
}

fn query(conn: &Connection, filter: &str, arg: Option<&str>) -> Res<Vec<Holder>> {
    let sql = format!(
        "SELECT l.role_key, l.generation, COALESCE(l.holder_session_id, ''), l.state, l.scope,
                COALESCE(h.name, ''), COALESCE(h.desc, ''), COALESCE(h.set_at, l.updated_at), l.updated_at
         FROM leases l LEFT JOIN holders h ON h.role_key = l.role_key AND h.generation = l.generation
         WHERE {filter} ORDER BY l.updated_at, l.id"
    );
    let mut st = conn.prepare(&sql).map_err(db)?;
    let map = |r: &rusqlite::Row| {
        Ok(Holder {
            key: r.get(0)?,
            generation: r.get(1)?,
            id: r.get(2)?,
            state: r.get(3)?,
            scope: r.get(4)?,
            name: r.get(5)?,
            desc: r.get(6)?,
            set_at: r.get(7)?,
            changed_at: r.get(8)?,
        })
    };
    let rows = match arg {
        Some(a) => st.query_map([a], map),
        None => st.query_map([], map),
    }
    .map_err(db)?;
    rows.collect::<Result<_, _>>().map_err(db)
}

/// The `active` leases, by role key.
pub fn active(conn: &Connection) -> Res<Vec<Holder>> {
    let mut v = query(conn, "l.state = 'active'", None)?;
    v.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(v)
}

/// The active lease of one role key.
pub fn active_of(conn: &Connection, key: &str) -> Res<Option<Holder>> {
    Ok(
        query(conn, "l.state = 'active' AND l.role_key = ?1", Some(key))?
            .into_iter()
            .next(),
    )
}

/// The active lease that a session holds.
pub fn active_of_session(conn: &Connection, id: &str) -> Res<Option<Holder>> {
    Ok(query(
        conn,
        "l.state = 'active' AND l.holder_session_id = ?1",
        Some(id),
    )?
    .into_iter()
    .next())
}

/// Leases that ended (`retired`, `vacant`), oldest first.
pub fn history(conn: &Connection) -> Res<Vec<Holder>> {
    query(conn, "l.state IN ('retired', 'vacant')", None)
}

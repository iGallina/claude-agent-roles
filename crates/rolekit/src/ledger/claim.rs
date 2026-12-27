//! The claim of one holder's batch, so that no adapter call runs under the store's write lock:
//! claim and commit, send, record. A claim is alive while its process holds the lock on its token
//! file, which the system drops at death. A dead claim is replayed with the same rows and the same
//! delivery id, so an adapter that keeps the id drops the repeat (MSG-2).
use super::verbs::{MSG_COLS, Msg, msg_row};
use super::{Ledger, db};
use crate::error::{ERR, Res, fail};
use crate::leases;
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct Claim {
    role: String,
    generation: i64,
    token: String,
    /// The rows of the claim as first taken: the delivery id is bound to them.
    set: Vec<i64>,
    /// The rows of `set` that still need this delivery.
    pub rows: Vec<Msg>,
    pub session: String,
    lock: Option<(File, PathBuf)>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some((_, path)) = &self.lock {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The folder of the token files, next to the store; `None` for a store in memory.
fn folder(conn: &Connection) -> Option<PathBuf> {
    let store = std::path::Path::new(conn.path().filter(|p| !p.is_empty())?);
    Some(store.parent()?.join("deliver-claims"))
}

/// Makes the token file of this process and locks it.
fn hold(conn: &Connection, token: &str) -> Res<Option<(File, PathBuf)>> {
    let Some(dir) = folder(conn) else {
        return Ok(None);
    };
    let path = dir.join(token);
    let made = std::fs::create_dir_all(&dir)
        .and_then(|()| File::create(&path))
        .and_then(|f| f.try_lock_exclusive().map(|()| f));
    match made {
        Ok(f) => Ok(Some((f, path))),
        Err(e) => fail(ERR, format!("{}: {e}", path.display())),
    }
}

/// Whether the process that wrote `token` still runs its delivery.
fn alive(conn: &Connection, token: &str) -> bool {
    let Some(path) = folder(conn).map(|d| d.join(token)) else {
        return false;
    };
    let Ok(f) = File::open(&path) else {
        return false;
    };
    if f.try_lock_exclusive().is_err() {
        return true;
    }
    let _ = std::fs::remove_file(&path);
    false
}

/// One short write transaction: `step` under the write lock, committed on `Ok`.
fn locked<T>(l: &Ledger, step: impl FnOnce() -> Res<T>) -> Res<T> {
    l.conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
    match step().and_then(|v| l.conn.execute_batch("COMMIT").map_err(db).map(|()| v)) {
        Ok(v) => Ok(v),
        Err(e) => {
            let _ = l.conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn delivered_at(l: &Ledger, id: i64, generation: i64) -> Res<bool> {
    l.conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM message_records WHERE message_id = ?1 AND record = 'delivery' AND generation = ?2)",
            params![id, generation],
            |r| r.get(0),
        )
        .map_err(db)
}

/// The rows of `ids` that the holder of `generation` still has to get.
fn fresh(l: &Ledger, ids: &[i64], generation: i64) -> Res<Vec<Msg>> {
    let mut out = Vec::new();
    for &id in ids {
        let m = l
            .conn
            .query_row(
                &format!("SELECT {MSG_COLS} FROM messages WHERE id = ?1"),
                [id],
                msg_row,
            )
            .map_err(db)?;
        if m.status == "queued" || (m.status == "delivered" && !delivered_at(l, id, generation)?) {
            out.push(m);
        }
    }
    Ok(out)
}

/// The stored claim of a role: generation, token, rows.
fn stored(l: &Ledger, role: &str) -> Res<Option<(i64, String, Vec<i64>)>> {
    let row: Option<(i64, String, String)> = l
        .conn
        .query_row(
            "SELECT generation, token, row_ids FROM delivery_claims WHERE role_key = ?1",
            [role],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(db)?;
    Ok(row.map(|(g, t, ids)| {
        (
            g,
            t,
            ids.split(',').filter_map(|i| i.parse().ok()).collect(),
        )
    }))
}

/// A claim of this process with its token file locked, not yet in the store.
fn fresh_claim(conn: &Connection, role: &str, generation: i64) -> Res<Claim> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let token = format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos()),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let lock = hold(conn, &token)?;
    Ok(Claim {
        role: role.to_string(),
        generation,
        token,
        set: Vec::new(),
        rows: Vec::new(),
        session: String::new(),
        lock,
    })
}

fn store(conn: &Connection, claim: &Claim, at: &str) -> Res<()> {
    let set: Vec<String> = claim.set.iter().map(i64::to_string).collect();
    conn.execute(
        "INSERT OR REPLACE INTO delivery_claims (role_key, generation, token, row_ids, at) VALUES (?1,?2,?3,?4,?5)",
        params![claim.role, claim.generation, claim.token, set.join(","), at],
    )
    .map_err(db)?;
    Ok(())
}

/// The claim of a sender that owns the holder of `generation` before its lease is active: a cold
/// rotation, which sends `ids` itself. It takes over any claim of the role: the old holder is
/// gone. The caller releases it after its sends.
pub(crate) fn reserve(
    conn: &Connection,
    role: &str,
    generation: i64,
    ids: Vec<i64>,
    at: &str,
) -> Res<Claim> {
    let mut claim = fresh_claim(conn, role, generation)?;
    claim.set = ids;
    store(conn, &claim, at)?;
    Ok(claim)
}

/// Claims the batch of `role` for the holder of `generation`. `None`: the holder changed (LSE-4),
/// another pass is sending to it, or no row needs a delivery. A dead claim of the same generation
/// goes first and alone, with its own rows.
pub(crate) fn take(l: &Ledger, role: &str, generation: i64, ids: &[i64]) -> Res<Option<Claim>> {
    let mut claim = fresh_claim(l.conn, role, generation)?;
    let taken = locked(l, || {
        let Some(lease) = leases::active(l.conn, role)? else {
            return Ok(false);
        };
        if lease.generation != generation {
            return Ok(false);
        }
        claim.session = lease
            .holder_session_id
            .expect("an active lease has a holder");
        if let Some((old, token, set)) = stored(l, role)? {
            if alive(l.conn, &token) {
                return Ok(false);
            }
            if old == generation {
                claim.rows = fresh(l, &set, generation)?;
                claim.set = set;
            }
        }
        if claim.rows.is_empty() {
            claim.rows = fresh(l, ids, generation)?;
            claim.set = claim.rows.iter().map(|m| m.id).collect();
        }
        if claim.rows.is_empty() {
            l.conn
                .execute("DELETE FROM delivery_claims WHERE role_key = ?1", [role])
                .map_err(db)?;
            return Ok(false);
        }
        store(l.conn, &claim, &l.now_text())?;
        Ok(true)
    })?;
    Ok(taken.then_some(claim))
}

impl Claim {
    /// The id of this delivery: the row's own for one row, else a short name of the set.
    pub fn delivery_id(&self) -> String {
        if let [only] = self.set[..] {
            return super::deliver::delivery_id(only, self.generation);
        }
        let ids: Vec<String> = self.set.iter().map(i64::to_string).collect();
        let hash: String = Sha256::digest(ids.join("+").as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("batch-{hash}-g{}", self.generation)
    }

    pub fn generation(&self) -> i64 {
        self.generation
    }

    /// Drops the claim of a send that failed: the rows stay `queued`.
    pub fn release(self, conn: &Connection) -> Res<()> {
        conn.execute(
            "DELETE FROM delivery_claims WHERE role_key = ?1 AND token = ?2",
            params![self.role, self.token],
        )
        .map_err(db)?;
        Ok(())
    }

    /// Records the delivery after the send and returns the rows now delivered. A holder that
    /// rotated meanwhile gets nothing marked: the rows go to the new generation.
    pub fn record(self, l: &Ledger) -> Res<Vec<i64>> {
        locked(l, || {
            if stored(l, &self.role)?.is_none_or(|(_, token, _)| token != self.token) {
                return Ok(Vec::new());
            }
            let lease = leases::active(l.conn, &self.role)?
                .filter(|lease| lease.generation == self.generation);
            let mut done = Vec::new();
            if let Some(lease) = lease {
                for m in &self.rows {
                    write(l, m.id, &self.role, &lease)?;
                    done.push(m.id);
                }
            }
            l.conn
                .execute(
                    "DELETE FROM delivery_claims WHERE role_key = ?1",
                    [&self.role],
                )
                .map_err(db)?;
            Ok(done)
        })
    }
}

/// The delivery record and `delivered`. A row that is already recorded for this holder, or that
/// is past `delivered`, stays as it is.
fn write(l: &Ledger, id: i64, role: &str, lease: &leases::Lease) -> Res<()> {
    if delivered_at(l, id, lease.generation)? {
        return Ok(());
    }
    l.conn
        .execute(
            "INSERT INTO message_records (message_id, record, role_key, generation, scope, at) VALUES (?1,'delivery',?2,?3,?4,?5)
             ON CONFLICT(message_id, record) DO UPDATE SET role_key = excluded.role_key, generation = excluded.generation, at = excluded.at,
               first_at = COALESCE(message_records.first_at, message_records.at)",
            params![id, role, lease.generation, lease.scope, l.now_text()],
        )
        .map_err(db)?;
    l.conn
        .execute(
            "UPDATE messages SET status = 'delivered' WHERE id = ?1 AND status IN ('queued','delivered')",
            [id],
        )
        .map_err(db)?;
    let scope: String = l
        .conn
        .query_row("SELECT scope FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .map_err(db)?;
    l.events
        .record("delivered", &scope, &format!("row {id} to {role}"));
    Ok(())
}

/// The holder names a row (`ack`, `answer`) that was sent to it and is not recorded yet: the word
/// of the holder is the proof of delivery. `true` when the row is now `delivered`.
pub(crate) fn settle(l: &Ledger, id: i64, lease: &leases::Lease) -> Res<bool> {
    let sent = stored(l, &lease.role_key)?
        .is_some_and(|(generation, _, set)| generation == lease.generation && set.contains(&id));
    if sent {
        write(l, id, &lease.role_key, lease)?;
    }
    Ok(sent)
}

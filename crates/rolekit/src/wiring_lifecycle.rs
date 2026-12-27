//! Lifecycle's `LeaseStore` and `MessageStore` over the ledger tables `leases` and `messages`
//! (one store, `db.rs`). Each method is one statement or one `BEGIN IMMEDIATE` transaction.
use crate::digest::watch::Record;
use crate::error::Res;
use crate::ledger::db;
use crate::lifecycle::model::*;
use crate::lifecycle::observe::{Failure, FileInputs, ShellDoneWhen};
use crate::state::{Kind, Roster};
use rusqlite::{Connection, OptionalExtension, params};

/// Kind of a role type from the roster; a type the roster does not list is perennial.
pub fn kind_of(roster: &Roster, role_key: &str) -> Kind {
    roster
        .roles
        .get(crate::ledger::addr::role_type(role_key))
        .map_or(Kind::Perennial, |r| r.kind)
}

pub struct SqlLeases<'a> {
    pub conn: &'a Connection,
    pub roster: &'a Roster,
    pub now: String,
    /// First store error of a read that answered with an empty list (see `LeaseStore::take_error`).
    err: std::cell::RefCell<Option<String>>,
}

/// A rotation that stays `rotating` this long, in seconds, is a crash leftover (`LIF-4`).
pub const ROTATION_GRACE_SECS: i64 = 300;

const COLS: &str = "role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope, done_when";

fn state_of(s: &str) -> LeaseState {
    match s {
        "active" => LeaseState::Active,
        "rotating" => LeaseState::Rotating,
        "retired" => LeaseState::Retired,
        _ => LeaseState::Vacant,
    }
}

impl<'a> SqlLeases<'a> {
    pub fn new(conn: &'a Connection, roster: &'a Roster, now: String) -> SqlLeases<'a> {
        SqlLeases {
            conn,
            roster,
            now,
            err: Default::default(),
        }
    }

    fn fail_read(&self, e: rusqlite::Error) {
        self.err.borrow_mut().get_or_insert(e.to_string());
    }

    /// One `events` row for a lease transition (STO-3), in the transaction of the caller.
    fn event(&self, kind: &str, scope: &str, role_key: &str, detail: serde_json::Value) {
        let detail = serde_json::json!({ "role_key": role_key, "detail": detail }).to_string();
        if let Err(e) = self.conn.execute(
            "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, ?2, 'lease', ?3, ?4)",
            params![scope, kind, detail, self.now],
        ) {
            eprintln!("rolekit: events append failed: {e}");
        }
    }
}

impl SqlLeases<'_> {
    fn query(&self, filter: &str, arg: &dyn rusqlite::ToSql) -> Vec<Lease> {
        let sql = format!("SELECT {COLS} FROM leases WHERE {filter}");
        let mut st = match self.conn.prepare(&sql) {
            Ok(st) => st,
            Err(e) => {
                self.fail_read(e);
                return vec![];
            }
        };
        let rows = st.query_map([arg], |r| {
            let key: String = r.get(0)?;
            Ok(Lease {
                kind: kind_of(self.roster, &key),
                role_key: key.clone(),
                generation: r.get::<_, i64>(1)? as u64,
                state: state_of(&r.get::<_, String>(2)?),
                holder_session_id: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                spawned_by_role: r.get(4)?,
                reply_to_role: r.get(5)?,
                scope: r.get(6)?,
                // LIF-8: only the roster command runs. A lease copy never overrides it (H-14).
                done_when: self
                    .roster
                    .roles
                    .get(crate::ledger::addr::role_type(&key))
                    .and_then(|role| role.done_when.clone()),
            })
        });
        match rows {
            Ok(it) => it
                .filter_map(|r| match r {
                    Ok(l) => Some(l),
                    Err(e) => {
                        self.fail_read(e);
                        None
                    }
                })
                .collect(),
            Err(e) => {
                self.fail_read(e);
                vec![]
            }
        }
    }

    fn cas(&self, key: &str, generation: u64, from: &str, to: &str) -> Res<bool> {
        let n = self
            .conn
            .execute(
                "UPDATE leases SET state = ?4, updated_at = ?5 WHERE role_key = ?1 AND generation = ?2 AND state = ?3",
                params![key, generation as i64, from, to, self.now],
            )
            .map_err(db)?;
        Ok(n > 0)
    }

    fn insert(&self, b: &Lease) -> Res<()> {
        self.conn
            .execute(
                "INSERT INTO leases (role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope, done_when, updated_at)
                 VALUES (?1, ?2, 'active', ?3, ?4, ?5, ?6, ?7, ?8)",
                params![b.role_key, b.generation as i64, b.holder_session_id, b.spawned_by_role, b.reply_to_role, b.scope, b.done_when, self.now],
            )
            .map_err(db)?;
        Ok(())
    }

    fn tx<T>(&self, f: impl FnOnce() -> Res<T>) -> Res<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
        let out = f();
        self.conn
            .execute_batch(if out.is_ok() { "COMMIT" } else { "ROLLBACK" })
            .map_err(db)?;
        out
    }
}

impl LeaseStore for SqlLeases<'_> {
    fn claim_held_alarm(&self, role_key: &str, generation: u64) -> Res<Option<bool>> {
        crate::ledger::wake::claim_held_alarm(self.conn, role_key, generation as i64, &self.now)
    }

    fn bind(&self, b: Bind) -> Res<Lease> {
        self.tx(|| {
            let top = self.current(&b.role_key);
            if top
                .as_ref()
                .is_some_and(|t| matches!(t.state, LeaseState::Active | LeaseState::Rotating))
            {
                return refuse(
                    "LSE-1",
                    &format!("{} already has a holder", b.role_key),
                    "rolekit rotate --role <key>",
                );
            }
            let lease = Lease {
                generation: top.map_or(1, |t| t.generation + 1),
                state: LeaseState::Active,
                role_key: b.role_key,
                holder_session_id: b.session,
                spawned_by_role: b.spawned_by_role,
                reply_to_role: b.reply_to_role,
                scope: b.scope,
                kind: b.kind,
                done_when: b.done_when,
            };
            self.insert(&lease)?;
            Ok(lease)
        })
    }

    fn current(&self, role_key: &str) -> Option<Lease> {
        self.query("role_key = ?1 ORDER BY generation DESC LIMIT 1", &role_key)
            .pop()
    }

    fn find_by_session(&self, session: &str) -> Option<Lease> {
        self.query("holder_session_id = ?1 ORDER BY id DESC LIMIT 1", &session)
            .pop()
    }

    fn active(&self) -> Vec<Lease> {
        self.query("state = ?1 ORDER BY role_key", &"active")
    }

    fn all(&self) -> Vec<Lease> {
        self.query("?1 = 1 ORDER BY id", &1)
    }

    fn begin_rotation(&self, role_key: &str, generation: u64) -> Res<Lease> {
        if !self.cas(role_key, generation, "active", "rotating")? {
            return refuse(
                "LSE-3",
                &format!("{role_key} generation {generation} is not the active holder"),
                "rolekit tick",
            );
        }
        Ok(self.current(role_key).expect("row exists"))
    }

    fn finish_rotation(&self, role_key: &str, session: &str) -> Res<Lease> {
        self.tx(|| {
            let Some(old) = self
                .current(role_key)
                .filter(|l| l.state == LeaseState::Rotating)
            else {
                return refuse(
                    "LIF-4",
                    &format!("{role_key} is not rotating"),
                    "rolekit tick",
                );
            };
            self.cas(role_key, old.generation, "rotating", "retired")?;
            let new = Lease {
                generation: old.generation + 1,
                state: LeaseState::Active,
                holder_session_id: session.to_string(),
                ..old
            };
            self.insert(&new)?;
            // The link that makes two generations one tenure: a respawn has none.
            self.conn
                .execute(
                    "UPDATE leases SET rotated_from = ?3 WHERE role_key = ?1 AND generation = ?2",
                    params![role_key, new.generation as i64, old.generation as i64],
                )
                .map_err(db)?;
            self.event(
                "lease_rotated",
                &new.scope,
                role_key,
                serde_json::json!({ "from_generation": old.generation, "to_generation": new.generation }),
            );
            Ok(new)
        })
    }

    fn abort_rotation(&self, role_key: &str) {
        if let Some(l) = self.current(role_key) {
            let _ = self.cas(role_key, l.generation, "rotating", "active");
        }
    }

    fn stale_rotating(&self) -> Vec<Lease> {
        let before = crate::clock::parse_rfc3339(&self.now)
            .map(|t| crate::clock::rfc3339(t - ROTATION_GRACE_SECS))
            .unwrap_or_default();
        self.query(
            "state = 'rotating' AND updated_at <= ?1 ORDER BY role_key",
            &before,
        )
    }

    fn take_error(&self) -> Res<()> {
        match self.err.borrow_mut().take() {
            Some(e) => crate::error::fail(crate::error::ERR, format!("lease store: {e}")),
            None => Ok(()),
        }
    }

    fn set_vacant(&self, role_key: &str, generation: u64) -> bool {
        let changed = self
            .cas(role_key, generation, "active", "vacant")
            .unwrap_or(false);
        if changed {
            let scope = self.current(role_key).map(|l| l.scope).unwrap_or_default();
            self.event(
                "lease_vacant",
                &scope,
                role_key,
                serde_json::json!({ "generation": generation }),
            );
        }
        changed
    }

    fn retire(&self, role_key: &str, generation: u64) -> Res<Lease> {
        if !self.cas(role_key, generation, "active", "retired")? {
            return refuse(
                "LSE-3",
                &format!("{role_key} generation {generation} is not active"),
                "rolekit archive --role <key>",
            );
        }
        let l = self.current(role_key).expect("row exists");
        self.event(
            "lease_archived",
            &l.scope,
            role_key,
            serde_json::json!({ "generation": generation }),
        );
        Ok(l)
    }
}

pub struct SqlMessages<'a> {
    pub conn: &'a Connection,
    pub now: String,
}

const MCOLS: &str = "id, kind, from_role, COALESCE(to_role, ''), generation, status, COALESCE(payload_path, ''), origin, scope, report_state";

impl SqlMessages<'_> {
    fn query(&self, filter: &str, arg: &dyn rusqlite::ToSql) -> Vec<Message> {
        let sql = format!("SELECT {MCOLS} FROM messages WHERE {filter}");
        let Ok(mut st) = self.conn.prepare(&sql) else {
            return vec![];
        };
        let rows = st.query_map([arg], |r| {
            Ok(Message {
                id: r.get::<_, i64>(0)? as u64,
                kind: r.get(1)?,
                from_role: r.get(2)?,
                to_role: r.get(3)?,
                generation: r.get::<_, i64>(4)? as u64,
                status: match r.get::<_, String>(5)?.as_str() {
                    "delivered" => MsgStatus::Delivered,
                    "acked" => MsgStatus::Acked,
                    "closed" => MsgStatus::Closed,
                    _ => MsgStatus::Queued,
                },
                payload_path: r.get(6)?,
                origin: r.get(7)?,
                scope: r.get(8)?,
                report_state: r.get(9)?,
            })
        });
        rows.map(|it| it.flatten().collect()).unwrap_or_default()
    }

    fn set_status(&self, id: u64, status: &str) {
        let _ = self.conn.execute(
            "UPDATE messages SET status = ?2 WHERE id = ?1",
            params![id as i64, status],
        );
    }
}

/// The claim of a rotation, released when it drops. A release that fails leaves a claim that dies
/// with this process.
struct Held<'a> {
    conn: &'a Connection,
    claim: Option<crate::ledger::claim::Claim>,
}

impl RowHold for Held<'_> {}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(claim) = self.claim.take() {
            let _ = claim.release(self.conn);
        }
    }
}

impl MessageStore for SqlMessages<'_> {
    fn enqueue(&self, m: Message) -> Message {
        let scope: String = if m.scope.is_empty() {
            self.conn
                .query_row(
                    "SELECT scope FROM leases WHERE role_key = ?1 ORDER BY generation DESC LIMIT 1",
                    [&m.to_role],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or_else(|| crate::wiring::SET_SCOPE.to_string())
        } else {
            m.scope.clone()
        };
        let status = match m.status {
            MsgStatus::Queued => "queued",
            MsgStatus::Delivered => "delivered",
            MsgStatus::Acked => "acked",
            MsgStatus::Closed => "closed",
        };
        let _ = self.conn.execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, origin, status, payload_path, report_state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![m.kind, m.from_role, m.to_role, scope, m.generation as i64, m.origin, status, m.payload_path, m.report_state, self.now],
        );
        Message {
            id: self.conn.last_insert_rowid() as u64,
            scope,
            ..m
        }
    }

    fn get(&self, id: u64) -> Option<Message> {
        self.query("id = ?1", &(id as i64)).pop()
    }

    fn of_the_digest(&self, m: &Message) -> bool {
        let digest = crate::digest::wire::role_or_alarm(self.conn).0;
        crate::digest::wire::row(self.conn, m.id as i64)
            .ok()
            .flatten()
            .is_some_and(|row| {
                crate::digest::wire::takes(self.conn, digest.as_deref(), &row).unwrap_or(false)
            })
    }

    fn open_for(&self, to_role: &str) -> Vec<Message> {
        self.query(
            "to_role = ?1 AND status IN ('queued','delivered') ORDER BY id",
            &to_role,
        )
    }

    fn hold_rows(
        &self,
        role_key: &str,
        generation: u64,
        ids: &[u64],
    ) -> Res<Box<dyn RowHold + '_>> {
        let claim = crate::ledger::claim::reserve(
            self.conn,
            role_key,
            generation as i64,
            ids.iter().map(|&id| id as i64).collect(),
            &self.now,
        )?;
        Ok(Box::new(Held {
            conn: self.conn,
            claim: Some(claim),
        }))
    }

    fn mark_delivered(&self, m: &Message, to: &Lease) {
        // MSG-1: the delivery record names the generation that now holds the role. A row that
        // rotation sends again moves its record to the new generation.
        let done = self
            .conn
            .execute_batch("BEGIN IMMEDIATE")
            .and_then(|_| {
                self.conn.execute(
                    "INSERT INTO message_records (message_id, record, role_key, generation, scope, at)
                     VALUES (?1, 'delivery', ?2, ?3, ?4, ?5)
                     ON CONFLICT(message_id, record) DO UPDATE SET role_key = excluded.role_key,
                        generation = excluded.generation, scope = excluded.scope, at = excluded.at,
                        first_at = COALESCE(message_records.first_at, message_records.at)",
                    params![m.id as i64, to.role_key, to.generation as i64, to.scope, self.now],
                )?;
                self.conn.execute(
                    "UPDATE messages SET status = 'delivered' WHERE id = ?1 AND status IN ('queued','delivered')",
                    [m.id as i64],
                )?;
                // STO-3 (F-04): one `delivered` event, as `rolekit deliver` writes it.
                self.conn.execute(
                    "INSERT INTO events (scope, kind, subject, detail_json, created_at) VALUES (?1, 'delivered', 'ledger', ?2, ?3)",
                    params![
                        to.scope,
                        serde_json::json!({ "detail": format!("row {} to {}", m.id, to.role_key) }).to_string(),
                        self.now
                    ],
                )?;
                self.conn.execute_batch("COMMIT")
            });
        if let Err(e) = done {
            let _ = self.conn.execute_batch("ROLLBACK");
            eprintln!(
                "rolekit: rotate: delivery record of row {} failed: {e}",
                m.id
            );
        }
    }

    fn ack(&self, id: u64) {
        self.set_status(id, "acked");
    }

    fn has_report_from(&self, from_role: &str, generation: u64) -> bool {
        self.conn
            .query_row(
                "SELECT 1 FROM messages WHERE kind = 'report' AND from_role = ?1 AND generation = ?2 AND report_state = 'DONE' LIMIT 1",
                params![from_role, generation as i64],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }
}

/// Turn health and context size from the runner (`inspect_detail`, N-09).
pub struct Observation<'a> {
    pub home: &'a std::path::Path,
    pub runner: &'a dyn crate::runner::Runner,
}

impl crate::lifecycle::observe::Observer for Observation<'_> {
    fn observe(&self, session: &str) -> Res<crate::lifecycle::observe::Obs> {
        // N-09: the context size and the turn health come from the runner (`inspect_detail`).
        let detail = self.runner.inspect_detail(session)?;
        let live = detail.state == crate::runner::Agent::Live;
        // LIF-8: a live holder whose last turn failed cannot take a turn. An adapter with no
        // event source returns none, and the holder reads healthy.
        // The `paseo` event log is read once for each tick by `drain_events`; its failed turns
        // reach this check through `inspect_detail` (`Status`). A replay from 0 here would read
        // every listed session once more for each lease.
        let failed = self.runner.capabilities().adapter != "paseo"
            && self.runner.observe(0).is_ok_and(|(events, _)| {
                events.iter().any(
                    |e| matches!(e, crate::adapters::Obs::TurnFailure { session: s } if s == session),
                )
            });
        Ok(crate::lifecycle::observe::Obs {
            context_used: detail.context_size,
            can_take_turn: live && detail.turn_healthy && !failed,
        })
    }

    fn failure(&self, session: &str) -> Failure {
        if self.runner.capabilities().adapter != "paseo" {
            return Failure::Other;
        }
        // `paseo` says only `error`; the transcript of the session names a usage limit.
        match self
            .runner
            .view(session)
            .ok()
            .flatten()
            .and_then(|v| v.records)
        {
            Some(r) if r.iter().any(|x| matches!(x, Record::LimitStop)) => Failure::Limit,
            Some(_) => Failure::Other,
            None => Failure::Unknown,
        }
    }
}

/// Roster thresholds as policy: one context budget for each role type.
pub fn policy(roster: &Roster) -> crate::lifecycle::observe::Policy {
    let mut p = crate::lifecycle::observe::Policy::new(u64::MAX);
    for (t, r) in &roster.roles {
        if let Some(b) = r.context_budget {
            p.per_role_type.insert(t.clone(), b);
        }
    }
    p
}

/// The `paseo` event source, once for each tick: the events after the cursor in
/// `<home>/paseo-events/cursor`, one line each, and the cursor moves on. Other adapters print none.
pub fn drain_events(
    home: &std::path::Path,
    runner: &dyn crate::runner::Runner,
) -> Res<Vec<String>> {
    if runner.capabilities().adapter != "paseo" {
        return Ok(vec![]);
    }
    let file = home.join("paseo-events").join("cursor");
    let cursor: u64 = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0);
    let (events, next) = runner.observe(cursor)?;
    if next != cursor {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&file, next.to_string()).or_else(|e| {
            crate::error::fail(crate::error::ERR, format!("{}: {e}", file.display()))
        })?;
    }
    use crate::adapters::Obs;
    Ok(events
        .iter()
        .map(|e| match e {
            Obs::ManualArchive { session } => format!("observed manual-archive {session}"),
            Obs::TurnFailure { session } => format!("observed turn-failure {session}"),
            Obs::ExitNoReport { session } => format!("observed stopped {session}"),
            Obs::PermissionPrompt {
                session, age_secs, ..
            } => {
                format!("observed permission-prompt {session} {age_secs}s")
            }
            Obs::UnsupportedModel { model } => format!("observed unsupported-model {model}"),
        })
        .collect())
}

/// The lifecycle part of `rolekit tick` over the store of `home`.
pub fn tick(
    home: &std::path::Path,
    runner: &dyn crate::runner::Runner,
    now: &str,
) -> Res<Vec<String>> {
    let conn = crate::ledger::open(home)?;
    let roster = Roster::load(home)?;
    let leases = SqlLeases::new(&conn, &roster, now.to_string());
    let msgs = SqlMessages {
        conn: &conn,
        now: now.to_string(),
    };
    let inputs = FileInputs {
        home: home.to_path_buf(),
    };
    let done = ShellDoneWhen::in_dir(home);
    let d = crate::lifecycle::rotate::Deps {
        leases: &leases,
        msgs: &msgs,
        runner,
        obs: &Observation { home, runner },
        notes: &inputs,
        state: &inputs,
        done: &done,
    };
    let r = crate::lifecycle::tick::tick(&d, &policy(&roster))?;
    for e in &r.errors {
        eprintln!("rolekit: tick: {e}");
    }
    Ok(r.lines)
}

/// `rolekit rotate --role K` and `rolekit archive --role K`: operator only (LIF-1).
pub fn run_verb(
    cmd: &str,
    rest: &[String],
    home: &std::path::Path,
    runner: &dyn crate::runner::Runner,
) -> Res<i32> {
    use crate::lifecycle::authority::{Caller, archive_cmd, rotate_cmd};
    let [flag, key] = rest else {
        return crate::error::fail(
            crate::error::USAGE,
            format!("usage: rolekit {cmd} --role <ROLE_KEY>"),
        );
    };
    if flag != "--role" {
        return crate::error::fail(
            crate::error::USAGE,
            format!("usage: rolekit {cmd} --role <ROLE_KEY>"),
        );
    }
    let conn = crate::ledger::open(home)?;
    let roster = Roster::load(home)?;
    let now = crate::clock::now()?;
    let leases = SqlLeases::new(&conn, &roster, now.clone());
    let msgs = SqlMessages { conn: &conn, now };
    let inputs = FileInputs {
        home: home.to_path_buf(),
    };
    let done = ShellDoneWhen::in_dir(home);
    let d = crate::lifecycle::rotate::Deps {
        leases: &leases,
        msgs: &msgs,
        runner,
        obs: &Observation { home, runner },
        notes: &inputs,
        state: &inputs,
        done: &done,
    };
    let caller = Caller::from_env();
    if cmd == "rotate" {
        let l = rotate_cmd(&d, &caller, key)?;
        println!("ROTATED {} generation {}", l.role_key, l.generation);
    } else {
        archive_cmd(&d, &caller, key, &mut |l| println!("{l}"))?;
        println!("ARCHIVED {key}");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(store: &SqlLeases, key: &str, sid: &str) -> Res<Lease> {
        store.bind(Bind {
            role_key: key.into(),
            session: sid.into(),
            spawned_by_role: None,
            reply_to_role: None,
            scope: "default".into(),
            kind: Kind::Perennial,
            done_when: None,
        })
    }

    #[test]
    fn rotation_retires_the_old_row_and_binds_the_next_generation() {
        let conn = crate::ledger::open_test_db();
        let dir = tempfile::tempdir().unwrap();
        let roster = Roster::load(dir.path()).unwrap();
        let s = SqlLeases::new(&conn, &roster, "2026-01-31T12:00:00Z".into());
        bind(&s, "pm+x", "a").unwrap();
        assert!(bind(&s, "pm+x", "b").is_err(), "LSE-1");
        assert!(s.begin_rotation("pm+x", 2).is_err(), "stale generation");
        s.begin_rotation("pm+x", 1).unwrap();
        let n = s.finish_rotation("pm+x", "b").unwrap();
        assert_eq!((n.generation, n.holder_session_id.as_str()), (2, "b"));
        let states: Vec<LeaseState> = s.all().into_iter().map(|l| l.state).collect();
        assert_eq!(states, vec![LeaseState::Retired, LeaseState::Active]);
        assert!(s.set_vacant("pm+x", 2));
        assert!(
            !s.set_vacant("pm+x", 2),
            "only the first caller changes the row"
        );
        assert_eq!(crate::leases::active(&conn, "pm+x").unwrap(), None);
    }

    #[test]
    fn messages_open_for_a_role_and_ack() {
        let conn = crate::ledger::open_test_db();
        let m = SqlMessages {
            conn: &conn,
            now: "2026-01-31T12:00:00Z".into(),
        };
        let row = m.enqueue(Message {
            id: 0,
            kind: "report".into(),
            from_role: "worker+a".into(),
            to_role: "pm+x".into(),
            generation: 1,
            status: MsgStatus::Queued,
            payload_path: "/p.md".into(),
            scope: String::new(),
            report_state: Some("DONE".into()),
            origin: None,
        });
        assert_eq!(m.open_for("pm+x").len(), 1);
        assert!(m.has_report_from("worker+a", 1));
        m.ack(row.id);
        assert!(m.open_for("pm+x").is_empty());
        assert_eq!(m.get(row.id).unwrap().status, MsgStatus::Acked);
    }
}

//! Lifecycle's `LeaseStore` and `MessageStore` over the ledger tables `leases` and `messages`
//! (one store, `db.rs`). Each method is one statement or one `BEGIN IMMEDIATE` transaction.
use crate::error::Res;
use crate::ledger::db;
use crate::lifecycle::model::*;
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
}

const COLS: &str = "role_key, generation, state, holder_session_id, spawned_by_role, reply_to_role, scope, done_when";

fn state_of(s: &str) -> LeaseState {
    match s {
        "active" => LeaseState::Active,
        "rotating" => LeaseState::Rotating,
        "retired" => LeaseState::Retired,
        _ => LeaseState::Vacant,
    }
}

impl SqlLeases<'_> {
    fn query(&self, filter: &str, arg: &dyn rusqlite::ToSql) -> Vec<Lease> {
        let sql = format!("SELECT {COLS} FROM leases WHERE {filter}");
        let Ok(mut st) = self.conn.prepare(&sql) else {
            return vec![];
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
                done_when: r.get::<_, Option<String>>(7)?.or_else(|| {
                    self.roster
                        .roles
                        .get(crate::ledger::addr::role_type(&key))
                        .and_then(|role| role.done_when.clone())
                }),
            })
        });
        rows.map(|it| it.flatten().collect()).unwrap_or_default()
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
            Ok(new)
        })
    }

    fn abort_rotation(&self, role_key: &str) {
        if let Some(l) = self.current(role_key) {
            let _ = self.cas(role_key, l.generation, "rotating", "active");
        }
    }

    fn set_vacant(&self, role_key: &str, generation: u64) -> bool {
        self.cas(role_key, generation, "active", "vacant")
            .unwrap_or(false)
    }

    fn retire(&self, role_key: &str, generation: u64) -> Res<Lease> {
        if !self.cas(role_key, generation, "active", "retired")? {
            return refuse(
                "LSE-3",
                &format!("{role_key} generation {generation} is not active"),
                "rolekit archive --role <key>",
            );
        }
        Ok(self.current(role_key).expect("row exists"))
    }
}

pub struct SqlMessages<'a> {
    pub conn: &'a Connection,
    pub now: String,
}

const MCOLS: &str = "id, kind, from_role, COALESCE(to_role, ''), generation, status, COALESCE(payload_path, ''), origin";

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

impl MessageStore for SqlMessages<'_> {
    fn enqueue(&self, m: Message) -> Message {
        let scope: String = self
            .conn
            .query_row(
                "SELECT scope FROM leases WHERE role_key = ?1 ORDER BY generation DESC LIMIT 1",
                [&m.to_role],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_else(|| crate::wiring::SET_SCOPE.to_string());
        let status = match m.status {
            MsgStatus::Queued => "queued",
            MsgStatus::Delivered => "delivered",
            MsgStatus::Acked => "acked",
            MsgStatus::Closed => "closed",
        };
        let _ = self.conn.execute(
            "INSERT INTO messages (kind, from_role, to_role, scope, generation, origin, status, payload_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![m.kind, m.from_role, m.to_role, scope, m.generation as i64, m.origin, status, m.payload_path, self.now],
        );
        Message {
            id: self.conn.last_insert_rowid() as u64,
            ..m
        }
    }

    fn get(&self, id: u64) -> Option<Message> {
        self.query("id = ?1", &(id as i64)).pop()
    }

    fn open_for(&self, to_role: &str) -> Vec<Message> {
        self.query(
            "to_role = ?1 AND status IN ('queued','delivered') ORDER BY id",
            &to_role,
        )
    }

    fn mark_delivered(&self, id: u64) {
        self.set_status(id, "delivered");
    }

    fn ack(&self, id: u64) {
        self.set_status(id, "acked");
    }

    fn has_report_from(&self, from_role: &str) -> bool {
        !self
            .query("kind = 'report' AND from_role = ?1", &from_role)
            .is_empty()
    }
}

/// Turn health and context from the fake adapter's world file; any other session reads healthy.
pub struct Observation<'a> {
    pub home: &'a std::path::Path,
    pub runner: &'a dyn crate::runner::Runner,
}

impl crate::lifecycle::observe::Observer for Observation<'_> {
    fn observe(&self, session: &str) -> Res<crate::lifecycle::observe::Obs> {
        let live = self.runner.inspect(session)? == crate::runner::Agent::Live;
        let context_used =
            crate::runner::Fake::persisted(self.home).map_or(0, |f| f.context_used(session));
        Ok(crate::lifecycle::observe::Obs {
            context_used,
            can_take_turn: live,
        })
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

/// No note and no role state file source is wired yet.
pub struct NoInputs;

impl crate::lifecycle::observe::NoteSource for NoInputs {
    fn note(&self, _role_key: &str, _generation: u64) -> Option<String> {
        None
    }
}

impl crate::lifecycle::observe::RoleState for NoInputs {
    fn read(&self, _role_key: &str) -> Option<String> {
        None
    }
}

/// The lifecycle part of `rolekit tick` over the store of `home`.
pub fn tick(
    home: &std::path::Path,
    runner: &dyn crate::runner::Runner,
    now: &str,
) -> Res<Vec<String>> {
    let conn = crate::ledger::open(home)?;
    let roster = Roster::load(home)?;
    let leases = SqlLeases {
        conn: &conn,
        roster: &roster,
        now: now.to_string(),
    };
    let msgs = SqlMessages {
        conn: &conn,
        now: now.to_string(),
    };
    let d = crate::lifecycle::rotate::Deps {
        leases: &leases,
        msgs: &msgs,
        runner,
        obs: &Observation { home, runner },
        notes: &NoInputs,
        state: &NoInputs,
        done: &crate::lifecycle::observe::ShellDoneWhen,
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
    let leases = SqlLeases {
        conn: &conn,
        roster: &roster,
        now: now.clone(),
    };
    let msgs = SqlMessages { conn: &conn, now };
    let d = crate::lifecycle::rotate::Deps {
        leases: &leases,
        msgs: &msgs,
        runner,
        obs: &Observation { home, runner },
        notes: &NoInputs,
        state: &NoInputs,
        done: &crate::lifecycle::observe::ShellDoneWhen,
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
        let s = SqlLeases {
            conn: &conn,
            roster: &roster,
            now: "2026-01-31T12:00:00Z".into(),
        };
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
            origin: None,
        });
        assert_eq!(m.open_for("pm+x").len(), 1);
        assert!(m.has_report_from("worker+a"));
        m.ack(row.id);
        assert!(m.open_for("pm+x").is_empty());
        assert_eq!(m.get(row.id).unwrap().status, MsgStatus::Acked);
    }
}

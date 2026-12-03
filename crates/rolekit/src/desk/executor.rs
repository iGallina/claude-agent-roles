//! Owner Desk execution interfaces for scoped storage, admission and adapter integration.
pub mod advisor;
pub mod audit;
pub mod boundary;
pub mod chat;
pub mod shadow;
pub mod view;

use crate::error::{DRIFT, Fail, NONE, Res, USAGE, fail};
use crate::runner::{Fake, Runner};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::BTreeMap;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub fn migrate(db: &Connection) -> Res<()> {
    sql(db.execute_batch(include_str!("exec.sql")))
}

pub(super) fn sql<T>(result: rusqlite::Result<T>) -> Res<T> {
    result.map_err(|error| Fail {
        code: DRIFT,
        msg: format!("desk storage: {error}"),
    })
}

fn state_error(error: serde_json::Error) -> Fail {
    Fail {
        code: DRIFT,
        msg: format!("desk state: {error}"),
    }
}

fn encode_state(state: &impl serde::Serialize) -> Res<String> {
    serde_json::to_string(state).map_err(state_error)
}

fn decode_state<T: serde::de::DeserializeOwned>(state: &str) -> Res<T> {
    serde_json::from_str(state).map_err(state_error)
}

pub(super) fn transaction(db: &mut Connection) -> Res<Transaction<'_>> {
    sql(db.transaction_with_behavior(TransactionBehavior::Immediate))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gate {
    Enforced,
    Detected,
    Open,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Execution {
    Applied,
    Replay,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Override {
    Delivered,
    Recovery,
}

pub struct Request<'a> {
    pub scope: &'a str,
    pub key: &'a str,
    pub template: &'a str,
    pub idempotency_key: &'a str,
    pub source_revision: &'a str,
    pub policy_version: &'a str,
}

type Effect = fn(&Connection, &str) -> rusqlite::Result<()>;
type Verify = fn(&Connection, &str) -> rusqlite::Result<bool>;

/// Code registers transactional handlers. A desk proposal only carries the template ID.
pub struct Template {
    pub worst_case_cost: u32,
    pub apply: Effect,
    pub undo: Effect,
    pub verify_undo: Verify,
}

#[derive(Default)]
pub struct Registry(BTreeMap<String, Template>);

impl Registry {
    /// Register immutable, versioned template IDs so prior executions keep their original inverse.
    pub fn register(&mut self, id: &str, template: Template) -> Res<()> {
        if id.is_empty() || self.0.contains_key(id) {
            return fail(
                NONE,
                "desk action template ID is empty or already registered",
            );
        }
        self.0.insert(id.into(), template);
        Ok(())
    }
}

pub fn set_source(
    db: &Connection,
    scope: &str,
    key: &str,
    revision: &str,
    version: &str,
) -> Res<()> {
    sql(db.execute(
        "INSERT INTO desk_execution_source VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (scope, key) DO UPDATE SET revision=excluded.revision, version=excluded.version",
        params![scope, key, revision, version],
    ))?;
    Ok(())
}

pub fn execute(
    db: &mut Connection,
    registry: &Registry,
    gate: Gate,
    request: Request<'_>,
    cost_ceiling: u32,
) -> Res<Execution> {
    let Request {
        scope,
        key,
        template,
        idempotency_key,
        source_revision,
        policy_version,
    } = request;
    if gate != Gate::Enforced || idempotency_key.trim().is_empty() {
        return fail(
            NONE,
            "desk execution needs an enforced gate and an idempotency key",
        );
    }
    let Some(handler) = registry.0.get(template) else {
        return fail(NONE, "desk action template is unregistered");
    };
    let tx = transaction(db)?;
    let previous: Option<(String, String, String, String)> = sql(tx.query_row(
        "SELECT key, template, revision, version FROM desk_execution WHERE scope=?1 AND idempotency_key=?2",
        params![scope, idempotency_key],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional())?;
    if let Some((old_key, old_template, revision, version)) = previous {
        return if (
            old_key.as_str(),
            old_template.as_str(),
            revision.as_str(),
            version.as_str(),
        ) == (key, template, source_revision, policy_version)
        {
            Ok(Execution::Replay)
        } else {
            fail(NONE, "desk idempotency key was used by another execution")
        };
    }
    let current: bool = sql(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM desk_execution_source WHERE scope=?1 AND key=?2 AND revision=?3 AND version=?4)",
        params![scope, key, source_revision, policy_version],
        |row| row.get(0),
    ))?;
    if !current || is_frozen(&tx, scope, key)? {
        return fail(
            NONE,
            "desk source revision or policy version is stale, or the item is frozen",
        );
    }
    let reserved: i64 = sql(tx.query_row(
        "SELECT COALESCE(SUM(cost), 0) FROM desk_execution WHERE scope=?1 AND state!='undone'",
        [scope],
        |row| row.get(0),
    ))?;
    if reserved > i64::from(cost_ceiling) - i64::from(handler.worst_case_cost) {
        return fail(NONE, "desk execution exceeds the cost ceiling");
    }
    sql(tx.execute(
        "INSERT INTO desk_execution VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'applied')",
        params![
            scope,
            idempotency_key,
            key,
            template,
            source_revision,
            policy_version,
            handler.worst_case_cost
        ],
    ))?;
    sql((handler.apply)(&tx, key))?;
    sql(tx.commit())?;
    Ok(Execution::Applied)
}

pub fn add_dependency(db: &Connection, scope: &str, key: &str, dependent: &str) -> Res<()> {
    sql(db.execute(
        "INSERT OR IGNORE INTO desk_dependency VALUES (?1, ?2, ?3)",
        params![scope, key, dependent],
    ))?;
    Ok(())
}

pub fn is_frozen(db: &Connection, scope: &str, key: &str) -> Res<bool> {
    sql(db.query_row(
        "WITH RECURSIVE frozen(key) AS (
            SELECT key FROM desk_recovery WHERE scope=?1
            UNION
            SELECT d.dependent FROM desk_dependency d JOIN frozen f ON f.key=d.key WHERE d.scope=?1
         )
         SELECT EXISTS(SELECT 1 FROM frozen WHERE key=?2)",
        params![scope, key],
        |row| row.get(0),
    ))
}

pub fn override_answer(
    db: &mut Connection,
    registry: &Registry,
    scope: &str,
    idempotency_key: &str,
    answer: &str,
) -> Res<Override> {
    let mut tx = transaction(db)?;
    let Some((key, template, state)): Option<(String, String, String)> = sql(tx
        .query_row(
            "SELECT key, template, state FROM desk_execution WHERE scope=?1 AND idempotency_key=?2",
            params![scope, idempotency_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional())?
    else {
        return fail(NONE, "desk execution does not exist");
    };
    match state.as_str() {
        "recovery" => return Ok(Override::Recovery),
        "undone" => {
            chat::queue_answer(&tx, scope, &key, answer, true)?;
            return Ok(Override::Delivered);
        }
        _ => {}
    }
    let inverse_verified = {
        let savepoint = sql(tx.savepoint())?;
        let verified = registry.0.get(&template).is_some_and(|handler| {
            (handler.undo)(&savepoint, &key).and_then(|()| (handler.verify_undo)(&savepoint, &key))
                == Ok(true)
        });
        if verified {
            sql(savepoint.commit())?;
        } else {
            sql(savepoint.finish())?;
        }
        verified
    };
    if inverse_verified {
        chat::queue_answer(&tx, scope, &key, answer, true)?;
        change_state(&tx, scope, idempotency_key, "undone")?;
        sql(tx.commit())?;
        Ok(Override::Delivered)
    } else {
        sql(tx.execute(
            "INSERT OR IGNORE INTO desk_recovery VALUES (?1, ?2, ?3)",
            params![scope, key, idempotency_key],
        ))?;
        change_state(&tx, scope, idempotency_key, "recovery")?;
        sql(tx.commit())?;
        Ok(Override::Recovery)
    }
}

fn change_state(db: &Connection, scope: &str, id: &str, state: &str) -> Res<()> {
    sql(db.execute(
        "UPDATE desk_execution SET state=?3 WHERE scope=?1 AND idempotency_key=?2",
        params![scope, id, state],
    ))?;
    Ok(())
}
pub fn dispatch(command: &str, args: &[String], home: &Path) -> Option<Res<()>> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match (command, args.as_slice()) {
        ("doctor", []) => boundary::doctor_store(home).err().map(Err),
        ("drill", ["desk-flood", "--steps", "6-8"]) => Some(run_drill(home)),
        ("desk", [action @ ("view" | "audit-sample")]) => Some(scoped_command(home, action, None)),
        ("desk", [action @ ("view" | "audit-sample"), "--scope", scope]) => {
            Some(scoped_command(home, action, Some(scope)))
        }
        ("desk", ["view" | "audit-sample", ..]) => Some(fail(
            USAGE,
            "usage: rolekit desk <view|audit-sample> [--scope S]",
        )),
        _ => None,
    }
}

fn scoped_command(home: &Path, action: &str, scope: Option<&str>) -> Res<()> {
    let session = match std::env::var("ROLEKIT_SESSION") {
        Ok(session) => Some(session),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return fail(NONE, "desk reader needs an active lease"),
    };
    if action == "audit-sample" && session.is_some() {
        return fail(NONE, "desk audit-sample requires an operator");
    }
    let scope = boundary::reader_scope(home, session.as_deref(), scope)?;
    let store = boundary::ScopedStore::open(home, scope)?;
    let output = if action == "view" {
        serde_json::to_string_pretty(&store.render(10)?)
    } else {
        let mut db = store.connect()?;
        serde_json::to_string_pretty(&audit::sample_week(
            &mut db,
            store.scope(),
            crate::clock::now_secs()?,
            10,
        )?)
    };
    let output = output.map_err(|e| Fail {
        code: DRIFT,
        msg: format!("desk output: {e}"),
    })?;
    println!("{output}");
    Ok(())
}

fn run_drill(home: &Path) -> Res<()> {
    let root = tempfile::tempdir_in(home).map_err(|e| Fail {
        code: DRIFT,
        msg: format!("desk drill sandbox: {e}"),
    })?;
    let assert = |ok: bool, step: &str| {
        if ok {
            Ok(())
        } else {
            fail(DRIFT, format!("desk-flood failed during {step}"))
        }
    };

    let question = "Should the project pause?";
    let mut db = sql(Connection::open_in_memory())?;
    migrate(&db)?;
    let refused = chat::check_turn(chat::TurnEnd::QuestionOutsideDesk(question), |_| {
        fail(NONE, "question has no origin order")
    });
    assert(
        refused.is_err_and(|error| error.code == NONE),
        "chat refusal",
    )?;
    let outside = chat::check_turn(chat::TurnEnd::QuestionOutsideDesk(question), |question| {
        if question.is_empty() {
            return fail(NONE, "question is empty");
        }
        chat::add_waiter(&db, "scope", "DESK-1", "worker")?;
        Ok("DESK-1".into())
    })?;
    assert(outside.as_deref() == Some("DESK-1"), "chat conversion")?;
    chat::answer_in_session(&mut db, "scope", "DESK-1", "Pause")?;
    let answers = chat::pending_answers(&db, "scope", "worker")?;
    assert(answers.len() == 1, "waiter delivery")?;
    chat::acknowledge(&db, "scope", "worker", &answers[0])?;
    assert(
        chat::pending_answers(&db, "scope", "worker")?.is_empty(),
        "waiter replay",
    )?;
    let alarm = || {
        audit::observe_rate(
            &db,
            "scope",
            "worker",
            audit::Rate {
                escalated: 1,
                total: 8,
            },
            audit::Rate {
                escalated: 4,
                total: 8,
            },
            audit::DEFAULT_THRESHOLD_PERCENT,
        )
    };
    assert(alarm()?, "audit alarm")?;
    println!("ALARM worker under-escalation");
    assert(!alarm()?, "audit alarm replay")?;
    println!("desk-flood step 6 passed");

    let mut stores = Vec::new();
    for (scope, title) in [
        ("client-a", "Alpha fixture text"),
        ("client-b", "Beta fixture text"),
    ] {
        let store = boundary::ScopedStore::open(root.path(), boundary::Scope::new(scope)?)?;
        store.save_row(&view::Row {
            key: "DESK-1".into(),
            kind: view::Kind::Decision,
            title: title.into(),
            description: title.into(),
            latest_safe_answer_at: None,
            created_at: 0,
            est_minutes: None,
            owner_visible: true,
        })?;
        stores.push(store);
    }
    for (store, expected, excluded) in [
        (&stores[0], "Alpha fixture text", "Beta fixture text"),
        (&stores[1], "Beta fixture text", "Alpha fixture text"),
    ] {
        let view = store.render(10)?;
        assert(
            view.decisions.len() == 1 && view.decisions[0].title == expected,
            "scoped view",
        )?;
        let md = std::fs::read_to_string(store.markdown_path()).map_err(|e| Fail {
            code: DRIFT,
            msg: format!("desk drill Markdown: {e}"),
        })?;
        assert(
            md == view.markdown() && md.contains(expected) && !md.contains(excluded),
            "scoped Markdown",
        )?;
    }
    let lease_file = root.path().join("rolekit.db");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&lease_file)
        .map_err(|e| Fail {
            code: DRIFT,
            msg: format!("desk drill lease file: {e}"),
        })?;
    let leases = sql(Connection::open(&lease_file))?;
    sql(leases
        .execute_batch("CREATE TABLE leases (holder_session_id TEXT, scope TEXT, state TEXT)"))?;
    let reader_id = Fake::in_memory().spawn(&["scope=client-b".into()])?;
    sql(leases.execute(
        "INSERT INTO leases VALUES (?1, 'client-b', 'active')",
        [&reader_id],
    ))?;
    let reader_scope = boundary::reader_scope(root.path(), Some(&reader_id), None)?;
    let reader_store = boundary::ScopedStore::open(root.path(), reader_scope)?;
    assert(
        reader_store.render(10)?.decisions[0].title == "Beta fixture text",
        "lease-scoped view",
    )?;
    assert(
        boundary::reader_scope(root.path(), Some(&reader_id), Some("client-a")).is_err(),
        "cross-scope view refusal",
    )?;
    println!("desk-flood step 7 passed");

    for class in ["consecutive", "separated"] {
        let mut record = |item: &str, agrees| {
            advisor::record_item(&mut db, "scope", "project", class, item, agrees)
        };
        for index in 0..19 {
            let item = format!("item-{index}");
            assert(!record(&item, true)?, "advisor shadow at 19")?;
            assert(!record(&item, true)?, "advisor duplicate observation")?;
        }
        assert(record("item-19", true)?, "advisor promotion at 20")?;
        assert(record("override-1", false)?, "advisor single override")?;
        if class == "separated" {
            assert(record("item-20", true)?, "advisor separated override")?;
        }
        assert(!record("override-2", false)?, "advisor override demotion")?;
    }
    println!("desk-flood step 8 passed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Connection, Registry) {
        let db = Connection::open_in_memory().unwrap();
        migrate(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE effect (value INTEGER);
             INSERT INTO effect VALUES (0);",
        )
        .unwrap();
        set_source(&db, "scope", "item", "r1", "p1").unwrap();
        let mut registry = Registry::default();
        registry.register("adjust", template(false)).unwrap();
        registry.register("break", template(true)).unwrap();
        (db, registry)
    }

    fn template(broken: bool) -> Template {
        Template {
            worst_case_cost: 4,
            apply: |tx, _| {
                tx.execute("UPDATE effect SET value = 1", [])?;
                Ok(())
            },
            undo: if broken {
                |_, _| Ok(())
            } else {
                |tx, _| {
                    tx.execute("UPDATE effect SET value = 0", [])?;
                    Ok(())
                }
            },
            verify_undo: |tx, _| tx.query_row("SELECT value = 0 FROM effect", [], |r| r.get(0)),
        }
    }

    fn request(action: &str) -> Request<'_> {
        Request {
            scope: "scope",
            key: "item",
            template: action,
            idempotency_key: "request",
            source_revision: "r1",
            policy_version: "p1",
        }
    }

    #[test]
    fn template_only_with_idempotency() {
        let (mut db, registry) = fixture();
        assert_eq!(
            execute(&mut db, &registry, Gate::Enforced, request("unknown"), 9)
                .unwrap_err()
                .code,
            2
        );
        assert_eq!(
            execute(&mut db, &registry, Gate::Enforced, request("adjust"), 9).unwrap(),
            Execution::Applied
        );
        assert_eq!(
            execute(&mut db, &registry, Gate::Enforced, request("adjust"), 9).unwrap(),
            Execution::Replay
        );
        assert_eq!(
            execute(&mut db, &registry, Gate::Enforced, request("break"), 9)
                .unwrap_err()
                .code,
            2
        );
    }

    #[test]
    fn stale_revision_or_policy_refused() {
        let (mut db, registry) = fixture();
        for (revision, policy) in [("old", "p1"), ("r1", "old")] {
            let mut req = request("adjust");
            req.source_revision = revision;
            req.policy_version = policy;
            assert_eq!(
                execute(&mut db, &registry, Gate::Enforced, req, 9)
                    .unwrap_err()
                    .code,
                2
            );
        }
    }

    #[test]
    fn reserve_in_same_transaction() {
        let (mut db, mut registry) = fixture();
        let mut broken = template(false);
        broken.apply = |tx, _| {
            tx.execute("UPDATE effect SET value = 1", [])?;
            Err(rusqlite::Error::InvalidQuery)
        };
        registry.register("fail", broken).unwrap();
        assert!(execute(&mut db, &registry, Gate::Enforced, request("fail"), 9).is_err());
        let snapshot: (i64, i64) = db
            .query_row(
                "SELECT (SELECT count(*) FROM desk_execution), value FROM effect",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(snapshot, (0, 0));
        assert_eq!(
            execute(&mut db, &registry, Gate::Enforced, request("adjust"), 3)
                .unwrap_err()
                .code,
            2
        );
    }

    #[test]
    fn override_verifies_inverse_first() {
        let (mut db, registry) = fixture();
        execute(&mut db, &registry, Gate::Enforced, request("adjust"), 9).unwrap();
        super::chat::add_waiter(&db, "scope", "item", "worker").unwrap();
        assert_eq!(
            override_answer(&mut db, &registry, "scope", "request", "new answer").unwrap(),
            Override::Delivered
        );
        assert_eq!(
            super::chat::pending_answers(&db, "scope", "worker").unwrap()[0].body,
            "new answer"
        );
        let value: i64 = db
            .query_row("SELECT value FROM effect", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 0);
    }

    #[test]
    fn failed_inverse_freezes_and_opens_one() {
        let (mut db, registry) = fixture();
        execute(&mut db, &registry, Gate::Enforced, request("break"), 9).unwrap();
        add_dependency(&db, "scope", "item", "dependent").unwrap();
        for _ in 0..2 {
            assert_eq!(
                override_answer(&mut db, &registry, "scope", "request", "new answer").unwrap(),
                Override::Recovery
            );
        }
        let count: i64 = db
            .query_row("SELECT count(*) FROM desk_recovery", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert!(is_frozen(&db, "scope", "dependent").unwrap());
        assert!(
            super::chat::pending_answers(&db, "scope", "worker")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn disabled_without_enforced_gate() {
        let (mut db, registry) = fixture();
        for gate in [Gate::Detected, Gate::Open] {
            assert_eq!(
                execute(&mut db, &registry, gate, request("adjust"), 9)
                    .unwrap_err()
                    .code,
                2
            );
        }
    }
}

#[cfg(test)]
mod drill_tests {
    use super::*;

    #[test]
    fn desk_flood_steps_six_through_eight() {
        let home = tempfile::tempdir().unwrap();
        run_drill(home.path()).unwrap();
    }
}

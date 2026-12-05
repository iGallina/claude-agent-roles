use super::{sql, transaction};
use crate::error::{NONE, Res, fail};
use rusqlite::{Connection, OptionalExtension, params};

/// Turn metadata comes from the harness. Admission applies the standard Desk rules.
pub enum TurnEnd<'a> {
    Other,
    DeskQuestion,
    QuestionOutsideDesk(&'a str),
}

pub fn check_turn(
    turn: TurnEnd<'_>,
    mut admit: impl FnMut(&str) -> Res<String>,
) -> Res<Option<String>> {
    match turn {
        TurnEnd::QuestionOutsideDesk(question) => admit(question).map(Some),
        TurnEnd::Other | TurnEnd::DeskQuestion => Ok(None),
    }
}

/// DSK-31 (F-95): an answer body is client text. The store holds a pointer; the text lives in a
/// private file of the scope next to the store. An in-memory store has no home and keeps the text.
fn seal(db: &Connection, scope: &str, body: &str) -> Res<String> {
    use crate::desk_executor::boundary::{Scope, ScopedStore};
    match db.path().map(std::path::Path::new).and_then(|p| p.parent()) {
        Some(home) if !home.as_os_str().is_empty() => {
            ScopedStore::open(home, Scope::new(scope)?)?.put_text(&[body])
        }
        _ => Ok(body.to_string()),
    }
}

fn unseal(db: &Connection, scope: &str, stored: String) -> Res<String> {
    use crate::desk_executor::boundary::{Scope, ScopedStore};
    let Some(home) = db.path().map(std::path::Path::new).and_then(|p| p.parent()) else {
        return Ok(stored);
    };
    if home.as_os_str().is_empty() || !stored.starts_with("@payload:") {
        return Ok(stored);
    }
    let texts = ScopedStore::open(home, Scope::new(scope)?)?.get_text(&stored)?;
    Ok(texts.into_iter().next().unwrap_or_default())
}

/// Roles are durable waiter addresses. A holder rotation does not change this key.
pub fn add_waiter(db: &Connection, scope: &str, key: &str, role: &str) -> Res<()> {
    let changed = sql(db.execute(
        "INSERT OR IGNORE INTO desk_chat_waiter
         SELECT ?1, ?2, ?3 WHERE NOT EXISTS (SELECT 1 FROM desk_chat_answer WHERE scope=?1 AND key=?2)",
        params![scope, key, role],
    ))?;
    if changed == 0
        && !sql(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desk_chat_waiter WHERE scope=?1 AND key=?2 AND role=?3)",
            params![scope, key, role],
            |row| row.get::<_, bool>(0),
        ))?
    {
        return Err(super::refused(
            "DSK-27",
            "desk item already has an answer",
            "rolekit desk inbox",
        ));
    }
    Ok(())
}

/// A close reaches each waiter of the item once (DSK-27, DSK-38). Nothing happens when the item
/// already carries an answer, or when it has no waiter.
pub fn notify_waiters(
    db: &Connection,
    scope: &str,
    key: &str,
    waiters: &[String],
    body: &str,
) -> Res<()> {
    let answered: bool = sql(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM desk_chat_answer WHERE scope=?1 AND key=?2)",
        params![scope, key],
        |row| row.get(0),
    ))?;
    if answered || waiters.is_empty() {
        return Ok(());
    }
    for role in waiters {
        add_waiter(db, scope, key, role)?;
    }
    queue_answer(db, scope, key, body, false)
}

pub fn answer_in_session(db: &mut Connection, scope: &str, key: &str, body: &str) -> Res<()> {
    let tx = transaction(db)?;
    queue_answer(&tx, scope, key, body, false)?;
    sql(tx.commit())
}

/// Bind the owner choice to the item and its waiters in the same commit.
pub fn answer_choice(
    db: &mut Connection,
    scope: &str,
    key: &str,
    choice: usize,
    now: i64,
) -> Res<()> {
    let tx = transaction(db)?;
    // DSK-24 (F-94): a frozen item takes no answer until its recovery item is answered.
    if super::is_frozen(&tx, scope, key)? {
        return fail(
            NONE,
            format!(
                "DSK-24: {key} is frozen by a failed inverse; valid command: rolekit desk answer --key {} --choice 0",
                super::recovery_for(&tx, scope, key)?
            ),
        );
    }
    let core = core_item(&tx, scope, key)?;
    if let Some(item) = &core {
        if choice >= item["options"].as_array().map_or(0, Vec::len) {
            return Err(super::refused(
                "DSK-27",
                "Desk answer does not name an item option",
                &format!(
                    "rolekit desk answer --key {key} --choice <0..{}>",
                    item["options"]
                        .as_array()
                        .map_or(0, Vec::len)
                        .saturating_sub(1)
                ),
            ));
        }
        add_core_waiters(&tx, scope, key, item)?;
    }
    let body = choice.to_string();
    let waiters = core
        .as_ref()
        .is_some_and(|i| i["waiters"].as_array().is_some_and(|w| !w.is_empty()));
    if waiters || core.is_none() {
        queue_answer(&tx, scope, key, &body, false)?;
    }
    if core.is_some() {
        close_core_item(&tx, scope, key, &body, true, now)?;
    }
    super::end_recovery(&tx, scope, key)?;
    sql(tx.commit())
}

fn core_item(db: &Connection, scope: &str, key: &str) -> Res<Option<serde_json::Value>> {
    if !super::has_core_store(db)? {
        return Ok(None);
    }
    let item: Option<String> = sql(db
        .query_row(
            "SELECT data FROM desk_items WHERE scope=?1 AND key=?2",
            params![scope, key],
            |row| row.get(0),
        )
        .optional())?;
    item.as_deref().map(super::decode_state).transpose()
}

fn add_core_waiters(db: &Connection, scope: &str, key: &str, item: &serde_json::Value) -> Res<()> {
    let open = matches!(
        item["state"].as_str(),
        Some("admitted" | "advisor_review" | "owner_queue" | "decided" | "awaiting_receipt")
    );
    if !open {
        let answered: bool = sql(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desk_chat_answer WHERE scope=?1 AND key=?2)",
            params![scope, key],
            |row| row.get(0),
        ))?;
        return if answered {
            Ok(())
        } else {
            Err(super::refused(
                "DSK-27",
                "Desk item is closed",
                "rolekit desk list --all",
            ))
        };
    }
    for role in item["waiters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        add_waiter(db, scope, key, role)?;
    }
    Ok(())
}

fn close_core_item(
    db: &Connection,
    scope: &str,
    key: &str,
    body: &str,
    owner: bool,
    now: i64,
) -> Res<()> {
    sql(db.execute(
        "UPDATE desk_items SET state='Closed', data=json_set(data,
           '$.state','closed','$.outcome',?3,'$.closed_by_owner',json(?4),
           '$.closed_at',?5,'$.updated_at',?5)
         WHERE scope=?1 AND key=?2 AND lower(state)!='closed'",
        params![scope, key, body, if owner { "true" } else { "false" }, now],
    ))?;
    Ok(())
}

pub fn queue_answer(
    db: &Connection,
    scope: &str,
    key: &str,
    body: &str,
    owner_override: bool,
) -> Res<()> {
    let revision = i64::from(owner_override);
    let body = seal(db, scope, body)?;
    let body = body.as_str();
    let recorded: Option<String> = sql(db
        .query_row(
            "SELECT body FROM desk_chat_answer WHERE scope=?1 AND key=?2 AND revision=?3",
            params![scope, key, revision],
            |row| row.get(0),
        )
        .optional())?;
    match recorded.as_deref() {
        Some(previous) if previous == body => return Ok(()),
        Some(_) => {
            return Err(super::refused(
                "DSK-27",
                "desk item already has a different answer",
                "rolekit desk inbox",
            ));
        }
        None => {}
    }
    if !owner_override
        && !sql(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desk_chat_waiter WHERE scope=?1 AND key=?2)
                AND NOT EXISTS(SELECT 1 FROM desk_chat_answer WHERE scope=?1 AND key=?2)",
            params![scope, key],
            |row| row.get::<_, bool>(0),
        ))?
    {
        return Err(super::refused(
            "DSK-27",
            "desk item has no open question with a waiter",
            "rolekit desk list",
        ));
    }
    sql(db.execute(
        "INSERT INTO desk_chat_answer VALUES (?1, ?2, ?3, ?4)",
        params![scope, key, revision, body],
    ))?;
    sql(db.execute(
        "INSERT INTO desk_chat_inbox (scope, key, revision, role)
         SELECT scope, key, ?3, role FROM desk_chat_waiter WHERE scope=?1 AND key=?2",
        params![scope, key, revision],
    ))?;
    envelopes(db, scope, key, revision, body)
}

/// DSK-27 (F-102): one ledger `answer` envelope for each waiter role. The ledger delivers it to
/// the current holder of the role, also after a rotation; the idempotency key keeps it to one.
fn envelopes(db: &Connection, scope: &str, key: &str, revision: i64, body: &str) -> Res<()> {
    let ledger: bool = sql(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='messages')",
        [],
        |row| row.get(0),
    ))?;
    if !ledger {
        return Ok(());
    }
    let mut query = sql(
        db.prepare("SELECT role FROM desk_chat_waiter WHERE scope=?1 AND key=?2 ORDER BY role")
    )?;
    let roles: Vec<String> =
        sql(sql(query.query_map(params![scope, key], |row| row.get(0)))?.collect())?;
    let at = crate::clock::rfc3339(crate::clock::now_secs()?);
    let origin =
        serde_json::json!({"desk_key": key, "revision": revision, "answer": body}).to_string();
    // KEY-4: the answer comes from the owner-facing role of the roster, not from `operator`.
    // The roster file, else the built-in preset (F-102): never a role the roster does not declare.
    let owner = db
        .path()
        .map(std::path::Path::new)
        .and_then(|p| p.parent())
        .and_then(|home| crate::state::Roster::load(home).ok())
        .and_then(|r| r.desk.and_then(|d| d.owner_role))
        .unwrap_or_else(|| "cos".to_string());
    for role in roles
        .iter()
        .filter(|r| *r != "operator" && crate::ledger::addr::is_role_key(r))
    {
        sql(db.execute(
            "INSERT OR IGNORE INTO messages (idempotency_key, kind, from_role, to_role, scope, generation,
                                             origin, status, created_at)
             VALUES (?1, 'answer', ?6, ?2, ?3, 0, ?4, 'queued', ?5)",
            params![format!("desk-answer:{scope}:{key}:{revision}:{role}"), role, scope, origin, at, owner],
        ))?;
    }
    Ok(())
}

#[derive(PartialEq, Eq, Debug, serde::Serialize)]
pub struct Answer {
    pub key: String,
    pub revision: i64,
    pub body: String,
}

/// The broker delivers with the tuple (scope, role, key, revision) as its dedupe key.
/// Pending rows survive rotation and retry until the broker records the receipt.
pub fn pending_answers(db: &Connection, scope: &str, role: &str) -> Res<Vec<Answer>> {
    let mut query = sql(db.prepare(
        "SELECT i.key, i.revision, a.body FROM desk_chat_inbox i
         JOIN desk_chat_answer a USING (scope, key, revision)
         WHERE i.scope=?1 AND i.role=?2 AND i.taken=0 ORDER BY i.key, i.revision",
    ))?;
    let rows = sql(query.query_map(params![scope, role], |row| {
        Ok(Answer {
            key: row.get(0)?,
            revision: row.get(1)?,
            body: row.get(2)?,
        })
    }))?;
    let mut answers: Vec<Answer> = sql(rows.collect())?;
    for a in &mut answers {
        a.body = unseal(db, scope, std::mem::take(&mut a.body))?;
    }
    Ok(answers)
}

pub fn acknowledge(db: &Connection, scope: &str, role: &str, answer: &Answer) -> Res<()> {
    sql(db.execute(
        "UPDATE desk_chat_inbox SET taken=1 WHERE scope=?1 AND role=?2 AND key=?3 AND revision=?4",
        params![scope, role, answer.key, answer.revision],
    ))?;
    Ok(())
}

/// Close only when the recorded source is resolved. The closure and notifications share a commit.
pub fn close_if_moot(db: &mut Connection, scope: &str, key: &str, now: i64) -> Res<()> {
    let tx = transaction(db)?;
    let resolved = sql(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM desk_jobs WHERE scope=?1 AND key=?2 AND resolved=1)",
        params![scope, key],
        |row| row.get::<_, bool>(0),
    ))?;
    if !resolved {
        return Err(super::refused(
            "DSK-38",
            "Desk source is still unresolved",
            "rolekit desk resolve --key KEY",
        ));
    }
    let core = core_item(&tx, scope, key)?;
    if let Some(item) = &core {
        add_core_waiters(&tx, scope, key, item)?;
    }
    queue_answer(&tx, scope, key, "moot", false)?;
    if core.is_some() {
        close_core_item(&tx, scope, key, "moot", false, now)?;
    }
    sql(tx.execute(
        "UPDATE desk_view_row SET owner_visible=0 WHERE scope=?1 AND key=?2",
        params![scope, key],
    ))?;
    sql(tx.commit())
}

#[cfg(test)]
mod desk {
    use super::*;

    #[test]
    fn session_answer_reaches_each_waiter_once() {
        let mut db = Connection::open_in_memory().unwrap();
        super::super::migrate(&db).unwrap();
        for role in ["worker-a", "worker-b", "worker-a"] {
            add_waiter(&db, "scope", "item", role).unwrap();
        }
        answer_in_session(&mut db, "scope", "item", "approved").unwrap();
        answer_in_session(&mut db, "scope", "item", "approved").unwrap();
        assert!(answer_in_session(&mut db, "scope", "item", "different").is_err());
        for role in ["worker-a", "worker-b"] {
            let answers = pending_answers(&db, "scope", role).unwrap();
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0].body, "approved");
            assert_eq!(pending_answers(&db, "scope", role).unwrap(), answers);
            acknowledge(&db, "scope", role, &answers[0]).unwrap();
            assert!(pending_answers(&db, "scope", role).unwrap().is_empty());
        }
    }
}

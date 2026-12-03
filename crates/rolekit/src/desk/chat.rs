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
        return fail(NONE, "desk item already has an answer");
    }
    Ok(())
}

pub fn answer_in_session(db: &mut Connection, scope: &str, key: &str, body: &str) -> Res<()> {
    let tx = transaction(db)?;
    queue_answer(&tx, scope, key, body, false)?;
    sql(tx.commit())
}

pub(super) fn queue_answer(
    db: &Connection,
    scope: &str,
    key: &str,
    body: &str,
    owner_override: bool,
) -> Res<()> {
    let revision = i64::from(owner_override);
    let recorded: Option<String> = sql(db
        .query_row(
            "SELECT body FROM desk_chat_answer WHERE scope=?1 AND key=?2 AND revision=?3",
            params![scope, key, revision],
            |row| row.get(0),
        )
        .optional())?;
    match recorded.as_deref() {
        Some(previous) if previous == body => return Ok(()),
        Some(_) => return fail(NONE, "desk item already has a different answer"),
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
        return fail(NONE, "desk item has no open question with a waiter");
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
    Ok(())
}

#[derive(PartialEq, Eq, Debug)]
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
    sql(rows.collect())
}

pub fn acknowledge(db: &Connection, scope: &str, role: &str, answer: &Answer) -> Res<()> {
    sql(db.execute(
        "UPDATE desk_chat_inbox SET taken=1 WHERE scope=?1 AND role=?2 AND key=?3 AND revision=?4",
        params![scope, role, answer.key, answer.revision],
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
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

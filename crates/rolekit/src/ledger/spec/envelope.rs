//! Envelope (R1 step 1): `task`, the new kinds and the `verdict` field of a `report`.
use super::*;
use crate::ledger::caller::Caller;
use crate::ledger::verbs::{self, NewMsg};

const NEW_KINDS: [&str; 5] = ["blocked", "decision", "error", "urgent", "notification"];

#[test]
fn new_kinds_and_task_round_trip() {
    let w = World::new();
    for k in NEW_KINDS {
        let m = verbs::enqueue(
            &w.l(),
            NewMsg {
                kind: k,
                from_role: "worker+a",
                to_role: Some("pm+x"),
                scope: SCOPE,
                generation: 1,
                status: "queued",
                task: Some("task-7"),
                ..NewMsg::default()
            },
        )
        .unwrap();
        let back = verbs::get(&w.l(), m.id).unwrap().unwrap();
        assert_eq!(back.kind, k);
        assert_eq!(back.task.as_deref(), Some("task-7"));
        assert_eq!(back.verdict, None);
    }
}

#[test]
fn rows_without_the_new_fields_read_as_before() {
    let w = World::new();
    let m = verbs::enqueue(
        &w.l(),
        NewMsg {
            kind: "alarm",
            from_role: "worker+a",
            to_role: Some("pm+x"),
            scope: SCOPE,
            generation: 1,
            status: "queued",
            ..NewMsg::default()
        },
    )
    .unwrap();
    let back = verbs::get(&w.l(), m.id).unwrap().unwrap();
    assert_eq!((back.task, back.verdict), (None, None));
}

#[test]
fn report_carries_a_verdict_and_a_task() {
    let w = World::new();
    w.bind("pm+x", None, None, SCOPE);
    let (_, kid) = w.bind("worker+a", Some("pm+x"), Some("pm+x"), SCOPE);
    let m = verbs::report_with(
        &w.l(),
        &Caller::Session(kid),
        "DONE",
        None,
        None,
        Some("task-7"),
        Some("APPROVE"),
    )
    .unwrap();
    assert_eq!(m.task.as_deref(), Some("task-7"));
    assert_eq!(m.verdict.as_deref(), Some("APPROVE"));
}

/// A store made by the v0.1 schema (old kind list, no new columns) opens, keeps its rows and takes
/// the new kinds.
#[test]
fn an_old_store_is_widened_and_keeps_its_rows() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    conn.execute_batch(include_str!("../ledger.sql")).unwrap();
    conn.execute(
        "INSERT INTO messages (kind, from_role, to_role, scope, generation, status, created_at, report_state)
         VALUES ('report','worker+a','pm+x','s',1,'queued','2026-01-31T12:00:00Z','DONE')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message_records (message_id, record, role_key, generation, scope, at)
         VALUES (1,'delivery','pm+x',1,'s','2026-01-31T12:00:00Z')",
        [],
    )
    .unwrap();
    crate::ledger::widen_envelope(&conn).unwrap();
    let (kind, task, verdict): (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT kind, task, verdict FROM messages WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((kind.as_str(), task, verdict), ("report", None, None));
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM message_records", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
    conn.execute(
        "INSERT INTO messages (kind, from_role, scope, generation, status, created_at, task)
         VALUES ('blocked','worker+a','s',1,'queued','2026-01-31T12:00:00Z','t')",
        [],
    )
    .unwrap();
    // The ids keep counting from the old rows.
    let id: i64 = conn
        .query_row("SELECT MAX(id) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(id, 2);
    assert!(
        conn.execute(
            "INSERT INTO messages (kind, from_role, scope, generation, status, created_at)
             VALUES ('nonsense','a','s',1,'queued','x')",
            [],
        )
        .is_err()
    );
}

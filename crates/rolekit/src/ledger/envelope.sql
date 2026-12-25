-- rolekit:fk-off
-- Migration fragment "ledger-envelope" (rolekit v0.2.0): `task` and `verdict` columns, and the kinds
-- blocked, decision, error, urgent, notification. SQLite cannot widen a CHECK in place, so the table
-- is rebuilt; every row, id and the id counter stay. The runner turns foreign keys off around this
-- fragment and runs `foreign_key_check` after it (the SQLite way to rebuild a table).
CREATE TABLE messages_v2 (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    idempotency_key  TEXT UNIQUE,
    kind             TEXT NOT NULL CHECK (kind IN ('report','ask','answer','escalate','delegate','stopped-no-report','alarm','blocked','decision','error','urgent','notification')),
    from_role        TEXT NOT NULL,
    to_role          TEXT,
    reply_to_role    TEXT,
    spawned_by_role  TEXT,
    scope            TEXT NOT NULL CHECK (scope <> ''),
    generation       INTEGER NOT NULL,
    origin           TEXT,
    door             TEXT CHECK (door IS NULL OR door IN ('two-way','one-way')),
    decided          TEXT,
    status           TEXT NOT NULL CHECK (status IN ('queued','delivered','acked','closed','pending_approval','approved','sending','sent','uncertain')),
    payload_path     TEXT,
    due_at           TEXT,
    created_at       TEXT NOT NULL,
    parent_id        INTEGER,
    report_state     TEXT,
    held_alarm_at    TEXT,
    overdue_alarm_at TEXT,
    task             TEXT,
    verdict          TEXT
);
INSERT INTO messages_v2 (id, idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role, scope, generation,
                         origin, door, decided, status, payload_path, due_at, created_at, parent_id, report_state,
                         held_alarm_at, overdue_alarm_at)
SELECT id, idempotency_key, kind, from_role, to_role, reply_to_role, spawned_by_role, scope, generation,
       origin, door, decided, status, payload_path, due_at, created_at, parent_id, report_state,
       held_alarm_at, overdue_alarm_at FROM messages;
DROP TABLE messages;
ALTER TABLE messages_v2 RENAME TO messages;
CREATE INDEX IF NOT EXISTS messages_to_status ON messages(to_role, status);
CREATE INDEX IF NOT EXISTS messages_task ON messages(task) WHERE task IS NOT NULL;

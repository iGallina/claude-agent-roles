-- Migration fragment "ledger" (Phase 2): leases and messages. One session id column only: leases.holder_session_id.
CREATE TABLE IF NOT EXISTS leases (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    role_key          TEXT NOT NULL,
    generation        INTEGER NOT NULL,
    state             TEXT NOT NULL CHECK (state IN ('vacant','active','rotating','retired')),
    holder_session_id TEXT,
    spawned_by_role   TEXT,
    reply_to_role     TEXT,
    scope             TEXT NOT NULL CHECK (scope <> ''),
    updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
-- LSE-1: at most one active lease for each role key.
CREATE UNIQUE INDEX IF NOT EXISTS leases_one_active ON leases(role_key) WHERE state = 'active';
CREATE UNIQUE INDEX IF NOT EXISTS leases_key_generation ON leases(role_key, generation);

CREATE TABLE IF NOT EXISTS messages (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    idempotency_key  TEXT UNIQUE,
    kind             TEXT NOT NULL CHECK (kind IN ('report','ask','answer','escalate','delegate','stopped-no-report','alarm')),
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
    overdue_alarm_at TEXT
);
CREATE INDEX IF NOT EXISTS messages_to_status ON messages(to_role, status);

-- MSG-1: delivery, receipt and outcome are three records. No session id here (STO-5).
CREATE TABLE IF NOT EXISTS message_records (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id INTEGER NOT NULL REFERENCES messages(id),
    record     TEXT NOT NULL CHECK (record IN ('delivery','receipt','outcome')),
    role_key   TEXT NOT NULL,
    generation INTEGER NOT NULL,
    scope      TEXT NOT NULL CHECK (scope <> ''),
    at         TEXT NOT NULL,
    UNIQUE (message_id, record)
);

-- Phase 4 migration fragment: pools table and companion SPEC tables for standalone execution.
-- Every table except roster enforces non-empty scope (STO-2).

CREATE TABLE IF NOT EXISTS pools (
    name           TEXT PRIMARY KEY,
    provider       TEXT NOT NULL CHECK(length(trim(provider)) > 0),
    account        TEXT NOT NULL DEFAULT '',
    scope          TEXT NOT NULL CHECK(length(trim(scope)) > 0),
    allowed_scopes TEXT NOT NULL, -- JSON array of scope strings
    closed_until   TEXT,          -- nullable UTC RFC 3339
    wip_limit      INTEGER NOT NULL CHECK(wip_limit >= 0),
    active_wip     INTEGER NOT NULL DEFAULT 0 CHECK(active_wip >= 0),
    updated_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS leases (
    role_key          TEXT NOT NULL,
    generation        INTEGER NOT NULL,
    state             TEXT NOT NULL CHECK(state IN ('vacant', 'active', 'rotating', 'retired')),
    holder_session_id TEXT,
    spawned_by_role   TEXT NOT NULL,
    reply_to_role     TEXT NOT NULL,
    scope             TEXT NOT NULL CHECK(length(trim(scope)) > 0),
    PRIMARY KEY (role_key, generation)
);

CREATE UNIQUE INDEX IF NOT EXISTS leases_one_active_per_role
    ON leases(role_key) WHERE state = 'active';

CREATE TABLE IF NOT EXISTS messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    idempotency_key TEXT UNIQUE,
    kind            TEXT NOT NULL CHECK(kind IN (
                        'report', 'ask', 'answer', 'escalate', 'delegate',
                        'stopped-no-report', 'alarm'
                    )),
    from_role       TEXT NOT NULL,
    to_role         TEXT,
    reply_to_role   TEXT,
    spawned_by_role TEXT,
    scope           TEXT NOT NULL CHECK(length(trim(scope)) > 0),
    generation      INTEGER NOT NULL,
    origin          TEXT,
    door            TEXT CHECK(door IS NULL OR door IN ('two-way', 'one-way')),
    decided         TEXT,
    status          TEXT NOT NULL CHECK(status IN (
                        'queued', 'delivered', 'acked', 'closed',
                        'pending_approval', 'approved', 'sending', 'sent', 'uncertain'
                    )),
    payload_path    TEXT NOT NULL,
    due_at          TEXT,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    scope      TEXT NOT NULL CHECK(length(trim(scope)) > 0),
    kind       TEXT NOT NULL,
    actor      TEXT NOT NULL,
    detail     TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TRIGGER IF NOT EXISTS events_no_update
BEFORE UPDATE ON events
BEGIN
    SELECT RAISE(ABORT, 'STO-3: events table is append-only');
END;

CREATE TRIGGER IF NOT EXISTS events_no_delete
BEFORE DELETE ON events
BEGIN
    SELECT RAISE(ABORT, 'STO-3: events table is append-only');
END;

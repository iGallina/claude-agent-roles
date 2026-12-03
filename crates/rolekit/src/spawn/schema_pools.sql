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

-- leases and messages: the ledger fragment; events: the monitor fragment (one schema, db.rs).

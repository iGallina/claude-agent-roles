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

-- The pool each role key was spawned on. Work in progress of a pool is the number of its keys that
-- still hold an active or rotating lease, so an archive or a retire frees the slot with no caller (SPN-6).
CREATE TABLE IF NOT EXISTS pool_leases (
    role_key TEXT PRIMARY KEY,
    pool     TEXT NOT NULL REFERENCES pools(name),
    scope    TEXT NOT NULL CHECK(length(trim(scope)) > 0)
);

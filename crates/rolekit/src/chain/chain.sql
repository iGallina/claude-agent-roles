-- Migration fragment "chain" (rolekit v0.2.0, R2): one row per chain and one row per step, each step
-- with a deadline. Idempotent; never edits the table of another area.
CREATE TABLE IF NOT EXISTS chains (
    id            TEXT PRIMARY KEY,
    owner         TEXT NOT NULL,
    scope         TEXT NOT NULL CHECK (scope <> ''),
    spec_json     TEXT NOT NULL,
    fix_rounds    INTEGER NOT NULL DEFAULT 0,
    approved_head TEXT,
    moved_at      INTEGER NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('open','done','woken','cancelled')),
    created_at    TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chain_steps (
    chain       TEXT NOT NULL REFERENCES chains(id),
    seq         INTEGER NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('worker','reviewer','final','fix')),
    role_key    TEXT NOT NULL,
    session     TEXT NOT NULL,
    deadline_at INTEGER NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('pending','opening','open','closed')),
    result      TEXT,
    PRIMARY KEY (chain, seq)
);

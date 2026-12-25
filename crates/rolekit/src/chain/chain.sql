-- Migration fragment "chain" (rolekit v0.2.0, R2): one row per chain and one row per step, each step
-- with a deadline. Idempotent; never edits the table of another area.
CREATE TABLE IF NOT EXISTS chains (
    id           TEXT PRIMARY KEY,
    owner        TEXT NOT NULL,
    scope        TEXT NOT NULL CHECK (scope <> ''),
    repo         TEXT NOT NULL,
    branch       TEXT NOT NULL,
    verdict_path TEXT NOT NULL,
    brief_path   TEXT NOT NULL,
    step_secs    INTEGER NOT NULL CHECK (step_secs > 0),
    fix_rounds   INTEGER NOT NULL DEFAULT 0,
    state        TEXT NOT NULL CHECK (state IN ('open','done','woken')),
    created_at   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chain_steps (
    chain       TEXT NOT NULL REFERENCES chains(id),
    seq         INTEGER NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('worker','reviewer','fix')),
    round       INTEGER NOT NULL DEFAULT 0,
    role_key    TEXT NOT NULL,
    session     TEXT NOT NULL,
    deadline_at INTEGER NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('open','closed')),
    result      TEXT,
    PRIMARY KEY (chain, seq)
);

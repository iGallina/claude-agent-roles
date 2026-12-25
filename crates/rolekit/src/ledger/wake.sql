-- Migration fragment "wake" (rolekit v0.2.0): what the ledger knows of a holder's turn (A4).
CREATE TABLE IF NOT EXISTS agent_state (
    role_key TEXT PRIMARY KEY,
    state    TEXT NOT NULL CHECK (state IN ('running','tool','idle','closed')),
    since    TEXT NOT NULL
);

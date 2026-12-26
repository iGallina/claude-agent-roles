-- Migration fragment "wake" (rolekit v0.2.0): what the ledger knows of a holder's turn (A4).
-- The state is of one holder: `generation` is the lease generation that was active when it was
-- written (0 with no lease). `since` is the start of the idle or busy stretch.
CREATE TABLE IF NOT EXISTS agent_state (
    role_key      TEXT PRIMARY KEY,
    state         TEXT NOT NULL CHECK (state IN ('running','tool','idle','closed')),
    since         TEXT NOT NULL,
    generation    INTEGER NOT NULL DEFAULT 0,
    hold_alarm_at TEXT
);

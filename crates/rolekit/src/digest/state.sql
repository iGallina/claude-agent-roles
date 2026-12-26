-- Migration fragment "digest" (rolekit v0.2.0, R3): the state of the digest rules as one JSON row.
-- It holds ids, times and flags only; message text stays in the payload files (STO-4).
CREATE TABLE IF NOT EXISTS digest_state (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    json          TEXT NOT NULL,
    corrupt_alarm INTEGER NOT NULL DEFAULT 0
);

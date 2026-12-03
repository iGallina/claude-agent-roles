-- Migration fragment "door-origin" (Phase 2): the door rule of each ask, owner approvals bound to a
-- payload hash (ORG-3), and the operator marks of the `unknown` rule (DOOR-6). Rows hold hashes and
-- ids, never payload text (STO-4).
CREATE TABLE IF NOT EXISTS door_asks (
    ask_id         INTEGER PRIMARY KEY REFERENCES messages(id),
    rule           TEXT NOT NULL,
    topic          TEXT,
    payload_sha256 TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS approvals (
    ask_id          INTEGER PRIMARY KEY REFERENCES messages(id),
    message_id      INTEGER NOT NULL REFERENCES messages(id),
    payload_sha256  TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    created_at      TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS door_marks (
    ask_id    INTEGER PRIMARY KEY REFERENCES messages(id),
    marked_at TEXT NOT NULL
);

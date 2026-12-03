-- Outward receipt metadata. Payload content stays in the scope-owned file.
CREATE TABLE IF NOT EXISTS outward_receipts (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    scope            TEXT NOT NULL CHECK (scope <> ''),
    channel          TEXT NOT NULL,
    source_revision  TEXT NOT NULL,
    payload_hash     TEXT NOT NULL,
    payload_path     TEXT NOT NULL,
    status           TEXT NOT NULL CHECK (status IN ('pending_approval','approved','sending','sent','uncertain')),
    readback         TEXT,
    alarmed           INTEGER NOT NULL DEFAULT 0 CHECK (alarmed IN (0,1)),
    approval_origin  TEXT,
    approved_hash    TEXT,
    sending_at       TEXT,
    created_at       TEXT NOT NULL
);

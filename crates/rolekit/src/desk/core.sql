-- Phase 5 desk core: `desk_items` (SPEC Section 4) and the hand-recorded counter marks (DSK-14).
CREATE TABLE IF NOT EXISTS desk_items (
    key TEXT PRIMARY KEY,
    scope TEXT NOT NULL CHECK (scope <> ''),
    dedupe_key TEXT NOT NULL,
    state TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS desk_items_dedupe ON desk_items (dedupe_key);
CREATE TABLE IF NOT EXISTS desk_marks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL CHECK (scope <> ''),
    kind TEXT NOT NULL CHECK (kind IN ('defect', 'miss')),
    reason TEXT NOT NULL,
    at INTEGER NOT NULL
);

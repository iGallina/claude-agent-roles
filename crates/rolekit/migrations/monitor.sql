-- Phase 1: monitors and events (SPEC Sections 4 and 10). Idempotent.
CREATE TABLE IF NOT EXISTS monitors (
  name TEXT PRIMARY KEY,
  scope TEXT NOT NULL CHECK (scope <> ''),
  interval_secs INTEGER NOT NULL CHECK (interval_secs > 0),
  late_after INTEGER NOT NULL CHECK (late_after > 0),
  state TEXT NOT NULL CHECK (state IN ('ok','late','failing','needs-hands')),
  last_ok_at TEXT,
  last_beat_at TEXT,
  last_beat_kind TEXT CHECK (last_beat_kind IS NULL OR last_beat_kind IN ('ok','fail','needs-hands')),
  last_count INTEGER,
  last_proof TEXT,
  episode_id INTEGER,
  repeat_count INTEGER NOT NULL DEFAULT 0,
  runbook_step TEXT,
  canary_required INTEGER NOT NULL DEFAULT 0 CHECK (canary_required IN (0,1)),
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope TEXT NOT NULL CHECK (scope <> ''),
  kind TEXT NOT NULL,
  subject TEXT NOT NULL,
  detail_json TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS events_no_update BEFORE UPDATE ON events
BEGIN SELECT RAISE(ABORT, 'STO-3: events are append-only'); END;
CREATE TRIGGER IF NOT EXISTS events_no_delete BEFORE DELETE ON events
BEGIN SELECT RAISE(ABORT, 'STO-3: events are append-only'); END;
CREATE TRIGGER IF NOT EXISTS events_no_replace BEFORE INSERT ON events
WHEN NEW.id IS NOT NULL AND EXISTS (SELECT 1 FROM events WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'STO-3: events are append-only'); END;

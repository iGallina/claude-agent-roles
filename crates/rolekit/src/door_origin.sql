-- Migration fragment "door-origin" (Phase 2): the door rule of each ask, owner approvals bound to a
-- payload hash (ORG-3), and the operator marks of the `unknown` rule (DOOR-6). Rows hold hashes and
-- ids, never payload text (STO-4). Every table enforces non-empty scope (STO-2, F-06a).
CREATE TABLE IF NOT EXISTS door_asks (
    ask_id         INTEGER PRIMARY KEY REFERENCES messages(id),
    scope          TEXT NOT NULL DEFAULT '__from_msg__' CHECK (scope <> ''),
    rule           TEXT NOT NULL,
    topic          TEXT,
    payload_sha256 TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS door_asks_fill_scope
AFTER INSERT ON door_asks
WHEN NEW.scope = '__from_msg__'
BEGIN
    UPDATE door_asks
    SET scope = (SELECT scope FROM messages WHERE id = NEW.ask_id)
    WHERE ask_id = NEW.ask_id;
END;

CREATE TABLE IF NOT EXISTS approvals (
    ask_id          INTEGER PRIMARY KEY REFERENCES messages(id),
    scope           TEXT NOT NULL DEFAULT '__from_msg__' CHECK (scope <> ''),
    message_id      INTEGER NOT NULL REFERENCES messages(id),
    payload_sha256  TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    created_at      TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS approvals_fill_scope
AFTER INSERT ON approvals
WHEN NEW.scope = '__from_msg__'
BEGIN
    UPDATE approvals
    SET scope = (SELECT scope FROM messages WHERE id = NEW.ask_id)
    WHERE ask_id = NEW.ask_id;
END;

CREATE TABLE IF NOT EXISTS door_marks (
    ask_id    INTEGER PRIMARY KEY REFERENCES messages(id),
    scope     TEXT NOT NULL DEFAULT '__from_msg__' CHECK (scope <> ''),
    marked_at TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS door_marks_fill_scope
AFTER INSERT ON door_marks
WHEN NEW.scope = '__from_msg__'
BEGIN
    UPDATE door_marks
    SET scope = (SELECT scope FROM messages WHERE id = NEW.ask_id)
    WHERE ask_id = NEW.ask_id;
END;

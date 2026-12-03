CREATE TABLE IF NOT EXISTS desk_execution_source (
    scope TEXT NOT NULL, key TEXT NOT NULL, revision TEXT NOT NULL, version TEXT NOT NULL,
    PRIMARY KEY (scope, key)
);
CREATE TABLE IF NOT EXISTS desk_execution (
    scope TEXT NOT NULL, idempotency_key TEXT NOT NULL, key TEXT NOT NULL,
    template TEXT NOT NULL, revision TEXT NOT NULL, version TEXT NOT NULL,
    cost INTEGER NOT NULL CHECK(cost >= 0),
    state TEXT NOT NULL CHECK(state IN ('applied', 'undone', 'recovery')),
    PRIMARY KEY (scope, idempotency_key)
);
CREATE TABLE IF NOT EXISTS desk_dependency (
    scope TEXT NOT NULL, key TEXT NOT NULL, dependent TEXT NOT NULL,
    PRIMARY KEY (scope, key, dependent)
);
CREATE TABLE IF NOT EXISTS desk_recovery (
    scope TEXT NOT NULL, key TEXT NOT NULL, idempotency_key TEXT NOT NULL,
    PRIMARY KEY (scope, key)
);
CREATE TABLE IF NOT EXISTS desk_chat_waiter (
    scope TEXT NOT NULL, key TEXT NOT NULL, role TEXT NOT NULL,
    PRIMARY KEY (scope, key, role)
);
CREATE TABLE IF NOT EXISTS desk_chat_answer (
    scope TEXT NOT NULL, key TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY (scope, key, revision)
);
CREATE TABLE IF NOT EXISTS desk_chat_inbox (
    scope TEXT NOT NULL, key TEXT NOT NULL, revision INTEGER NOT NULL, role TEXT NOT NULL,
    taken INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (scope, key, revision, role)
);
CREATE TABLE IF NOT EXISTS desk_audit_event (
    scope TEXT NOT NULL, id INTEGER NOT NULL, role TEXT NOT NULL, kind TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY (scope, id)
);
CREATE TABLE IF NOT EXISTS desk_audit_week (
    scope TEXT NOT NULL, week INTEGER NOT NULL,
    PRIMARY KEY (scope, week)
);
CREATE TABLE IF NOT EXISTS desk_audit_sample (
    scope TEXT NOT NULL, week INTEGER NOT NULL, id INTEGER NOT NULL,
    PRIMARY KEY (scope, week, id)
);
CREATE TABLE IF NOT EXISTS desk_audit_alarm (
    scope TEXT NOT NULL, role TEXT NOT NULL,
    PRIMARY KEY (scope, role)
);
CREATE TABLE IF NOT EXISTS desk_view_row (
    scope TEXT NOT NULL, key TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
    description TEXT NOT NULL, latest_safe_answer_at INTEGER, created_at INTEGER NOT NULL,
    est_minutes INTEGER, owner_visible INTEGER NOT NULL,
    PRIMARY KEY (scope, key)
);
CREATE TABLE IF NOT EXISTS desk_advisor_slice (
    scope TEXT NOT NULL, project TEXT NOT NULL, decision_class TEXT NOT NULL, state TEXT NOT NULL,
    PRIMARY KEY (scope, project, decision_class)
);
CREATE TABLE IF NOT EXISTS desk_advisor_observation (
    scope TEXT NOT NULL, project TEXT NOT NULL, decision_class TEXT NOT NULL, item_key TEXT NOT NULL,
    PRIMARY KEY (scope, project, decision_class, item_key)
);
CREATE TABLE IF NOT EXISTS desk_shadow_list (
    scope TEXT NOT NULL, name TEXT NOT NULL, state TEXT NOT NULL,
    PRIMARY KEY (scope, name)
);
CREATE TABLE IF NOT EXISTS desk_view_batch (
    scope TEXT NOT NULL, local_day INTEGER NOT NULL, batch INTEGER NOT NULL,
    PRIMARY KEY (scope, local_day, batch)
);

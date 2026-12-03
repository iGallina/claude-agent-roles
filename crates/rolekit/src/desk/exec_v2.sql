CREATE TABLE IF NOT EXISTS desk_jobs (
    scope TEXT NOT NULL, key TEXT NOT NULL,
    project TEXT NOT NULL, decision_class TEXT NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0, 1)),
    resolved INTEGER NOT NULL DEFAULT 0 CHECK(resolved IN (0, 1)),
    PRIMARY KEY (scope, key)
);

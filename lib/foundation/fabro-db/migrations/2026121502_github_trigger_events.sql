-- GitHub events seen for team projects: the dedupe key of each delivery or
-- polled comment, and what it led to. Rows older than 7 days are pruned; the
-- newest row per project is its "last delivery".
CREATE TABLE github_trigger_events (
    event_key      TEXT PRIMARY KEY,
    project_id     TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    received_at_ms INTEGER NOT NULL,
    event          TEXT NOT NULL,
    outcome        TEXT NOT NULL CHECK (outcome IN ('received', 'started', 'ignored', 'refused')),
    detail         TEXT
);

CREATE INDEX github_trigger_events_by_project
    ON github_trigger_events(project_id, received_at_ms DESC);

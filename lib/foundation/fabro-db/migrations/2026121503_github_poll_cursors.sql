-- Where a server that polls GitHub (instead of receiving webhooks) left off
-- for each project: one row per stream ("comments" or "events"), with the
-- ETag of the last answer and the RFC 3339 time polled from.
CREATE TABLE github_poll_cursors (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    stream     TEXT NOT NULL CHECK (stream IN ('comments', 'events')),
    etag       TEXT,
    since      TEXT,
    PRIMARY KEY (project_id, stream)
);

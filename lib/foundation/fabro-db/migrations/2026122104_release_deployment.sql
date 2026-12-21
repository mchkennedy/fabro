-- Where releases are deployed, promotion between tracks, rollbacks, and what
-- a project's Slack channel was told about its releases.

-- The GitHub environment the track deploys to.
ALTER TABLE release_tracks ADD COLUMN deploy_target TEXT;

-- The tag of the release of another track that this one was cut from. Part of
-- what a cut pins, so it is set only with the other columns of a cut. A tag
-- and not an id: a release made outside Fabro has no record.
ALTER TABLE releases ADD COLUMN promoted_from TEXT;

-- The runs that rolled a release back, or tried to. A release is named by its
-- tag, as in `release_changes`, so that one without a record can be rolled
-- back and a deleted record leaves the history alone.
CREATE TABLE release_rollbacks (
    run_id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    from_tag TEXT NOT NULL,
    from_sha TEXT NOT NULL,
    to_tag TEXT NOT NULL,
    to_sha TEXT NOT NULL,
    -- The track's deploy target when the rollback was started.
    deploy_target TEXT,
    started_by TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    CHECK (from_tag <> to_tag)
) WITHOUT ROWID;

CREATE INDEX release_rollbacks_by_release
ON release_rollbacks(project_id, from_tag, created_at_ms);

-- What was sent about releases, so that nothing is sent twice. A row is
-- written before its message is sent, and taken back when Slack refused it.
CREATE TABLE release_notifications (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    -- What it was about: a tag, a run or a deployment.
    subject TEXT NOT NULL,
    sent_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, event, subject)
) WITHOUT ROWID;

-- Since when a project's channel is told about an event. What happened before
-- is not news.
CREATE TABLE release_notification_starts (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    since_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, event)
) WITHOUT ROWID;

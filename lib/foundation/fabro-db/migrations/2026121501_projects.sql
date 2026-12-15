-- A project is one GitHub repository a team tracks on this server. Runs are
-- not linked by a column: a run belongs to a project when its summary's
-- repository is the project's (matched case-insensitively at query time), so
-- the projector stays the only writer of `runs`.
CREATE TABLE projects (
    id TEXT PRIMARY KEY NOT NULL,
    revision TEXT NOT NULL,
    name TEXT NOT NULL,
    repository TEXT NOT NULL UNIQUE,
    default_branch TEXT NOT NULL,
    environment_id TEXT NOT NULL,
    settings_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK (length(id) BETWEEN 1 AND 63),
    CHECK (substr(id, 1, 1) GLOB '[a-z0-9]'),
    CHECK (id NOT GLOB '*[^a-z0-9-]*'),
    CHECK (length(revision) = 64),
    CHECK (revision NOT GLOB '*[^0-9a-f]*'),
    CHECK (length(trim(name)) > 0),
    CHECK (repository = lower(repository)),
    CHECK (length(repository) BETWEEN 3 AND 140),
    CHECK (length(default_branch) BETWEEN 1 AND 255),
    CHECK (length(trim(environment_id)) > 0)
);

CREATE INDEX runs_by_lower_repository_name ON runs(lower(repository_name));

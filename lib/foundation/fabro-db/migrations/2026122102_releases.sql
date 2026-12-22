-- Releases of a project. The record holds what people decided; whether a
-- release is out is a fact on GitHub, read when it is asked for, so no status
-- is stored. A release's run is linked here and not on `runs`, which only the
-- Petri projector writes.

-- A track is a line of releases with its own tags: `{tag_prefix}{version}`,
-- or `{tag_prefix}{version}-{suffix}.{n}` with a suffix. An empty suffix is
-- a track whose tags have none, so at most one track in a project has none.
CREATE TABLE release_tracks (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    revision TEXT NOT NULL,
    name TEXT NOT NULL,
    is_default INTEGER NOT NULL,
    tag_prefix TEXT NOT NULL,
    suffix TEXT NOT NULL,
    version_scheme TEXT NOT NULL,
    branch TEXT,
    workflow TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, id),
    UNIQUE (project_id, suffix),
    CHECK (length(id) BETWEEN 1 AND 63),
    CHECK (substr(id, 1, 1) GLOB '[a-z0-9]'),
    CHECK (id NOT GLOB '*[^a-z0-9-]*'),
    CHECK (length(revision) = 64),
    CHECK (revision NOT GLOB '*[^0-9a-f]*'),
    CHECK (length(trim(name)) > 0),
    CHECK (is_default IN (0, 1)),
    CHECK (suffix NOT GLOB '*[^a-z]*'),
    CHECK (version_scheme IN ('semver', 'calver')),
    CHECK (branch IS NULL OR length(branch) BETWEEN 1 AND 255),
    CHECK (length(workflow) BETWEEN 1 AND 100)
);

CREATE UNIQUE INDEX release_tracks_one_default
ON release_tracks(project_id) WHERE is_default = 1;

-- `run_id`, `tag_name`, `base_tag` and `head_sha` are what a cut pinned.
-- Before the cut the tag follows from the track and the version.
CREATE TABLE releases (
    id TEXT PRIMARY KEY NOT NULL,
    revision TEXT NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    name TEXT,
    version TEXT NOT NULL,
    tag_name TEXT,
    target_date TEXT,
    base_tag TEXT,
    head_sha TEXT,
    run_id TEXT,
    cancelled_at_ms INTEGER,
    created_by TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY (project_id, track_id)
        REFERENCES release_tracks(project_id, id) ON DELETE CASCADE,
    UNIQUE (project_id, track_id, version),
    CHECK (length(revision) = 64),
    CHECK (revision NOT GLOB '*[^0-9a-f]*'),
    CHECK (name IS NULL OR length(trim(name)) > 0),
    CHECK (length(version) > 0),
    CHECK (target_date IS NULL OR target_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    CHECK (head_sha IS NULL OR length(head_sha) = 40),
    CHECK ((run_id IS NULL) = (head_sha IS NULL)),
    CHECK ((run_id IS NULL) = (tag_name IS NULL)),
    CHECK (run_id IS NOT NULL OR base_tag IS NULL),
    CHECK (json_valid(created_by))
);

-- The changes in a published release, worked out when its tag is first read.
-- Keyed by tag, since a release made outside Fabro has no record. The row
-- names the two commits it was worked out between: it is used while the tag
-- and the release before it are still at those commits.
CREATE TABLE release_changes (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    tag_name TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    base_sha TEXT,
    change_count INTEGER NOT NULL,
    truncated INTEGER NOT NULL,
    changes_json TEXT NOT NULL,
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, tag_name),
    CHECK (change_count >= 0),
    CHECK (truncated IN (0, 1)),
    CHECK (json_valid(changes_json))
);

-- Finds the runs behind a list of pull requests in one query.
CREATE INDEX runs_by_pull_request ON runs(
    lower(json_extract(summary_json, '$.pull_request.owner')),
    lower(json_extract(summary_json, '$.pull_request.repo')),
    json_extract(summary_json, '$.pull_request.number')
) WHERE json_extract(summary_json, '$.pull_request.number') IS NOT NULL;

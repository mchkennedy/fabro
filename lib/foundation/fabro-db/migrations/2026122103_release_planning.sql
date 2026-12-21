-- Planning releases: planned items, the runs that deliver them, and when a
-- track cuts.

-- `cadence` is a cron expression in UTC that dates the next planned release.
-- `cut` says who cuts a release on its date: the server, or a person.
ALTER TABLE release_tracks ADD COLUMN cadence TEXT;
ALTER TABLE release_tracks ADD COLUMN cut TEXT NOT NULL DEFAULT 'automatic'
    CHECK (cut IN ('automatic', 'ask'));
ALTER TABLE release_tracks ADD COLUMN promotes_from TEXT;

-- The last time the server tried to cut the release on its date and was
-- refused. Cleared by a cut and by a new date or version.
ALTER TABLE releases ADD COLUMN cut_refused_at_ms INTEGER;
ALTER TABLE releases ADD COLUMN cut_refusal_code TEXT;
ALTER TABLE releases ADD COLUMN cut_refusal TEXT;
-- When the server did what follows from the release being published: moved
-- what it does not have and planned the next one.
ALTER TABLE releases ADD COLUMN settled_at_ms INTEGER;

CREATE INDEX releases_by_target_date ON releases(target_date)
WHERE target_date IS NOT NULL AND run_id IS NULL;

-- The items of the `fabro` planning provider. Only that provider reads this
-- table: every other part of Fabro asks the project's provider.
CREATE TABLE release_items (
    key TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    release_id TEXT REFERENCES releases(id) ON DELETE SET NULL,
    position INTEGER NOT NULL,
    title TEXT NOT NULL,
    slug TEXT,
    issue_number INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE (project_id, slug),
    CHECK (position >= 0),
    CHECK (length(trim(title)) > 0),
    CHECK (slug IS NULL OR length(slug) BETWEEN 1 AND 100),
    CHECK (issue_number IS NULL OR issue_number > 0)
);

CREATE INDEX release_items_by_release
ON release_items(project_id, release_id, position);

-- The runs of a planned item, for every provider, so an item is named by its
-- provider and its key. A run is not a foreign key: it can be deleted.
-- `detached` keeps a run that has the item's slug from being matched to it.
CREATE TABLE planned_item_runs (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    item_key TEXT NOT NULL,
    run_id TEXT NOT NULL,
    link TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, provider, item_key, run_id),
    CHECK (link IN ('started', 'attached', 'detached'))
) WITHOUT ROWID;

-- Where an item that a release does not have goes when it is published.
-- Before that a row is a person's choice, and an item without one goes to
-- the next planned release. After it, the rows say what was moved.
CREATE TABLE release_carry_overs (
    release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    item_key TEXT NOT NULL,
    -- NULL is unscheduled.
    to_release_id TEXT REFERENCES releases(id) ON DELETE SET NULL,
    chosen INTEGER NOT NULL,
    moved_at_ms INTEGER,
    PRIMARY KEY (release_id, provider, item_key),
    CHECK (chosen IN (0, 1)),
    CHECK (chosen = 1 OR moved_at_ms IS NOT NULL)
) WITHOUT ROWID;

-- Finds the runs that were started with an item's slug, wherever they were
-- started from. A run's inputs are in the record of its creation.
CREATE INDEX platform_records_by_slug_input
ON platform_records(json_extract(record_json, '$.spec.settings.run.inputs.slug'))
WHERE kind = 'run.created';

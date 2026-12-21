-- Releases cut from an integration branch, and how they land on the default
-- branch.

-- The integration branch a release was cut from, part of what a cut pins.
-- Null for the default branch, as every release cut before this was.
ALTER TABLE releases ADD COLUMN cut_branch TEXT
    CHECK (cut_branch IS NULL OR length(cut_branch) BETWEEN 1 AND 255);

-- The pull request Fabro opened to land such a release on the default branch.
ALTER TABLE releases ADD COLUMN landing_number INTEGER
    CHECK (landing_number IS NULL OR landing_number > 0);
ALTER TABLE releases ADD COLUMN landing_url TEXT;

-- When the release had landed and the integration branch was level again,
-- and how it was brought level: `fast_forward`, `merge_back` or `none`.
ALTER TABLE releases ADD COLUMN landed_at_ms INTEGER;
ALTER TABLE releases ADD COLUMN landed_level TEXT
    CHECK (landed_level IS NULL OR landed_level IN ('fast_forward', 'merge_back', 'none'));

-- The releases whose landing is still followed.
CREATE INDEX releases_landing
ON releases(project_id) WHERE cut_branch IS NOT NULL AND landed_at_ms IS NULL;

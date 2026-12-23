-- Settings for a Boat environment: a saved snapshot to start from, the
-- repository's bootstrap script, and a machine size by name. Every existing
-- environment has none of them.

ALTER TABLE environments ADD COLUMN image_snapshot TEXT
    CHECK (image_snapshot IS NULL OR length(image_snapshot) > 0);

-- A bootstrap is stored whole or not at all: `enabled` is null when the
-- environment leaves it to the provider's default.
ALTER TABLE environments ADD COLUMN image_bootstrap_enabled INTEGER
    CHECK (image_bootstrap_enabled IS NULL OR image_bootstrap_enabled IN (0, 1));
ALTER TABLE environments ADD COLUMN image_bootstrap_path TEXT;
ALTER TABLE environments ADD COLUMN image_bootstrap_timeout TEXT;

ALTER TABLE environments ADD COLUMN resources_size TEXT
    CHECK (resources_size IS NULL OR length(resources_size) > 0);

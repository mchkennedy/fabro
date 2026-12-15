-- Non-secret integration settings changed from the web UI: one row per
-- integration ("slack"). When a row is absent, settings.toml applies.
CREATE TABLE integration_settings (
    integration   TEXT PRIMARY KEY,
    settings_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

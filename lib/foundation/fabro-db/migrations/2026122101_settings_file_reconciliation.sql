-- Tracks configuration items reconciled from `settings.toml` into SQLite-backed
-- stores. Comparing the current `settings.toml` section fingerprint against
-- `fingerprint` distinguishes an administrator changing `settings.toml` from a
-- user customizing an item in the web UI while `settings.toml` stayed unchanged.
-- `managed_revision` records the store revision last written by reconciliation
-- so stale file-managed rows can be removed when dropped from `settings.toml`
-- without deleting rows the user customized in the web UI.
CREATE TABLE settings_file_reconciliation (
    scope TEXT PRIMARY KEY NOT NULL,
    target_id TEXT,
    fingerprint TEXT NOT NULL,
    managed_revision TEXT,
    reconciled_at_ms INTEGER NOT NULL
);

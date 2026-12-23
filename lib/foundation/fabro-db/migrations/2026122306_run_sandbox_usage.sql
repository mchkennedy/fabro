-- What each of a run's sandboxes used, as its provider bills it. The server
-- reads it from the provider while the sandbox lives and once more after it
-- stops, then marks the row settled; a provider may forget a deleted sandbox
-- (Boat after 30 days), so this copy is what the run's usage shows. Rows are
-- deleted with the run.
CREATE TABLE run_sandbox_usage (
    run_id            TEXT NOT NULL,
    sandbox_id        TEXT NOT NULL,
    provider          TEXT NOT NULL,
    size              TEXT,
    billed_seconds    INTEGER NOT NULL CHECK (billed_seconds >= 0),
    machine_seconds   INTEGER CHECK (machine_seconds IS NULL OR machine_seconds >= 0),
    cost_usd_micros   INTEGER CHECK (cost_usd_micros IS NULL OR cost_usd_micros >= 0),
    peak_cpu          REAL,
    peak_memory_bytes INTEGER,
    oom_kills         INTEGER,
    running           INTEGER NOT NULL CHECK (running IN (0, 1)),
    captured_at_ms    INTEGER NOT NULL,
    settled           INTEGER NOT NULL DEFAULT 0 CHECK (settled IN (0, 1)),
    PRIMARY KEY (run_id, sandbox_id)
);

CREATE INDEX run_sandbox_usage_unsettled ON run_sandbox_usage(run_id) WHERE settled = 0;

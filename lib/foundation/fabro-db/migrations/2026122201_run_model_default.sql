-- The server's default model for runs, chosen in Settings -> Models. One row
-- at most. It is laid over `[run.model]` of `settings.toml`, and cleared when
-- the model the file names changes. `provider` and `model` are canonical
-- catalog ids.
CREATE TABLE run_model_default (
    singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
    provider TEXT NOT NULL CHECK (length(provider) > 0),
    model TEXT NOT NULL CHECK (length(model) > 0),
    updated_at_ms INTEGER NOT NULL
);

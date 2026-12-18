-- Server-managed ACP agent definitions, referenced from run settings as
-- `[run.agent.acp] id`. `revision` hashes the definition; `detected_json`
-- (what the agent offered when its options were last detected) is not part
-- of it.
CREATE TABLE acp_agents (
    id TEXT PRIMARY KEY NOT NULL,
    revision TEXT NOT NULL,
    display_name TEXT NOT NULL,
    description TEXT,
    command_json TEXT NOT NULL,
    env_json TEXT NOT NULL,
    model TEXT,
    reasoning_effort TEXT,
    read_only_mode TEXT,
    detected_json TEXT,
    CHECK (length(id) BETWEEN 1 AND 63),
    CHECK (substr(id, 1, 1) GLOB '[a-z0-9]'),
    CHECK (id NOT GLOB '*[^a-z0-9-]*'),
    CHECK (length(revision) = 64),
    CHECK (revision NOT GLOB '*[^0-9a-f]*'),
    CHECK (length(trim(display_name)) > 0),
    CHECK (
        json_valid(command_json)
        AND json_type(command_json) = 'array'
        AND json_array_length(command_json) > 0
        AND json_type(command_json, '$[0]') = 'text'
        AND length(trim(json_extract(command_json, '$[0]'))) > 0
    ),
    CHECK (json_valid(env_json) AND json_type(env_json) = 'object'),
    CHECK (model IS NULL OR length(trim(model)) > 0),
    CHECK (reasoning_effort IS NULL OR length(trim(reasoning_effort)) > 0),
    CHECK (read_only_mode IS NULL OR length(trim(read_only_mode)) > 0),
    CHECK (
        detected_json IS NULL
        OR (json_valid(detected_json) AND json_type(detected_json) = 'object')
    )
);

-- The default run agent set from the web UI: at most one row. When the row
-- is absent, `[run.agent]` in settings.toml applies.
CREATE TABLE run_agent_default (
    singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
    backend TEXT NOT NULL CHECK (backend IN ('api', 'acp')),
    acp_agent_id TEXT REFERENCES acp_agents (id) ON DELETE RESTRICT,
    updated_at_ms INTEGER NOT NULL,
    CHECK (backend = 'api' OR acp_agent_id IS NOT NULL)
);

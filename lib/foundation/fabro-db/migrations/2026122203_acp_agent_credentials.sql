-- An ACP agent's credential slots: the names of the environment variables
-- that carry its account credential, which each user fills with their own
-- value, and whether the agent needs an account at all.
ALTER TABLE acp_agents
    ADD COLUMN credential_env_json TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(credential_env_json) AND json_type(credential_env_json) = 'array');
ALTER TABLE acp_agents
    ADD COLUMN credentials TEXT NOT NULL DEFAULT 'per_user'
    CHECK (credentials IN ('per_user', 'none'));

-- Each user's own values for an ACP agent's credential slots. A value is
-- read only for its owner: there is no query here that lists values across
-- users. Stored as server secrets are, in this database. Removing a slot from
-- an agent keeps the values, which stop being used; deleting the agent
-- deletes them.
CREATE TABLE user_acp_credentials (
    identity_issuer TEXT NOT NULL,
    identity_subject TEXT NOT NULL,
    acp_agent_id TEXT NOT NULL REFERENCES acp_agents (id) ON DELETE CASCADE,
    env_name TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (identity_issuer, identity_subject, acp_agent_id, env_name),
    CHECK (length(env_name) > 0),
    CHECK (length(value) > 0)
);

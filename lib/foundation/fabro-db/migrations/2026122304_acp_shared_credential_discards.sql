-- The ACP agents whose shared account credential the upgrade to per-user
-- credentials discarded, on a server with GitHub sign-in where nothing says
-- whose account it was. Settings -> ACP agents shows a banner for them to a
-- viewer who has not connected their own. No value is kept here.
CREATE TABLE acp_shared_credential_discards (
    acp_agent_id TEXT PRIMARY KEY NOT NULL REFERENCES acp_agents (id) ON DELETE CASCADE,
    discarded_at_ms INTEGER NOT NULL
);

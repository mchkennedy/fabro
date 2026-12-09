-- The ACP agent session behind an Ask Fabro session on the ACP backend: the
-- `sessionId` the agent returned from `session/new`, keyed by the Ask Fabro
-- session id. A later process offers it back through `session/load`; the
-- conversation itself lives with the agent, not here.
CREATE TABLE run_session_acp_sessions (
    session_id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL,
    acp_session_id TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX run_session_acp_sessions_by_run
ON run_session_acp_sessions(run_id);

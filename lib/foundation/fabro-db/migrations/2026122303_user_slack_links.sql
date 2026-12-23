-- A Slack user linked to a Fabro user, so a run started from Slack acts for
-- them. Made from Fabro's side: `@fabro link` answers the sender alone with a
-- one-time link, and confirming it while signed in writes the row.
CREATE TABLE user_slack_links (
    team_id TEXT NOT NULL,
    slack_user_id TEXT NOT NULL,
    slack_user_name TEXT,
    identity_issuer TEXT NOT NULL,
    identity_subject TEXT NOT NULL,
    login TEXT NOT NULL,
    linked_at_ms INTEGER NOT NULL,
    PRIMARY KEY (team_id, slack_user_id)
);
CREATE INDEX user_slack_links_identity
    ON user_slack_links (identity_issuer, identity_subject);

-- The one-time links `@fabro link` hands out, by the SHA-256 of the token so
-- a database read does not hand out a working link. Good for ten minutes and
-- used once.
CREATE TABLE slack_link_requests (
    token_sha256 TEXT PRIMARY KEY,
    team_id TEXT NOT NULL,
    slack_user_id TEXT NOT NULL,
    slack_user_name TEXT,
    expires_at_ms INTEGER NOT NULL
);

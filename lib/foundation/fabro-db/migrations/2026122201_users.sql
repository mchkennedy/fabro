-- The users of a server: one row per identity, written the first time it
-- signs in, through the browser or the CLI. `is_admin` is one of the three
-- ways to be an admin (the dev token and `[server.auth] admins` are the
-- others, and are not rows). The first GitHub user to sign in while no row
-- is an admin and `admins` names nobody becomes one.
CREATE TABLE users (
    identity_issuer TEXT NOT NULL,
    identity_subject TEXT NOT NULL,
    login TEXT NOT NULL,
    is_admin INTEGER NOT NULL DEFAULT 0 CHECK (is_admin IN (0, 1)),
    first_seen_at_ms INTEGER NOT NULL,
    PRIMARY KEY (identity_issuer, identity_subject),
    CHECK (length(identity_issuer) > 0),
    CHECK (length(identity_subject) > 0)
);

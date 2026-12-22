-- The user a project's GitHub-started runs act for when the sender is not a
-- Fabro user (a bot, an outside contributor). Taken by a user for
-- themselves; cleared by them, by an admin, or when someone else edits the
-- project's GitHub trigger settings. Not part of the project's revision.
ALTER TABLE projects ADD COLUMN run_as_issuer TEXT;
ALTER TABLE projects ADD COLUMN run_as_subject TEXT;
ALTER TABLE projects ADD COLUMN run_as_login TEXT;

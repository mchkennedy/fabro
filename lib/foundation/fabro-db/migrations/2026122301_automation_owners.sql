-- The user an automation's scheduled runs act for: its ACP stages use this
-- user's own credentials. Not part of the automation's revisioned content,
-- as `last_error` is not. Nullable: an automation with no owner runs its ACP
-- stages on the API agent. The three columns are set and cleared together.
ALTER TABLE automations ADD COLUMN owner_issuer TEXT;
ALTER TABLE automations ADD COLUMN owner_subject TEXT;
ALTER TABLE automations ADD COLUMN owner_login TEXT;

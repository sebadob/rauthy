DELETE FROM sessions;

ALTER TABLE sessions DROP COLUMN is_mfa;

ALTER TABLE sessions ADD COLUMN acr INTEGER NOT NULL DEFAULT 0;

ALTER TABLE auth_providers DROP COLUMN mfa_claim_path;

ALTER TABLE auth_providers DROP COLUMN mfa_claim_value;

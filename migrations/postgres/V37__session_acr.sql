DELETE FROM sessions;

ALTER TABLE sessions DROP COLUMN is_mfa;

ALTER TABLE sessions ADD COLUMN acr INTEGER NOT NULL DEFAULT 0;

CREATE INDEX sessions_user_id_index
    ON sessions (user_id);

CREATE INDEX sessions_state_exp_index
    ON sessions (state, exp);

ALTER TABLE auth_providers DROP COLUMN mfa_claim_path;

ALTER TABLE auth_providers DROP COLUMN mfa_claim_value;

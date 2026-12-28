CREATE TABLE user_federations
(
    user_id          TEXT    NOT NULL
        CONSTRAINT user_federations_users_id_fk
            REFERENCES users
            ON UPDATE CASCADE ON DELETE CASCADE,
    auth_provider_id TEXT    NOT NULL
        CONSTRAINT user_federations_auth_providers_id_fk
            REFERENCES auth_providers
            ON UPDATE CASCADE ON DELETE CASCADE,
    federation_uid   TEXT    NOT NULL,
    created_at       INTEGER NOT NULL,
    CONSTRAINT user_federations_pk
        PRIMARY KEY (user_id, auth_provider_id),
    CONSTRAINT user_federations_federation_key
        UNIQUE (auth_provider_id, federation_uid)
) STRICT;

INSERT INTO user_federations (user_id, auth_provider_id, federation_uid, created_at)
SELECT id, auth_provider_id, federation_uid, created_at
FROM users
WHERE auth_provider_id IS NOT NULL
  AND federation_uid IS NOT NULL;

-- The old columns are part of a UNIQUE constraint, and SQLite can only drop these with a rebuild of
-- the whole table. Dropping `users` would cascade into all tables that reference it, and foreign
-- keys cannot be disabled inside a migration. The columns stay, but are unused from now on.
UPDATE users
SET auth_provider_id = NULL,
    federation_uid   = NULL
WHERE auth_provider_id IS NOT NULL
   OR federation_uid IS NOT NULL;

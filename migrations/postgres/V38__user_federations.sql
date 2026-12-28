CREATE TABLE user_federations
(
    user_id          VARCHAR NOT NULL
        CONSTRAINT user_federations_users_id_fk
            REFERENCES users
            ON UPDATE CASCADE ON DELETE CASCADE,
    auth_provider_id VARCHAR NOT NULL
        CONSTRAINT user_federations_auth_providers_id_fk
            REFERENCES auth_providers
            ON UPDATE CASCADE ON DELETE CASCADE,
    federation_uid   VARCHAR NOT NULL,
    created_at       BIGINT  NOT NULL,
    CONSTRAINT user_federations_pk
        PRIMARY KEY (user_id, auth_provider_id),
    CONSTRAINT user_federations_federation_key
        UNIQUE (auth_provider_id, federation_uid)
);

INSERT INTO user_federations (user_id, auth_provider_id, federation_uid, created_at)
SELECT id, auth_provider_id, federation_uid, created_at
FROM users
WHERE auth_provider_id IS NOT NULL
  AND federation_uid IS NOT NULL;

ALTER TABLE users
    DROP COLUMN auth_provider_id,
    DROP COLUMN federation_uid;

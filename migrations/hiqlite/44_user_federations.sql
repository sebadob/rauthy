-- foreign_keys = off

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
-- the whole table. Without the directive in the first line, this would cascade into all tables that
-- reference `users`.
CREATE TABLE users_dg_tmp
(
    id                    TEXT              NOT NULL
        CONSTRAINT users_pk
            PRIMARY KEY,
    email                 TEXT              NOT NULL
        CONSTRAINT users_email
            UNIQUE,
    given_name            TEXT              NOT NULL,
    family_name           TEXT,
    password              TEXT,
    roles                 TEXT              NOT NULL,
    groups                TEXT,
    enabled               INTEGER           NOT NULL,
    email_verified        INTEGER           NOT NULL,
    password_expires      INTEGER,
    created_at            INTEGER           NOT NULL,
    last_login            INTEGER,
    last_failed_login     INTEGER,
    failed_login_attempts INTEGER,
    language              TEXT DEFAULT 'en' NOT NULL,
    webauthn_user_id      TEXT,
    user_expires          INTEGER,
    picture_id            TEXT
) STRICT;

INSERT INTO users_dg_tmp (id, email, given_name, family_name, password, roles, groups, enabled,
                          email_verified, password_expires, created_at, last_login,
                          last_failed_login, failed_login_attempts, language, webauthn_user_id,
                          user_expires, picture_id)
SELECT id, email, given_name, family_name, password, roles, groups, enabled, email_verified,
       password_expires, created_at, last_login, last_failed_login, failed_login_attempts, language,
       webauthn_user_id, user_expires, picture_id
FROM users;

DROP TABLE users;

ALTER TABLE users_dg_tmp
    RENAME TO users;

CREATE INDEX users_created_at_index
    ON users (created_at);

CREATE UNIQUE INDEX users_email_uindex
    ON users (email);

CREATE UNIQUE INDEX users_webauthn_user_id_index
    ON users (webauthn_user_id);

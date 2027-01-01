-- The primary keys change, which SQLite can only do with a new table.
-- theme: 0 = light, 1 = dark
CREATE TABLE auth_provider_logos_new
(
    auth_provider_id TEXT                 NOT NULL
        CONSTRAINT auth_provider_logos_auth_providers_id_fk
            REFERENCES auth_providers
            ON UPDATE CASCADE ON DELETE CASCADE,
    res              TEXT                 NOT NULL,
    theme            INTEGER DEFAULT 0    NOT NULL,
    content_type     TEXT                 NOT NULL,
    data             BLOB                 NOT NULL,
    updated          INTEGER DEFAULT 0    NOT NULL,
    CONSTRAINT auth_provider_logos_pk
        PRIMARY KEY (auth_provider_id, res, theme)
) STRICT;

INSERT INTO auth_provider_logos_new (auth_provider_id, res, content_type, data, updated)
SELECT auth_provider_id, res, content_type, data, updated
FROM auth_provider_logos;

DROP TABLE auth_provider_logos;
ALTER TABLE auth_provider_logos_new
    RENAME TO auth_provider_logos;

CREATE TABLE client_logos_new
(
    client_id    TEXT                 NOT NULL
        CONSTRAINT client_logos_client_id_fk
            REFERENCES clients
            ON UPDATE CASCADE ON DELETE CASCADE,
    res          TEXT                 NOT NULL,
    theme        INTEGER DEFAULT 0    NOT NULL,
    content_type TEXT                 NOT NULL,
    data         BLOB                 NOT NULL,
    updated      INTEGER DEFAULT 0    NOT NULL,
    CONSTRAINT client_logos_pk
        PRIMARY KEY (client_id, res, theme)
) STRICT;

INSERT INTO client_logos_new (client_id, res, content_type, data, updated)
SELECT client_id, res, content_type, data, updated
FROM client_logos;

DROP TABLE client_logos;
ALTER TABLE client_logos_new
    RENAME TO client_logos;

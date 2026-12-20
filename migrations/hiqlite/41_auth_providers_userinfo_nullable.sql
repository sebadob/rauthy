-- `userinfo_endpoint` becomes nullable. SQLite cannot drop a NOT NULL constraint in place, so the
-- value moves through a new nullable column. An empty string was the old "no endpoint".
ALTER TABLE auth_providers
    ADD userinfo_endpoint_new TEXT;

UPDATE auth_providers
SET userinfo_endpoint_new = NULLIF(userinfo_endpoint, '');

ALTER TABLE auth_providers
    DROP COLUMN userinfo_endpoint;

ALTER TABLE auth_providers
    RENAME COLUMN userinfo_endpoint_new TO userinfo_endpoint;

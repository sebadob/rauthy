ALTER TABLE auth_providers
    ALTER COLUMN userinfo_endpoint DROP NOT NULL;

-- An empty string was the old "no endpoint".
UPDATE auth_providers
SET userinfo_endpoint = NULL
WHERE userinfo_endpoint = '';

-- theme: 0 = light, 1 = dark
ALTER TABLE auth_provider_logos
    ADD theme INTEGER DEFAULT 0 NOT NULL;
ALTER TABLE auth_provider_logos
    DROP CONSTRAINT auth_provider_logos_pk;
ALTER TABLE auth_provider_logos
    ADD CONSTRAINT auth_provider_logos_pk
        PRIMARY KEY (auth_provider_id, res, theme);

ALTER TABLE client_logos
    ADD theme INTEGER DEFAULT 0 NOT NULL;
ALTER TABLE client_logos
    DROP CONSTRAINT client_logos_pk;
ALTER TABLE client_logos
    ADD CONSTRAINT client_logos_pk
        PRIMARY KEY (client_id, res, theme);

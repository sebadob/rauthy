CREATE TABLE ssf_streams
(
    client_id      VARCHAR  NOT NULL
        CONSTRAINT ssf_streams_client_id_fk
            REFERENCES clients (id)
            ON DELETE RESTRICT ON UPDATE CASCADE,
    slot           BIGINT   NOT NULL
        CONSTRAINT ssf_streams_slot_check
            CHECK (slot >= 0 AND slot <= 62),
    created_at     BIGINT   NOT NULL,
    push_uri       VARCHAR  NOT NULL,
    is_push        BOOLEAN  NOT NULL,
    credentials    BYTEA    NOT NULL,
    CONSTRAINT ssf_streams_pk
        PRIMARY KEY (client_id)
);

CREATE TABLE ssf_events
(
    jti               VARCHAR  NOT NULL
        CONSTRAINT ssf_events_pk
            PRIMARY KEY,
    client_id         VARCHAR  NOT NULL
        CONSTRAINT ssf_events_client_id_fk
            REFERENCES clients (id)
            ON DELETE RESTRICT ON UPDATE CASCADE,
    created_at        BIGINT   NOT NULL,
    expected_mask     BIGINT   NOT NULL,
    ack_mask          BIGINT   NOT NULL DEFAULT 0,
    payload           VARCHAR  NOT NULL,
    set_token         VARCHAR,
    delivery_attempts BIGINT   NOT NULL DEFAULT 0,
    next_attempt_at   BIGINT   NOT NULL DEFAULT 0,
    last_error        VARCHAR,
    delivery_status   INTEGER  NOT NULL DEFAULT 0
);

CREATE INDEX ssf_events_client_id_index
    ON ssf_events (client_id);

CREATE INDEX ssf_events_created_at_index
    ON ssf_events (created_at);

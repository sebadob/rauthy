CREATE TABLE ssf_streams
(
    client_id      TEXT    NOT NULL
        CONSTRAINT ssf_streams_client_id_fk
            REFERENCES clients (id)
            ON DELETE RESTRICT ON UPDATE CASCADE,
    slot           INTEGER NOT NULL
        CONSTRAINT ssf_streams_slot_check
            CHECK (slot >= 0 AND slot <= 62),
    created_at     INTEGER NOT NULL,
    push_uri       TEXT    NOT NULL,
    is_push        INTEGER NOT NULL,
    credentials    BLOB    NOT NULL,
    CONSTRAINT ssf_streams_pk
        PRIMARY KEY (client_id)
) STRICT;

CREATE TABLE ssf_events
(
    jti               TEXT    NOT NULL
        CONSTRAINT ssf_events_pk
            PRIMARY KEY,
    client_id         TEXT    NOT NULL
        CONSTRAINT ssf_events_client_id_fk
            REFERENCES clients (id)
            ON DELETE RESTRICT ON UPDATE CASCADE,
    created_at        INTEGER NOT NULL,
    expected_mask     INTEGER NOT NULL,
    ack_mask          INTEGER NOT NULL DEFAULT 0,
    payload           TEXT    NOT NULL,
    set_token         TEXT,
    delivery_attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at   INTEGER NOT NULL DEFAULT 0,
    last_error        TEXT,
    delivery_status   INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX ssf_events_client_id_index
    ON ssf_events (client_id);

CREATE INDEX ssf_events_created_at_index
    ON ssf_events (created_at);

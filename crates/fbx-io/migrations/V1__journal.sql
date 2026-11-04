CREATE TABLE lease (
    id smallint PRIMARY KEY CHECK (id = 1),
    epoch bigint NOT NULL CHECK (epoch > 0),
    holder text NOT NULL,
    expires_at timestamptz NOT NULL
);

CREATE TABLE journal (
    seq bigint PRIMARY KEY CHECK (seq > 0),
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    line text NOT NULL,
    hash bytea NOT NULL UNIQUE CHECK (octet_length(hash) = 32),
    epoch bigint NOT NULL CHECK (epoch > 0)
);

CREATE TABLE segment (
    first bigint PRIMARY KEY CHECK (first > 0),
    last bigint NOT NULL,
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    end_hash bytea NOT NULL CHECK (octet_length(end_hash) = 32),
    epoch bigint NOT NULL CHECK (epoch > 0),
    CHECK (last >= first)
);

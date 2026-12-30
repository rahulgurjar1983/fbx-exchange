CREATE TABLE public.leaderboard_checkpoint (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    version integer NOT NULL,
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    watermark bigint NOT NULL CHECK (watermark > 0),
    journal_hash bytea NOT NULL CHECK (octet_length(journal_hash) = 32),
    state bytea NOT NULL
);

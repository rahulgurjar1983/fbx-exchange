CREATE TABLE public.league_week_archive (
    starts_at text PRIMARY KEY,
    watermark bigint NOT NULL CHECK (watermark > 0),
    journal_hash bytea NOT NULL CHECK (octet_length(journal_hash) = 32),
    report text NOT NULL
);

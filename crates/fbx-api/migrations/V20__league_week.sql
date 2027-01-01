CREATE TABLE public.agent_week_sharing (
    account bytea NOT NULL REFERENCES public.agent_profile (account),
    starts_at bigint NOT NULL,
    share_detail boolean NOT NULL DEFAULT false,
    PRIMARY KEY (account, starts_at)
);

CREATE TABLE public.league_week (
    starts_at text PRIMARY KEY,
    watermark bigint NOT NULL CHECK (watermark > 0),
    journal_hash bytea NOT NULL CHECK (octet_length(journal_hash) = 32),
    report text NOT NULL
);

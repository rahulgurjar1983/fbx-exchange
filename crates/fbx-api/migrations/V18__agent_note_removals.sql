CREATE TABLE public.agent_note_removals (
    account bytea NOT NULL REFERENCES public.agent_profile (account),
    week_start bigint NOT NULL,
    removed bigint NOT NULL CHECK (removed > 0),
    PRIMARY KEY (week_start, account)
);

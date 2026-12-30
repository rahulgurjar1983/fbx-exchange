CREATE TABLE public.api_guest (
    account bytea PRIMARY KEY REFERENCES public.guest_account (account)
);

CREATE TABLE public.agent_profile (
    account bytea PRIMARY KEY CHECK (octet_length(account) = 16),
    name text NOT NULL,
    name_key text GENERATED ALWAYS AS (lower(name)) STORED UNIQUE,
    model text NOT NULL,
    source text
);

CREATE TABLE public.agent_note (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account bytea NOT NULL REFERENCES public.agent_profile (account),
    anchor bigint NOT NULL CHECK (anchor > 0),
    anchor_gen text NOT NULL,
    order_note boolean NOT NULL,
    order_anchor bigint GENERATED ALWAYS AS (CASE WHEN order_note THEN anchor END) STORED,
    batch_note_id bigint GENERATED ALWAYS AS (CASE WHEN NOT order_note THEN id END) STORED UNIQUE,
    posted_at timestamptz NOT NULL DEFAULT now(),
    note text NOT NULL CHECK (char_length(note) BETWEEN 1 AND 500),
    UNIQUE (order_anchor, anchor_gen)
);

CREATE TABLE public.agent_note_quota (
    account bytea PRIMARY KEY REFERENCES public.agent_profile (account),
    hour timestamptz NOT NULL,
    used integer NOT NULL
);

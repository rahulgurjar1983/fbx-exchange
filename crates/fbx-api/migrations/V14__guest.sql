CREATE TABLE public.guest_account (
    account bytea PRIMARY KEY REFERENCES public.account (account),
    cookie_hash bytea UNIQUE CHECK (octet_length(cookie_hash) = 32),
    upgrade_identity text UNIQUE,
    activity_at timestamptz NOT NULL DEFAULT now(),
    claim_reserved boolean NOT NULL DEFAULT false,
    state text NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'closing', 'closed', 'upgraded'))
);

CREATE INDEX guest_sweep ON public.guest_account (activity_at, account)
    WHERE state IN ('active', 'closing');

CREATE TABLE public.guest_quota (
    kind text NOT NULL,
    subject text NOT NULL,
    window_start timestamptz NOT NULL,
    n integer NOT NULL CHECK (n > 0),
    PRIMARY KEY (kind, subject, window_start)
);

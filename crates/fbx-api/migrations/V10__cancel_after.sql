ALTER TABLE public.api_key ADD COLUMN cancel_after boolean NOT NULL DEFAULT false;
ALTER TABLE public.api_key ADD COLUMN creation_cancel_after boolean NOT NULL DEFAULT false;
CREATE TABLE public.cancel_after (
    account bytea PRIMARY KEY CHECK (octet_length(account) = 16),
    arm bigint NOT NULL CHECK (arm >= 0),
    state text NOT NULL CHECK (state IN ('disarmed', 'armed', 'lapsing', 'held')),
    timeout_ms bigint CHECK (timeout_ms IS NULL OR timeout_ms > 0),
    deadline bigint CHECK (deadline IS NULL OR deadline >= 0),
    lapse bigint CHECK (lapse IS NULL OR lapse > 0),
    epoch bigint,
    fence_generation bytea CHECK (fence_generation IS NULL OR octet_length(fence_generation) = 16),
    fence_seq bigint,
    cancel_generation bytea CHECK (cancel_generation IS NULL OR octet_length(cancel_generation) = 16),
    cancel_seq bigint,
    CHECK ((state = 'armed') = (deadline IS NOT NULL AND timeout_ms IS NOT NULL)),
    CHECK (state NOT IN ('lapsing', 'held') OR (lapse IS NOT NULL AND fence_seq IS NOT NULL)),
    CHECK (state <> 'held' OR cancel_seq IS NOT NULL)
);
CREATE TABLE public.cancel_after_op (
    account bytea NOT NULL CHECK (octet_length(account) = 16),
    id bytea NOT NULL CHECK (octet_length(id) = 16),
    at bigint NOT NULL CHECK (at >= 0),
    body text NOT NULL,
    answer text NOT NULL,
    kept bigserial NOT NULL,
    PRIMARY KEY (account, id)
);
CREATE TABLE public.cancel_after_event (
    seq bigserial PRIMARY KEY,
    account bytea NOT NULL CHECK (octet_length(account) = 16),
    how text NOT NULL CHECK (how IN ('arm', 'disarm', 'resume', 'lapse', 'submit', 'adopt', 'hold')),
    arm bigint NOT NULL,
    lapse bigint,
    deadline bigint,
    fence_generation bytea,
    fence_seq bigint,
    cancel_generation bytea,
    cancel_seq bigint,
    key bytea,
    at timestamptz NOT NULL DEFAULT now()
);

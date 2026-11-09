CREATE TABLE public.account (
    identity text PRIMARY KEY CHECK (identity ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    account bytea NOT NULL UNIQUE CHECK (octet_length(account) = 16),
    state text NOT NULL CHECK (state IN ('opening', 'open'))
);

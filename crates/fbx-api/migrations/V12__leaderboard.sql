CREATE TABLE public.leaderboard_profile (
    account bytea PRIMARY KEY CHECK (octet_length(account) = 16),
    name text CHECK (name ~ '^[A-Za-z0-9-]{3,20}$'),
    name_key text GENERATED ALWAYS AS (lower(name)) STORED UNIQUE,
    named_at timestamptz,
    hidden boolean NOT NULL DEFAULT false,
    operator boolean NOT NULL DEFAULT false
);
CREATE TABLE public.leaderboard_salt (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    salt bytea NOT NULL CHECK (octet_length(salt) = 32)
);

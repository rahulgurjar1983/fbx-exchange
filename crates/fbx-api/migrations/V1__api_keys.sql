CREATE TABLE public.api_key (
    id bytea PRIMARY KEY CHECK (octet_length(id) = 16),
    account bytea NOT NULL CHECK (octet_length(account) = 16),
    scope text NOT NULL CHECK (scope IN ('read', 'trade')),
    ranges text[] NOT NULL DEFAULT '{}',
    wrap_nonce bytea NOT NULL CHECK (octet_length(wrap_nonce) = 12),
    wrapped_key bytea NOT NULL,
    secret_nonce bytea NOT NULL CHECK (octet_length(secret_nonce) = 12),
    secret bytea NOT NULL,
    last_nonce bigint NOT NULL DEFAULT 0 CHECK (last_nonce >= 0),
    state text NOT NULL CHECK (state IN ('creating', 'active', 'suspended', 'revoked'))
);

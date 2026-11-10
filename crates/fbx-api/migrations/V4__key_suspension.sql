ALTER TABLE public.api_key ADD COLUMN suspended_for bytea CHECK (suspended_for IS NULL OR octet_length(suspended_for) = 16);
CREATE TABLE public.key_sweep (
    generation bytea PRIMARY KEY CHECK (octet_length(generation) = 16)
);

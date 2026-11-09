ALTER TABLE public.api_key ADD COLUMN suspended_for bytea CHECK (suspended_for IS NULL OR octet_length(suspended_for) = 16);

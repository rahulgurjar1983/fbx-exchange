ALTER TABLE public.api_key ADD COLUMN pending_generation bytea;
ALTER TABLE public.api_key ADD COLUMN pending_seq bigint;
ALTER TABLE public.api_key ADD CONSTRAINT api_key_pending_position_valid CHECK (
    (pending_generation IS NULL AND pending_seq IS NULL)
    OR (pending_generation IS NOT NULL AND octet_length(pending_generation) = 16
        AND pending_seq IS NOT NULL AND pending_seq >= 0 AND pending_kind IS NOT NULL)
);

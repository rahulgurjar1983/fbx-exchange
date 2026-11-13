ALTER TABLE public.api_key ADD COLUMN pending_kind text;
ALTER TABLE public.api_key ADD COLUMN pending_permissions text[];
ALTER TABLE public.api_key ADD COLUMN pending_ranges text[];
ALTER TABLE public.api_key ADD CONSTRAINT api_key_pending_change_valid CHECK (COALESCE((
    (pending_kind IS NULL AND pending_permissions IS NULL AND pending_ranges IS NULL)
    OR (pending_kind = 'revoke' AND pending_permissions IS NULL AND pending_ranges IS NULL)
    OR (pending_kind = 'scopes' AND pending_permissions IS NOT NULL AND pending_ranges IS NOT NULL
        AND pending_permissions IN (ARRAY['read'], ARRAY['read', 'trade'], ARRAY['read', 'withdraw'], ARRAY['read', 'trade', 'withdraw'])
        AND (NOT ('withdraw' = ANY (pending_permissions)) OR cardinality(pending_ranges) > 0))
), false));

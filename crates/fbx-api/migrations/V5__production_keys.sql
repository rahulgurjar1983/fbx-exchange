ALTER TABLE public.api_key ADD COLUMN permissions text[];
UPDATE public.api_key SET permissions = CASE scope
    WHEN 'read' THEN ARRAY['read']
    WHEN 'trade' THEN ARRAY['read', 'trade']
END;
ALTER TABLE public.api_key ALTER COLUMN permissions SET NOT NULL;
ALTER TABLE public.api_key DROP COLUMN scope;
ALTER TABLE public.api_key ADD CONSTRAINT api_key_permissions_valid CHECK (
    permissions IN (ARRAY['read'], ARRAY['read', 'trade'], ARRAY['read', 'withdraw'], ARRAY['read', 'trade', 'withdraw'])
);
ALTER TABLE public.api_key ADD CONSTRAINT api_key_withdraw_ranges CHECK (
    NOT ('withdraw' = ANY (permissions)) OR cardinality(ranges) > 0
);
ALTER TABLE public.api_key ADD COLUMN operation_id bytea CHECK (operation_id IS NULL OR octet_length(operation_id) = 16);
ALTER TABLE public.api_key ADD COLUMN delivery_consumed boolean NOT NULL DEFAULT false;
ALTER TABLE public.api_key ADD CONSTRAINT api_key_account_operation UNIQUE (account, operation_id);
CREATE TABLE public.key_fence (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    epoch bigint NOT NULL CHECK (epoch >= 0)
);
INSERT INTO public.key_fence (generation, epoch) VALUES (decode(repeat('00', 16), 'hex'), 0);

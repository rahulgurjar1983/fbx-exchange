ALTER TABLE public.api_key ADD COLUMN origin text NOT NULL DEFAULT 'certification'
    CHECK (origin IN ('certification', 'production'));
ALTER TABLE public.api_key ADD CONSTRAINT api_key_production_operation_required
    CHECK (origin = 'certification' OR operation_id IS NOT NULL);

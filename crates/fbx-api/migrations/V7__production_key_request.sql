ALTER TABLE public.api_key ADD COLUMN creation_permissions text[];
ALTER TABLE public.api_key ADD COLUMN creation_ranges text[];
ALTER TABLE public.api_key ADD CONSTRAINT api_key_production_request_required CHECK (
    origin <> 'production' OR (creation_permissions IS NOT NULL AND creation_ranges IS NOT NULL)
);

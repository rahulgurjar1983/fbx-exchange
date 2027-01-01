ALTER TABLE public.guest_account ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();

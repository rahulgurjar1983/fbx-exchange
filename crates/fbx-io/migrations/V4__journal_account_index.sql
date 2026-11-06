CREATE INDEX journal_account_seq ON public.journal ((line::jsonb ->> 'account'), seq);

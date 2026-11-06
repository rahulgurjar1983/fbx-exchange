CREATE INDEX journal_recovery_seq ON public.journal (seq)
    WHERE (line::jsonb ->> 'kind') = 'region_loss_recovery';

CREATE INDEX cancel_after_live ON public.cancel_after (account) WHERE state <> 'disarmed';

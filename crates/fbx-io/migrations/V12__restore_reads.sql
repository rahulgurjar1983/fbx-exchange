CREATE INDEX journal_balance_account_asset_seq ON public.journal
    ((line::jsonb ->> 'account'), (line::jsonb -> 'body' ->> 'asset'), seq)
    WHERE kind = 'balance';

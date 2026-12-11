WITH last_seal AS (SELECT max(seq) AS seq FROM public.journal WHERE kind = 'seal')
SELECT CASE
    WHEN (SELECT seq FROM last_seal) IS NULL
        OR EXISTS (SELECT 1 FROM public.journal WHERE kind = 'outcome' AND seq > (SELECT seq FROM last_seal))
    THEN 0::bigint
    ELSE (SELECT count(*) FROM public.journal WHERE kind = 'request_queued' AND seq > (SELECT seq FROM last_seal))
        + (SELECT coalesce(sum(jsonb_array_length((line::jsonb) -> 'body' -> 'queued')), 0)::bigint
           FROM public.journal WHERE kind = 'cancel_all' AND seq > (SELECT seq FROM last_seal))
END AS queued_requests;

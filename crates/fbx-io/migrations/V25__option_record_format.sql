CREATE FUNCTION public.fbx_append_format_3(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    tail public.journal%ROWTYPE;
    tail_fmt text;
    line text;
    j jsonb;
    b jsonb;
    s bigint;
    g bytea;
    k text;
    h bytea;
    book text;
    book_expiry text;
    terms jsonb;
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    PERFORM pg_advisory_xact_lock(0x464258415050454e);
    IF to_regclass('public.schema_floor') IS NULL THEN
        RAISE EXCEPTION 'chain break: format 3 requires a higher reader floor' USING ERRCODE = 'FB003';
    END IF;
    PERFORM release FROM public.schema_floor WHERE release > 25 FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'chain break: format 3 requires a higher reader floor' USING ERRCODE = 'FB003';
    END IF;
    SELECT * INTO tail FROM public.journal ORDER BY seq DESC LIMIT 1;
    tail_fmt := tail.line::jsonb->>'fmt';

    FOREACH line IN ARRAY coalesce(p_lines, ARRAY[]::text[]) LOOP
        j := line::jsonb;
        b := j->'body';
        k := j->>'kind';
        IF jsonb_typeof(j) IS DISTINCT FROM 'object'
            OR (SELECT array_agg(key ORDER BY key) FROM jsonb_object_keys(j) AS key)
                IS DISTINCT FROM ARRAY['account', 'body', 'fmt', 'gen', 'kind', 'prev', 'seq', 'time']
            OR line !~ '^\{"account":(null|"[0-9a-f]{32}"),"body":\{.*\},"fmt":3,"gen":"[0-9a-f]{32}","kind":"[a-z_]+","prev":"[0-9a-f]{64}","seq":[1-9][0-9]{0,15},"time":"[0-9]{4}-[0-9]{2}-[0-9]{2}T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]\.[0-9]{6}Z"\}$'
            OR jsonb_typeof(b) IS DISTINCT FROM 'object'
            OR j->'fmt' IS DISTINCT FROM '3'::jsonb
            OR (j->>'time')::timestamptz < timestamptz '1970-01-01T00:00:00Z' THEN
            RAISE EXCEPTION 'chain break: a line is not a format-3 record' USING ERRCODE = 'FB003';
        END IF;
        s := (j->>'seq')::bigint;
        g := decode(j->>'gen', 'hex');
        IF s > 9007199254740991 OR s IS DISTINCT FROM tail.seq + 1
            OR j->>'prev' IS DISTINCT FROM encode(tail.hash, 'hex') THEN
            RAISE EXCEPTION 'chain break at %: does not follow the tail', s USING ERRCODE = 'FB003';
        END IF;
        IF k IN ('format_upgrade', 'region_loss_recovery') THEN
            IF jsonb_typeof(j->'account') IS DISTINCT FROM 'null'
                OR g = tail.generation
                OR b->>'parent_gen' IS DISTINCT FROM encode(tail.generation, 'hex')
                OR b->>'parent_hash' IS DISTINCT FROM encode(tail.hash, 'hex')
                OR b->'parent_seq' IS DISTINCT FROM to_jsonb(tail.seq)
                OR EXISTS (SELECT 1 FROM public.journal WHERE generation = g
                           AND kind IN ('launch', 'format_upgrade', 'region_loss_recovery')) THEN
                RAISE EXCEPTION 'chain break at %: invalid generation parent', s USING ERRCODE = 'FB003';
            END IF;
            IF k = 'format_upgrade' THEN
                SELECT journal.line::jsonb->'body' INTO terms FROM public.journal
                WHERE kind IN ('launch', 'format_upgrade') ORDER BY seq DESC LIMIT 1;
                IF tail_fmt IS DISTINCT FROM '2'
                    OR b->'from_format' IS DISTINCT FROM '2'::jsonb
                    OR (SELECT array_agg(key ORDER BY key) FROM jsonb_object_keys(b) AS key)
                        IS DISTINCT FROM ARRAY['from_format', 'parent_gen', 'parent_hash', 'parent_seq']
                    OR terms->'rails' IS DISTINCT FROM '[]'::jsonb
                    OR terms->'faucet_assets' = '[]'::jsonb THEN
                    RAISE EXCEPTION 'chain break at %: format 3 requires a rail-free format-2 parent', s
                        USING ERRCODE = 'FB003';
                END IF;
            ELSIF tail_fmt IS DISTINCT FROM '3' THEN
                RAISE EXCEPTION 'chain break at %: recovery must keep the record format', s USING ERRCODE = 'FB003';
            END IF;
        ELSIF k = 'launch' OR g IS DISTINCT FROM tail.generation OR tail_fmt IS DISTINCT FROM '3' THEN
            RAISE EXCEPTION 'chain break at %: format 3 must start with a format upgrade', s USING ERRCODE = 'FB003';
        END IF;

        IF k IN ('option_listed', 'option_cutoff', 'option_archived', 'option_skip_range', 'option_order',
                 'option_order_change', 'option_order_rejected', 'option_mark', 'option_reserve', 'option_seal', 'option_outcome', 'option_fill',
                 'option_rotation', 'option_position', 'option_pledge', 'option_pair', 'option_balance',
                 'option_settlement', 'option_exercise', 'option_conversion') THEN
            book := b->>'book';
            IF book IS NULL OR book !~ '^btc-[0-9]{8}-([01][0-9]|2[0-3])[0-5][0-9]-[1-9][0-9]{0,13}-[cp]$'
                OR split_part(book, '-', 4)::numeric > 90071992547409 THEN
                RAISE EXCEPTION 'chain break at %: invalid option book', s USING ERRCODE = 'FB003';
            END IF;
            book_expiry := substr(book, 5, 4) || '-' || substr(book, 9, 2) || '-' || substr(book, 11, 2)
                || 'T' || substr(book, 14, 2) || ':' || substr(book, 16, 2) || ':00.000000Z';
            IF book_expiry::timestamptz < timestamptz '1970-01-01T00:00:00Z'
                OR (k = 'option_listed' AND b->>'expiry' IS DISTINCT FROM book_expiry) THEN
                RAISE EXCEPTION 'chain break at %: invalid option expiry', s USING ERRCODE = 'FB003';
            END IF;
        ELSIF k = 'option_fixing' THEN
            IF coalesce(b->>'expiry', '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T([01][0-9]|2[0-3]):[0-5][0-9]:00\.000000Z$'
                OR (b->>'expiry')::timestamptz < timestamptz '1970-01-01T00:00:00Z' THEN
                RAISE EXCEPTION 'chain break at %: invalid fixing expiry', s USING ERRCODE = 'FB003';
            END IF;
        ELSIF k IN ('book_listed', 'seal', 'seal_skipped', 'order_accepted', 'order_rejected',
                   'order_cancelled', 'order_modified', 'order_replaced', 'order_expired',
                   'request_queued', 'request_refused', 'outcome', 'fill', 'fee_released')
            AND b->>'book' IS DISTINCT FROM 'BTC-USDT' THEN
            RAISE EXCEPTION 'chain break at %: invalid spot book', s USING ERRCODE = 'FB003';
        ELSIF k = 'snapshot' AND b->'format' IS DISTINCT FROM '6'::jsonb THEN
            RAISE EXCEPTION 'chain break at %: format 3 requires snapshot encoding 6', s USING ERRCODE = 'FB003';
        ELSIF k <> 'option_sample' AND NOT EXISTS (SELECT 1 FROM public.record_kind WHERE kind = k) THEN
            RAISE EXCEPTION 'chain break at %: unknown format-3 kind', s USING ERRCODE = 'FB003';
        END IF;

        h := sha256(convert_to(line, 'UTF8'));
        INSERT INTO public.journal (seq, generation, line, hash, epoch) VALUES (s, g, line, h, p_epoch);
        tail.seq := s;
        tail.generation := g;
        tail.hash := h;
        tail_fmt := '3';
    END LOOP;
EXCEPTION WHEN data_exception THEN
    RAISE EXCEPTION 'chain break: a line is not a format-3 record' USING ERRCODE = 'FB003';
END;
$$;

REVOKE ALL ON FUNCTION public.fbx_append_format_3(bigint, text[]) FROM PUBLIC;

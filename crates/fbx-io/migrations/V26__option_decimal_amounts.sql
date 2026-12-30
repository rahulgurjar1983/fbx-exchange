CREATE FUNCTION public.fbx_append_format_3_decimal(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    line text;
    j jsonb;
    b jsonb;
    k text;
    amounts jsonb[];
    amount jsonb;
    digits text;
BEGIN
    PERFORM public.fbx_append_format_3(p_epoch, p_lines);
    PERFORM release FROM public.schema_floor WHERE release > 26 FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'chain break: decimal option amounts require a higher reader floor' USING ERRCODE = 'FB003';
    END IF;

    FOREACH line IN ARRAY coalesce(p_lines, ARRAY[]::text[]) LOOP
        j := line::jsonb;
        b := j->'body';
        k := j->>'kind';
        amounts := CASE k
            WHEN 'option_listed' THEN ARRAY[b->'index_cents']
            WHEN 'option_order' THEN ARRAY[b->'lots', b->'limit_ticks']
            WHEN 'option_order_rejected' THEN ARRAY[b->'lots', b->'limit_ticks']
            WHEN 'option_fill' THEN ARRAY[b->'lots', b->'price_ticks', b->'fee_micros']
            WHEN 'option_reserve' THEN ARRAY[b->'long_lots', b->'short_lots', b->'btc_sats', b->'usdt_micros']
            WHEN 'option_position' THEN ARRAY[b->'contracts']
            WHEN 'option_pledge' THEN ARRAY[b->'contracts']
            WHEN 'option_pair' THEN ARRAY[b->'contracts']
            WHEN 'option_fixing' THEN ARRAY[b->'price_cents']
            WHEN 'option_settlement' THEN ARRAY[b->'contracts', b->'payout_micros']
            WHEN 'option_exercise' THEN ARRAY[b->'contracts', b->'payout_micros']
            WHEN 'option_conversion' THEN ARRAY[b->'sats', b->'usdt_micros', b->'in_kind_sats']
            WHEN 'option_balance' THEN ARRAY[b->'available', b->'order_reserved', b->'position_reserved']
            WHEN 'option_outcome' THEN ARRAY[b->'lots']
            ELSE ARRAY[]::jsonb[]
        END;
        CASE k
            WHEN 'option_mark' THEN
                IF jsonb_typeof(b->'band_ticks') IS DISTINCT FROM 'array'
                    OR jsonb_array_length(b->'band_ticks') <> 2 THEN
                    RAISE EXCEPTION 'chain break at %: invalid option band', j->>'seq' USING ERRCODE = 'FB003';
                END IF;
                amounts := ARRAY[b->'index_cents', b->'mark_ticks', b->'band_ticks'->0, b->'band_ticks'->1];
            WHEN 'option_order_change' THEN
                CASE b->'change'->>'kind'
                    WHEN 'reduce' THEN amounts := ARRAY[b->'change'->'lots'];
                    WHEN 'replace' THEN amounts := ARRAY[b->'change'->'lots', b->'change'->'limit_ticks'];
                    ELSE NULL;
                END CASE;
            WHEN 'option_seal' THEN
                IF b->'reference_ticks' IS DISTINCT FROM 'null'::jsonb THEN
                    amounts := ARRAY[b->'reference_ticks'];
                END IF;
            WHEN 'option_outcome' THEN
                IF b->'price_ticks' IS DISTINCT FROM 'null'::jsonb THEN
                    amounts := array_append(amounts, b->'price_ticks');
                END IF;
            WHEN 'option_sample' THEN
                SELECT coalesce(array_agg(size.amount), ARRAY[]::jsonb[]) INTO amounts
                FROM jsonb_array_elements(b->'sources') AS source(quote)
                CROSS JOIN LATERAL (VALUES (quote->'bid_size_sats'), (quote->'ask_size_sats')) AS size(amount)
                WHERE quote->>'status' = 'quote';
            ELSE NULL;
        END CASE;

        FOREACH amount IN ARRAY amounts LOOP
            digits := amount #>> '{}';
            IF jsonb_typeof(amount) IS DISTINCT FROM 'string'
                OR digits !~ '^(0|[1-9][0-9]{0,38})$'
                OR (length(digits) = 39 AND digits COLLATE "C" > '340282366920938463463374607431768211455') THEN
                RAISE EXCEPTION 'chain break at %: invalid decimal option amount', j->>'seq' USING ERRCODE = 'FB003';
            END IF;
        END LOOP;
    END LOOP;
EXCEPTION WHEN data_exception THEN
    RAISE EXCEPTION 'chain break: invalid decimal option amount' USING ERRCODE = 'FB003';
END;
$$;

REVOKE ALL ON FUNCTION public.fbx_append_format_3_decimal(bigint, text[]) FROM PUBLIC;

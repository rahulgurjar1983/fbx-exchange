CREATE FUNCTION public.fbx_check_option_s1(p_record jsonb) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    b jsonb := p_record->'body';
    k text := p_record->>'kind';
    s bigint := (p_record->>'seq')::bigint;
    fields text[];
    amounts jsonb[] := ARRAY[]::jsonb[];
    indices jsonb[] := ARRAY[]::jsonb[];
    premiums jsonb[] := ARRAY[]::jsonb[];
    refs jsonb[] := ARRAY[]::jsonb[];
    amount jsonb;
    source jsonb;
    reason text;
    step integer;
    evidence bigint := 0;
    decision_time text;
    has_account boolean;
BEGIN
    fields := string_to_array(CASE k
        WHEN 'option_listed' THEN 'book,cutoff,expiry,index_cents,phase,sample'
        WHEN 'option_cutoff' THEN 'book,cutoff,last_seq'
        WHEN 'option_archived' THEN 'book,settlement'
        WHEN 'option_sample' THEN 'clock_healthy,slot,sources'
        WHEN 'option_mark' THEN 'band_ticks,book,index_cents,mark_ticks,model_version,sample,volatility_ppm'
        WHEN 'option_skip_range' THEN 'book,first,last,reason'
        WHEN 'option_order' THEN 'book,client_id,cover,effect,limit_ticks,lots,mark_seq,tif'
        WHEN 'option_order_rejected' THEN 'book,client_id,cover,effect,limit_ticks,lots,mark_seq,reason,tif'
        WHEN 'option_order_change' THEN 'book,cancel_all,change,order,queued,queued_at'
        WHEN 'option_reserve' THEN 'book,btc_sats,long_lots,order,short_lots,usdt_micros'
        WHEN 'option_seal' THEN 'book,commitment,mark_seq,model_version,reference_ticks,scheduled'
        WHEN 'option_outcome' THEN 'batch,book,hold,last_seq,lots,price_ticks'
        WHEN 'option_fill' THEN 'batch,book,fee_micros,lots,order,price_ticks'
        WHEN 'option_rotation' THEN 'batch,book,rotation'
        WHEN 'option_position' THEN 'action,book,contracts,lot,order,side'
        WHEN 'option_balance' THEN 'asset,available,book,order_reserved,position_reserved'
        WHEN 'option_fixing' THEN 'earlier_failures,evaluated_at,evidence,expiry,price_cents,step,valid_slots'
        WHEN 'option_settlement' THEN 'book,contracts,fixing,last_seq,payout_micros'
        WHEN 'option_exercise' THEN 'book,contracts,lot,payout_micros,side'
        WHEN 'option_conversion' THEN 'book,in_kind_sats,long_lot,long_ordinal,lot,ordinal,sats,usdt_micros'
    END, ',');
    has_account := k IN (
        'option_order', 'option_order_rejected', 'option_order_change', 'option_reserve',
        'option_fill', 'option_rotation', 'option_position', 'option_balance',
        'option_exercise', 'option_conversion'
    );
    IF fields IS NULL OR NOT b ?& fields OR b - fields <> '{}'::jsonb
        OR (p_record->'account' <> 'null'::jsonb) <> has_account THEN
        RAISE EXCEPTION 'chain break at %: invalid S1 option shape', s USING ERRCODE = 'FB003';
    END IF;

    CASE k
        WHEN 'option_sample' THEN
            IF jsonb_typeof(b->'clock_healthy') <> 'boolean' OR jsonb_typeof(b->'sources') <> 'array'
                OR jsonb_array_length(b->'sources') <> 2
                OR b->>'slot' > p_record->>'time'
                OR coalesce(b->>'slot', '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:30[.]000000Z$'
                OR (b->>'slot')::timestamptz < timestamptz '1970-01-01T00:00:00Z' THEN
                RAISE EXCEPTION 'chain break at %: invalid option sample', s USING ERRCODE = 'FB003';
            END IF;
            FOR source IN SELECT value FROM jsonb_array_elements(b->'sources') LOOP
                reason := source->>'status';
                IF reason = 'quote' THEN
                    IF b->'clock_healthy' <> 'true'::jsonb
                        OR NOT source ?& ARRAY['ask','ask_size_sats','bid','bid_size_sats',
                            'provider_time','received_time','sequence','status']
                        OR source - ARRAY['ask','ask_size_sats','bid','bid_size_sats',
                            'provider_time','received_time','sequence','status'] <> '{}'::jsonb
                        OR jsonb_typeof(source->'ask') <> 'string'
                        OR jsonb_typeof(source->'bid') <> 'string'
                        OR source->>'ask' !~ '^(0|[1-9][0-9]{0,12})([.][0-9]{0,11}[1-9])?$'
                        OR source->>'bid' !~ '^(0|[1-9][0-9]{0,12})([.][0-9]{0,11}[1-9])?$'
                        OR (source->>'bid')::numeric <= 0
                        OR (source->>'bid')::numeric > (source->>'ask')::numeric
                        OR (source->>'ask')::numeric > 1000000000000
                        OR coalesce(source->>'provider_time', '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[.][0-9]{6}Z$'
                        OR coalesce(source->>'received_time', '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[.][0-9]{6}Z$'
                        OR (source->>'provider_time')::timestamptz > (b->>'slot')::timestamptz
                        OR (source->>'received_time')::timestamptz > (b->>'slot')::timestamptz
                        OR (source->>'provider_time')::timestamptz < timestamptz '1970-01-01T00:00:00Z'
                        OR (source->>'received_time')::timestamptz < timestamptz '1970-01-01T00:00:00Z'
                        OR source->'bid_size_sats' = '"0"'::jsonb OR source->'ask_size_sats' = '"0"'::jsonb
                        OR (source->'sequence' <> 'null'::jsonb AND
                            (jsonb_typeof(source->'sequence') <> 'number'
                                OR source->>'sequence' !~ '^[0-9]{1,16}$'
                                OR (source->>'sequence')::numeric > 9007199254740991)) THEN
                        RAISE EXCEPTION 'chain break at %: invalid option quote', s USING ERRCODE = 'FB003';
                    END IF;
                    amounts := amounts || ARRAY[source->'bid_size_sats', source->'ask_size_sats'];
                ELSIF coalesce(reason, '') NOT IN ('missing','invalid','stale','out_of_domain')
                    OR source IS DISTINCT FROM jsonb_build_object('status', reason)
                    OR (b->'clock_healthy' = 'false'::jsonb AND reason <> 'missing') THEN
                    RAISE EXCEPTION 'chain break at %: invalid option gap', s USING ERRCODE = 'FB003';
                END IF;
            END LOOP;
        WHEN 'option_listed' THEN
            indices := ARRAY[b->'index_cents'];
            refs := ARRAY[b->'sample'];
            IF b->'phase' <> '0'::jsonb OR b->>'cutoff' >= b->>'expiry'
                OR coalesce(b->>'cutoff', '') <= p_record->>'time' THEN
                RAISE EXCEPTION 'chain break at %: invalid option listing', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_cutoff' THEN
            IF coalesce(b->>'cutoff', '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:00[.]000000Z$'
                OR (b->>'cutoff')::timestamptz > (p_record->>'time')::timestamptz THEN
                RAISE EXCEPTION 'chain break at %: invalid option cutoff', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_archived' THEN refs := ARRAY[b->'settlement'];
        WHEN 'option_mark' THEN
            IF jsonb_typeof(b->'band_ticks') <> 'array' OR jsonb_array_length(b->'band_ticks') <> 2
                OR b->'model_version' <> '1'::jsonb
                OR jsonb_typeof(b->'volatility_ppm') <> 'number'
                OR b->>'volatility_ppm' !~ '^[0-9]{6,7}$'
                OR (b->>'volatility_ppm')::numeric NOT BETWEEN 300000 AND 2000000 THEN
                RAISE EXCEPTION 'chain break at %: invalid option mark', s USING ERRCODE = 'FB003';
            END IF;
            indices := ARRAY[b->'index_cents'];
            premiums := ARRAY[b->'mark_ticks', b->'band_ticks'->0, b->'band_ticks'->1];
            refs := ARRAY[b->'sample'];
            IF b->'band_ticks'->0 = '"0"'::jsonb
                OR (b->'band_ticks'->>0)::numeric > (b->'band_ticks'->>1)::numeric THEN
                RAISE EXCEPTION 'chain break at %: invalid option band', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_skip_range' THEN
            IF coalesce(b->>'reason', '') NOT IN ('clock','records','outcome','late','restart','market_halted')
                OR coalesce(b->>'first', '') > coalesce(b->>'last', '')
                OR coalesce(b->>'last', '') > p_record->>'time' THEN
                RAISE EXCEPTION 'chain break at %: invalid option skip range', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_order', 'option_order_rejected' THEN
            amounts := ARRAY[b->'lots'];
            IF b->'limit_ticks' <> 'null'::jsonb THEN
                premiums := ARRAY[b->'limit_ticks'];
            END IF;
            IF b->'mark_seq' <> 'null'::jsonb THEN
                refs := ARRAY[b->'mark_seq'];
            END IF;
            IF coalesce(b->>'effect', '') NOT IN ('open_long','open_short','close_long','close_short')
                OR coalesce(b->>'tif', '') NOT IN ('gtc','ioc')
                OR (b->'cover' <> 'null'::jsonb AND b->'cover' <> '{"kind":"btc"}'::jsonb)
                OR jsonb_typeof(b->'client_id') <> 'number'
                OR b->>'client_id' !~ '^[0-9]{1,16}$'
                OR (b->>'client_id')::numeric > 9007199254740991
                OR (k = 'option_order' AND (
                    b->'limit_ticks' IN ('null'::jsonb, '"0"'::jsonb) OR b->'mark_seq' = 'null'::jsonb
                    OR (b->>'effect' = 'open_short') <> (b->'cover' <> 'null'::jsonb)
                    OR (b->>'lots')::numeric NOT BETWEEN 1 AND 8))
                OR (k = 'option_order_rejected' AND (
                    coalesce(b->>'reason', '') NOT IN ('capacity','no_reference','collar','cutoff',
                        'over_reserve','stale_position','self_trade','uncovered','invalid_order','price_domain','house_float')
                    OR (b->'limit_ticks' = 'null'::jsonb) <> (b->>'reason' = 'price_domain'))) THEN
                RAISE EXCEPTION 'chain break at %: invalid option order', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_order_change' THEN
            reason := b->'change'->>'kind';
            refs := ARRAY[b->'order'];
            IF coalesce(reason, '') NOT IN ('cancel','expire','already_filled','already_expired','already_cancelled')
                OR b->'change' IS DISTINCT FROM jsonb_build_object('kind', reason)
                OR jsonb_typeof(b->'queued') <> 'boolean'
                OR (b->'queued' = 'true'::jsonb AND (reason <> 'cancel' OR b->'queued_at' <> 'null'::jsonb))
                OR (reason = 'expire' AND b->'queued_at' <> 'null'::jsonb) THEN
                RAISE EXCEPTION 'chain break at %: invalid option change', s USING ERRCODE = 'FB003';
            END IF;
            IF b->'queued_at' <> 'null'::jsonb THEN
                IF (b->>'queued_at')::numeric <= (b->>'order')::numeric THEN
                    RAISE EXCEPTION 'chain break at %: invalid queued cancel reference', s USING ERRCODE = 'FB003';
                END IF;
                refs := array_append(refs, b->'queued_at');
            END IF;
            IF b->'cancel_all' <> 'null'::jsonb THEN
                IF reason <> 'cancel' OR b->'queued_at' <> 'null'::jsonb
                    OR (b->>'cancel_all')::numeric <= (b->>'order')::numeric THEN
                    RAISE EXCEPTION 'chain break at %: invalid cancel-all reference', s USING ERRCODE = 'FB003';
                END IF;
                refs := array_append(refs, b->'cancel_all');
            END IF;
        WHEN 'option_reserve' THEN
            refs := ARRAY[b->'order'];
            amounts := ARRAY[b->'long_lots', b->'short_lots', b->'btc_sats', b->'usdt_micros'];
        WHEN 'option_seal' THEN
            IF (b->'reference_ticks' = 'null'::jsonb) <> (b->'mark_seq' = 'null'::jsonb)
                OR b->'model_version' <> '1'::jsonb OR b->'reference_ticks' = '"0"'::jsonb
                OR coalesce(b->>'commitment', '') !~ '^[0-9a-f]{64}$'
                OR coalesce(b->>'scheduled', '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[.][0-9]{6}Z$'
                OR (b->>'scheduled')::timestamptz > (p_record->>'time')::timestamptz THEN
                RAISE EXCEPTION 'chain break at %: invalid option seal', s USING ERRCODE = 'FB003';
            END IF;
            IF b->'reference_ticks' <> 'null'::jsonb THEN
                premiums := ARRAY[b->'reference_ticks'];
                refs := ARRAY[b->'mark_seq'];
            END IF;
        WHEN 'option_outcome' THEN
            refs := ARRAY[b->'batch'];
            amounts := ARRAY[b->'lots'];
            IF (b->'lots' = '"0"'::jsonb) <> (b->'price_ticks' = 'null'::jsonb)
                OR b->'price_ticks' = '"0"'::jsonb
                OR (b->'hold' <> 'null'::jsonb AND (b->'price_ticks' <> 'null'::jsonb
                    OR coalesce(b->>'hold', '') NOT IN ('no_reference','collar'))) THEN
                RAISE EXCEPTION 'chain break at %: invalid option outcome', s USING ERRCODE = 'FB003';
            END IF;
            IF b->'price_ticks' <> 'null'::jsonb THEN
                premiums := ARRAY[b->'price_ticks'];
            END IF;
        WHEN 'option_fill' THEN
            refs := ARRAY[b->'batch', b->'order'];
            amounts := ARRAY[b->'lots', b->'fee_micros'];
            premiums := ARRAY[b->'price_ticks'];
            IF b->'price_ticks' = '"0"'::jsonb OR (b->>'lots')::numeric NOT BETWEEN 1 AND 8
                OR (b->>'order')::numeric >= (b->>'batch')::numeric THEN
                RAISE EXCEPTION 'chain break at %: invalid option fill', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_rotation' THEN
            refs := ARRAY[b->'batch'];
            IF jsonb_typeof(b->'rotation') <> 'number' OR b->>'rotation' !~ '^[1-9][0-9]{0,15}$'
                OR (b->>'rotation')::numeric > 9007199254740991 THEN
                RAISE EXCEPTION 'chain break at %: invalid option rotation', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_position', 'option_exercise' THEN
            amounts := ARRAY[b->'contracts'];
            IF coalesce(b->>'side', '') NOT IN ('long','short')
                OR (b->>'contracts')::numeric NOT BETWEEN 1 AND 8 THEN
                RAISE EXCEPTION 'chain break at %: invalid option position size or side', s USING ERRCODE = 'FB003';
            END IF;
            IF k = 'option_position' THEN
                refs := ARRAY[b->'order'];
                IF b->>'action' = 'open' AND b->'lot' = to_jsonb(s) THEN
                    NULL;
                ELSIF b->>'action' = 'close' THEN
                    refs := array_append(refs, b->'lot');
                ELSE
                    RAISE EXCEPTION 'chain break at %: invalid option position action', s USING ERRCODE = 'FB003';
                END IF;
            ELSE
                refs := ARRAY[b->'lot'];
                amounts := array_append(amounts, b->'payout_micros');
            END IF;
        WHEN 'option_balance' THEN
            amounts := ARRAY[b->'available', b->'order_reserved', b->'position_reserved'];
            IF coalesce(b->>'asset', '') NOT IN ('BTC','USDT') THEN
                RAISE EXCEPTION 'chain break at %: invalid option balance asset', s USING ERRCODE = 'FB003';
            END IF;
        WHEN 'option_fixing' THEN
            indices := ARRAY[b->'price_cents'];
            decision_time := b->>'evaluated_at';
            step := (b->>'step')::integer;
            IF jsonb_typeof(b->'step') <> 'number' OR step IS NULL OR step NOT IN (1,2,4,6,7)
                OR jsonb_typeof(b->'valid_slots') <> 'number'
                OR b->>'valid_slots' !~ '^[0-9]{1,10}$'
                OR (b->>'valid_slots')::bigint >= 1073741824
                OR (step IN (4,7) AND b->'valid_slots' <> '0'::jsonb)
                OR jsonb_typeof(b->'earlier_failures') <> 'array'
                OR jsonb_array_length(b->'earlier_failures') <> step - 1
                OR jsonb_typeof(b->'evidence') <> 'array' OR jsonb_array_length(b->'evidence') = 0
                OR coalesce(decision_time, '') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:00[.]000000Z$'
                OR decision_time::timestamptz > (p_record->>'time')::timestamptz
                OR (step IN (1,2,4) AND decision_time IS DISTINCT FROM b->>'expiry')
                OR (step = 6 AND decision_time <= b->>'expiry')
                OR (step = 7 AND decision_time < b->>'expiry')
                OR (step >= 2 AND coalesce(b->'earlier_failures'->>0, '') NOT IN ('coverage','gap'))
                OR (step >= 4 AND (
                    coalesce(b->'earlier_failures'->>1, '') NOT IN ('coverage','gap')
                    OR b->'earlier_failures'->2 IS DISTINCT FROM '"disabled"'::jsonb))
                OR (step >= 6 AND (b->'earlier_failures'->3 IS DISTINCT FROM '"anchor"'::jsonb
                    OR b->'earlier_failures'->4 IS DISTINCT FROM '"disabled"'::jsonb))
                OR (step = 7 AND b->'earlier_failures'->5 IS DISTINCT FROM '"deadline"'::jsonb) THEN
                RAISE EXCEPTION 'chain break at %: invalid option fixing', s USING ERRCODE = 'FB003';
            END IF;
            FOR amount IN SELECT value FROM jsonb_array_elements(b->'evidence') LOOP
                IF jsonb_typeof(amount) <> 'number' OR amount::text !~ '^[1-9][0-9]{0,15}$'
                    OR amount::text::bigint <= evidence OR amount::text::bigint >= s THEN
                    RAISE EXCEPTION 'chain break at %: invalid option fixing evidence', s USING ERRCODE = 'FB003';
                END IF;
                evidence := amount::text::bigint;
            END LOOP;
        WHEN 'option_settlement' THEN
            refs := ARRAY[b->'fixing'];
            amounts := ARRAY[b->'contracts', b->'payout_micros'];
        WHEN 'option_conversion' THEN
            refs := ARRAY[b->'lot', b->'long_lot'];
            amounts := ARRAY[b->'sats', b->'usdt_micros', b->'in_kind_sats'];
            IF b->'lot' = b->'long_lot'
                OR jsonb_typeof(b->'ordinal') <> 'number' OR coalesce(b->>'ordinal', '') !~ '^[0-7]$'
                OR jsonb_typeof(b->'long_ordinal') <> 'number' OR coalesce(b->>'long_ordinal', '') !~ '^[0-7]$'
                OR (b->>'sats')::numeric + (b->>'in_kind_sats')::numeric > 100000 THEN
                RAISE EXCEPTION 'chain break at %: invalid option conversion', s USING ERRCODE = 'FB003';
            END IF;
    END CASE;

    FOREACH amount IN ARRAY amounts || indices || premiums LOOP
        IF jsonb_typeof(amount) IS DISTINCT FROM 'string'
            OR (amount #>> '{}') !~ '^(0|[1-9][0-9]{0,38})$'
            OR (amount #>> '{}')::numeric > 340282366920938463463374607431768211455 THEN
            RAISE EXCEPTION 'chain break at %: invalid decimal option amount', s USING ERRCODE = 'FB003';
        END IF;
    END LOOP;
    FOREACH amount IN ARRAY indices LOOP
        IF (amount #>> '{}')::numeric NOT BETWEEN 1 AND 100000000000000 THEN
            RAISE EXCEPTION 'chain break at %: option index outside domain', s USING ERRCODE = 'FB003';
        END IF;
    END LOOP;
    FOREACH amount IN ARRAY premiums LOOP
        IF (amount #>> '{}')::numeric > 100000000000 THEN
            RAISE EXCEPTION 'chain break at %: option premium outside domain', s USING ERRCODE = 'FB003';
        END IF;
    END LOOP;
    FOREACH amount IN ARRAY refs LOOP
        IF jsonb_typeof(amount) IS DISTINCT FROM 'number' OR amount::text !~ '^[1-9][0-9]{0,15}$'
            OR amount::text::bigint >= s THEN
            RAISE EXCEPTION 'chain break at %: invalid option record reference', s USING ERRCODE = 'FB003';
        END IF;
    END LOOP;
END;
$$;

REVOKE ALL ON FUNCTION public.fbx_check_option_s1(jsonb) FROM PUBLIC;

CREATE FUNCTION public.fbx_append_format_3_s1(p_epoch bigint, p_lines text[]) RETURNS void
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
    append_last bigint;
    group_last bigint := 0;
    group_book text;
    group_time text;
    group_generation bytea;
    group_kinds text[];
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    PERFORM pg_advisory_xact_lock(0x464258415050454e);
    IF to_regclass('public.schema_floor') IS NULL THEN
        RAISE EXCEPTION 'chain break: format 3 requires a higher reader floor' USING ERRCODE = 'FB003';
    END IF;
    PERFORM release FROM public.schema_floor WHERE release > 27 FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'chain break: format 3 requires a higher reader floor' USING ERRCODE = 'FB003';
    END IF;
    SELECT * INTO tail FROM public.journal ORDER BY seq DESC LIMIT 1;
    tail_fmt := tail.line::jsonb->>'fmt';
    append_last := tail.seq + coalesce(cardinality(p_lines), 0);

    FOREACH line IN ARRAY coalesce(p_lines, ARRAY[]::text[]) LOOP
        j := line::jsonb;
        b := j->'body';
        k := j->>'kind';
        IF line IS NULL OR NOT (line IS JSON OBJECT WITH UNIQUE KEYS)
            OR jsonb_typeof(j) IS DISTINCT FROM 'object'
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
                        IS DISTINCT FROM ARRAY['from_format', 'parent_gen', 'parent_hash', 'parent_seq', 'settlement_house']
                    OR coalesce(b->>'settlement_house', '') !~ '^[0-9a-f]{32}$'
                    OR jsonb_typeof(b->'settlement_house') <> 'string'
                    OR left(b->>'settlement_house', 2) = 'ff'
                    OR terms->'rails' IS DISTINCT FROM '[]'::jsonb
                    OR NOT coalesce(terms->'faucet_assets' ? 'USDT', false) THEN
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
                 'option_rotation', 'option_position', 'option_balance',
                 'option_settlement', 'option_exercise', 'option_conversion') THEN
            book := b->>'book';
            IF book IS NULL OR book !~ '^btc-[0-9]{8}-([01][0-9]|2[0-3])[0-5][0-9]-[1-9][0-9]{0,12}-c$'
                OR split_part(book, '-', 4)::numeric > 1000000000000 THEN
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
        ELSIF left(k, 7) <> 'option_' AND NOT EXISTS (SELECT 1 FROM public.record_kind WHERE kind = k) THEN
            RAISE EXCEPTION 'chain break at %: unknown format-3 kind', s USING ERRCODE = 'FB003';
        END IF;

        IF s <= group_last THEN
            IF NOT k = ANY (group_kinds) OR g <> group_generation
                OR b->>'book' IS DISTINCT FROM group_book
                OR j->>'time' IS DISTINCT FROM group_time THEN
                RAISE EXCEPTION 'chain break at %: invalid option group member', s USING ERRCODE = 'FB003';
            END IF;
        ELSIF k IN ('option_fill', 'option_position', 'option_rotation', 'option_exercise', 'option_conversion') THEN
            RAISE EXCEPTION 'chain break at %: option member without its group', s USING ERRCODE = 'FB003';
        ELSIF k IN ('option_cutoff', 'option_outcome', 'option_settlement') THEN
            IF jsonb_typeof(b->'last_seq') IS DISTINCT FROM 'number'
                OR coalesce(b->>'last_seq', '') !~ '^[1-9][0-9]{0,15}$'
                OR (b->>'last_seq')::bigint NOT BETWEEN s AND append_last THEN
                RAISE EXCEPTION 'chain break at %: incomplete option group', s USING ERRCODE = 'FB003';
            END IF;
            group_last := (b->>'last_seq')::bigint;
            group_book := b->>'book';
            group_time := j->>'time';
            group_generation := g;
            group_kinds := CASE k
                WHEN 'option_cutoff' THEN ARRAY['option_order_change', 'option_reserve', 'option_balance']
                WHEN 'option_outcome' THEN ARRAY['option_fill', 'option_position', 'option_rotation',
                    'option_order_change', 'option_reserve', 'option_balance']
                WHEN 'option_settlement' THEN ARRAY['option_exercise', 'option_conversion', 'option_balance']
            END;
        END IF;
        IF left(k, 7) = 'option_' THEN
            PERFORM public.fbx_check_option_s1(j);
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

REVOKE ALL ON FUNCTION public.fbx_append_format_3_s1(bigint, text[]) FROM PUBLIC;

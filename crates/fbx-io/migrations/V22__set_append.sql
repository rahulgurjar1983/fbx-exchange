CREATE FUNCTION public.fbx_append_v21(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    tail public.journal%ROWTYPE;
    tail_fmt text;
    line text;
    j jsonb;
    b jsonb;
    s bigint;
    g bytea;
    pv bytea;
    k text;
    h bytea;
    t timestamptz;
    f text;
BEGIN
    SELECT * INTO tail FROM public.journal ORDER BY seq DESC LIMIT 1;
    tail_fmt := (tail.line::jsonb)->>'fmt';
    FOREACH line IN ARRAY coalesce(p_lines, ARRAY[]::text[]) LOOP
        BEGIN
            j := line::jsonb;
        EXCEPTION WHEN others THEN
            RAISE EXCEPTION 'chain break: a line is not JSON' USING ERRCODE = 'FB003';
        END;
        b := j->'body';
        k := j->>'kind';
        IF jsonb_typeof(j) IS DISTINCT FROM 'object'
            OR (SELECT array_agg(key ORDER BY key) FROM jsonb_object_keys(j) AS key)
               IS DISTINCT FROM ARRAY['account', 'body', 'fmt', 'gen', 'kind', 'prev', 'seq', 'time']
            OR line !~ '^\{"account":(null|"[0-9a-f]{32}"),"body":\{.*\},"fmt":[12],"gen":"[0-9a-f]{32}","kind":"[a-z_]+","prev":"[0-9a-f]{64}","seq":[1-9][0-9]{0,15},"time":"[0-9]{4}-[0-9]{2}-[0-9]{2}T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]\.[0-9]{6}Z"\}$'
            OR jsonb_typeof(j->'fmt') IS DISTINCT FROM 'number'
            OR j->>'fmt' NOT IN ('1', '2')
            OR NOT (jsonb_typeof(j->'account') = 'null'
                OR (jsonb_typeof(j->'account') = 'string' AND j->>'account' ~ '^[0-9a-f]{32}$'))
            OR jsonb_typeof(j->'seq') IS DISTINCT FROM 'number'
            OR coalesce(j->>'seq', '') !~ '^[1-9][0-9]{0,15}$'
            OR (j->>'seq')::numeric > 9007199254740991
            OR jsonb_typeof(b) IS DISTINCT FROM 'object'
            OR coalesce(j->>'gen', '') !~ '^[0-9a-f]{32}$'
            OR coalesce(j->>'prev', '') !~ '^[0-9a-f]{64}$'
            OR coalesce(j->>'time', '') !~ '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$'
            OR NOT EXISTS (SELECT 1 FROM public.record_kind rk WHERE rk.kind = coalesce(k, '')) THEN
            RAISE EXCEPTION 'chain break: a line is not a journal record' USING ERRCODE = 'FB003';
        END IF;
        BEGIN
            t := (j->>'time')::timestamptz;
        EXCEPTION WHEN others THEN
            RAISE EXCEPTION 'chain break: a line''s time is not a real instant' USING ERRCODE = 'FB003';
        END;
        IF t < timestamptz '1970-01-01T00:00:00Z' THEN
            RAISE EXCEPTION 'chain break: a line''s time is before 1970' USING ERRCODE = 'FB003';
        END IF;
        IF k IN ('launch', 'region_loss_recovery', 'format_upgrade') AND jsonb_typeof(j->'account') <> 'null' THEN
            RAISE EXCEPTION 'chain break: a generation''s first record concerns no account' USING ERRCODE = 'FB003';
        END IF;
        s := (j->>'seq')::bigint;
        g := decode(j->>'gen', 'hex');
        pv := decode(j->>'prev', 'hex');
        f := j->>'fmt';
        h := sha256(convert_to(line, 'UTF8'));
        IF k = 'format_upgrade' OR (k = 'launch' AND f = '2') THEN
            IF jsonb_typeof(b->'rails') IS DISTINCT FROM 'array' THEN
                RAISE EXCEPTION 'chain break at %: a format-2 launch or an upgrade needs rails as an array of rail objects', s
                    USING ERRCODE = 'FB003';
            END IF;
            IF EXISTS (SELECT 1 FROM jsonb_array_elements(b->'rails') AS r
                       WHERE jsonb_typeof(r) IS DISTINCT FROM 'object'
                          OR jsonb_typeof(r->'rail') IS DISTINCT FROM 'string') THEN
                RAISE EXCEPTION 'chain break at %: a format-2 launch or an upgrade needs rails as an array of rail objects', s
                    USING ERRCODE = 'FB003';
            END IF;
        END IF;
        IF k IN ('launch', 'format_upgrade') AND jsonb_typeof(b->'rails') = 'array' THEN
            IF EXISTS (SELECT 1 FROM jsonb_array_elements(b->'rails') AS r
                       WHERE r->>'rail' IN ('BTC/bitcoin', 'ETH/ethereum', 'USDT/ethereum')) THEN
                IF k = 'format_upgrade' THEN
                    RAISE EXCEPTION 'chain break at %: a format_upgrade cannot name a mainnet rail', s
                        USING ERRCODE = 'FB003';
                END IF;
                IF f = '1' THEN
                    RAISE EXCEPTION 'chain break at %: a format-1 launch cannot hold a mainnet rail', s
                        USING ERRCODE = 'FB003';
                END IF;
                IF EXISTS (SELECT 1 FROM jsonb_array_elements(b->'rails') AS r
                           WHERE r->>'rail' NOT IN ('BTC/bitcoin', 'ETH/ethereum', 'USDT/ethereum')) THEN
                    RAISE EXCEPTION 'chain break at %: a launch cannot mix mainnet and other rails', s
                        USING ERRCODE = 'FB003';
                END IF;
            END IF;
            IF EXISTS (SELECT 1 FROM jsonb_array_elements(b->'rails') AS r
                       WHERE r->>'rail' = 'USDT/ethereum'
                         AND coalesce(r->>'token', '') <> '0xdac17f958d2ee523a2206206994597c13d831ec7') THEN
                RAISE EXCEPTION 'chain break at %: USDT/ethereum takes the pinned Tether contract', s
                    USING ERRCODE = 'FB003';
            END IF;
        END IF;
        IF f <> '2' AND k IN (
            'format_upgrade', 'deposit_address', 'house_address', 'house_funded', 'foreign_received',
            'deposit_quarantined',
            'deposit_credited', 'deposit_suspense', 'deposit_removed', 'suspense_credited',
            'withdrawal_requested', 'withdrawal_cancelled', 'withdrawal_prepared', 'withdrawal_sent',
            'withdrawal_broadcast', 'withdrawal_completed', 'withdrawal_reopened', 'withdrawal_paid_twice',
            'withdrawal_paid_twice_reversed', 'withdrawal_failed', 'withdrawal_failure_reversed',
            'house_adjusted', 'limits_changed', 'custody_cursor', 'reconciliation', 'segment_confirmed',
            'key_created', 'key_scopes_changed', 'key_revoked',
            'pilot_account_enrolled', 'owner_wallet_added', 'owner_wallet_removed',
            'owner_wallet_confirmed', 'attempt_authorized', 'attempt_resolved',
            'rail_paused', 'rail_resumed', 'rail_closing', 'funding_stop',
            'sweep_requested', 'top_up_requested', 'attempt_execution_failed') THEN
            RAISE EXCEPTION 'chain break at %: a % record is a format-2 kind', s, k USING ERRCODE = 'FB003';
        END IF;
        IF tail.seq IS NULL THEN
            IF k <> 'launch' OR s <> 1 OR pv <> decode(repeat('00', 32), 'hex') THEN
                RAISE EXCEPTION 'chain break at %: an empty journal starts with a launch', s
                    USING ERRCODE = 'FB003';
            END IF;
        ELSE
            IF s IS DISTINCT FROM tail.seq + 1 OR pv IS DISTINCT FROM tail.hash THEN
                RAISE EXCEPTION 'chain break at %: does not follow %', s, tail.seq
                    USING ERRCODE = 'FB003';
            END IF;
            IF k = 'launch' THEN
                RAISE EXCEPTION 'chain break at %: a launch after the first record', s
                    USING ERRCODE = 'FB003';
            ELSIF k IN ('region_loss_recovery', 'format_upgrade') THEN
                IF g = tail.generation
                    OR coalesce(b->>'parent_gen', '') !~ '^[0-9a-f]{32}$'
                    OR coalesce(b->>'parent_hash', '') !~ '^[0-9a-f]{64}$'
                    OR jsonb_typeof(b->'parent_seq') IS DISTINCT FROM 'number'
                    OR decode(b->>'parent_gen', 'hex') <> tail.generation
                    OR (b->>'parent_seq')::bigint <> tail.seq
                    OR decode(b->>'parent_hash', 'hex') <> tail.hash THEN
                    RAISE EXCEPTION 'chain break at %: a % must start a new generation from the tail', s, k
                        USING ERRCODE = 'FB003';
                END IF;
                IF EXISTS (SELECT 1 FROM public.journal
                           WHERE kind IN ('launch', 'region_loss_recovery', 'format_upgrade')
                           AND generation = g) THEN
                    RAISE EXCEPTION 'chain break at %: a %''s generation is already used', s, k
                        USING ERRCODE = 'FB003';
                END IF;
                IF k = 'format_upgrade' THEN
                    IF f <> '2' OR tail_fmt <> '1' THEN
                        RAISE EXCEPTION 'chain break at %: a format_upgrade moves a format-1 journal to format 2', s
                            USING ERRCODE = 'FB003';
                    END IF;
                ELSIF f IS DISTINCT FROM tail_fmt THEN
                    RAISE EXCEPTION 'chain break at %: a recovery keeps its parent''s record format', s
                        USING ERRCODE = 'FB003';
                END IF;
            ELSIF g IS DISTINCT FROM tail.generation THEN
                RAISE EXCEPTION 'chain break at %: only a recovery or an upgrade changes generation', s
                    USING ERRCODE = 'FB003';
            ELSIF f IS DISTINCT FROM tail_fmt THEN
                RAISE EXCEPTION 'chain break at %: a record''s fmt is not its generation''s', s
                    USING ERRCODE = 'FB003';
            END IF;
        END IF;
        INSERT INTO public.journal (seq, generation, line, hash, epoch) VALUES (s, g, line, h, p_epoch);
        tail.seq := s;
        tail.generation := g;
        tail.hash := h;
        tail_fmt := f;
    END LOOP;
END;
$$;

REVOKE ALL ON FUNCTION public.fbx_append_v21(bigint, text[]) FROM PUBLIC;

CREATE OR REPLACE FUNCTION public.fbx_append(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_generic_plan AS $$
DECLARE
    tail public.journal%ROWTYPE;
    tail_fmt text;
    zero_hash constant bytea := decode(repeat('00', 32), 'hex');
    max_regex_line_bytes constant integer := 268435454;
    accepted boolean;
    generations bytea[];
    hashes bytea[];
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    PERFORM pg_advisory_xact_lock(0x464258415050454e);
    SELECT * INTO tail FROM public.journal ORDER BY seq DESC LIMIT 1;
    tail_fmt := (tail.line::jsonb)->>'fmt';
    IF coalesce(cardinality(p_lines), 0) = 0 THEN
        RETURN;
    END IF;

    IF current_setting('standard_conforming_strings') = 'on' THEN
        BEGIN
            WITH parsed AS MATERIALIZED (
                SELECT line, ord,
                    CASE WHEN octet_length(line) <= max_regex_line_bytes THEN line::jsonb END AS j,
                    CASE WHEN octet_length(line) <= max_regex_line_bytes THEN sha256(convert_to(line, 'UTF8')) END AS h
                FROM unnest(p_lines) WITH ORDINALITY AS input(line, ord)
            ), fields AS MATERIALIZED (
                SELECT *,
                    j->'body' AS b, j->>'fmt' AS f, j->>'kind' AS k,
                    (j->>'seq')::bigint AS s, decode(j->>'gen', 'hex') AS g,
                    (j->>'time')::timestamptz AS t,
                    '{"account":' || (j->'account')::text || ',"body":' AS prefix,
                    ',"fmt":' || (j->>'fmt') || ',"gen":"' || (j->>'gen')
                        || '","kind":"' || (j->>'kind') || '","prev":"' || (j->>'prev')
                        || '","seq":' || (j->>'seq') || ',"time":"' || (j->>'time') || '"}' AS suffix
                FROM parsed
            ), predecessors AS (
                SELECT *,
                    lag(h, 1, coalesce(tail.hash, zero_hash)) OVER input_order AS parent_hash,
                    lag(g, 1, tail.generation) OVER input_order AS parent_gen,
                    lag(f, 1, tail_fmt) OVER input_order AS parent_fmt,
                    min(ord) OVER (PARTITION BY g) AS generation_first,
                    substring(line FROM length(prefix) + 1
                        FOR greatest(length(line) - length(prefix) - length(suffix), 0)) AS body_text
                FROM fields
                WINDOW input_order AS (ORDER BY ord)
            ), checked AS (
                SELECT g, h, ord, (
                    jsonb_typeof(j) = 'object'
                    AND (SELECT array_agg(key ORDER BY key) FROM jsonb_object_keys(j) AS key)
                        = ARRAY['account', 'body', 'fmt', 'gen', 'kind', 'prev', 'seq', 'time']
                    AND left(line, length(prefix)) COLLATE "C" = prefix
                    AND right(line, length(suffix)) COLLATE "C" = suffix
                    AND left(body_text, 1) = '{' AND right(body_text, 1) = '}'
                    AND body_text IS JSON OBJECT
                    AND jsonb_typeof(b) = 'object'
                    AND jsonb_typeof(j->'fmt') = 'number' AND f IN ('1', '2')
                    AND (jsonb_typeof(j->'account') = 'null'
                        OR (jsonb_typeof(j->'account') = 'string' AND j->>'account' ~ '^[0-9a-f]{32}$'))
                    AND jsonb_typeof(j->'seq') = 'number' AND j->>'seq' ~ '^[1-9][0-9]{0,15}$'
                    AND s <= 9007199254740991
                    AND j->>'gen' ~ '^[0-9a-f]{32}$' AND j->>'prev' ~ '^[0-9a-f]{64}$'
                    AND k ~ '^[a-z_]+$'
                    AND j->>'time' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]\.[0-9]{6}Z$'
                    AND j->>'time' ~ '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$'
                    AND t >= timestamptz '1970-01-01T00:00:00Z'
                    AND EXISTS (SELECT 1 FROM public.record_kind rk WHERE rk.kind = k)
                    AND (f = '2' OR k NOT IN (
                        'format_upgrade', 'deposit_address', 'house_address', 'house_funded', 'foreign_received',
                        'deposit_quarantined',
                        'deposit_credited', 'deposit_suspense', 'deposit_removed', 'suspense_credited',
                        'withdrawal_requested', 'withdrawal_cancelled', 'withdrawal_prepared', 'withdrawal_sent',
                        'withdrawal_broadcast', 'withdrawal_completed', 'withdrawal_reopened', 'withdrawal_paid_twice',
                        'withdrawal_paid_twice_reversed', 'withdrawal_failed', 'withdrawal_failure_reversed',
                        'house_adjusted', 'limits_changed', 'custody_cursor', 'reconciliation', 'segment_confirmed',
                        'key_created', 'key_scopes_changed', 'key_revoked',
                        'pilot_account_enrolled', 'owner_wallet_added', 'owner_wallet_removed',
                        'owner_wallet_confirmed', 'attempt_authorized', 'attempt_resolved',
                        'rail_paused', 'rail_resumed', 'rail_closing', 'funding_stop',
                        'sweep_requested', 'top_up_requested', 'attempt_execution_failed'))
                    AND (k NOT IN ('launch', 'region_loss_recovery', 'format_upgrade')
                        OR jsonb_typeof(j->'account') = 'null')
                    AND CASE
                        WHEN k NOT IN ('launch', 'format_upgrade') THEN true
                        WHEN jsonb_typeof(b->'rails') IS DISTINCT FROM 'array' THEN k = 'launch' AND f = '1'
                        ELSE (
                            SELECT NOT coalesce(bool_or(
                                ((k = 'format_upgrade' OR f = '2')
                                    AND (jsonb_typeof(r) IS DISTINCT FROM 'object'
                                        OR jsonb_typeof(r->'rail') IS DISTINCT FROM 'string'))
                                OR (mainnet AND (k = 'format_upgrade' OR f = '1'))
                                OR (r->>'rail' = 'USDT/ethereum'
                                    AND coalesce(r->>'token', '') <> '0xdac17f958d2ee523a2206206994597c13d831ec7')
                            ), false)
                            AND NOT coalesce(bool_or(mainnet) AND bool_or(NOT mainnet), false)
                            FROM jsonb_array_elements(b->'rails') AS rails(r)
                            CROSS JOIN LATERAL (
                                SELECT r->>'rail' IN ('BTC/bitcoin', 'ETH/ethereum', 'USDT/ethereum') AS mainnet
                            ) AS family
                        )
                    END
                    AND s = coalesce(tail.seq, 0) + ord
                    AND j->>'prev' = encode(parent_hash, 'hex')
                    AND CASE
                        WHEN tail.seq IS NULL AND ord = 1 THEN k = 'launch'
                        WHEN k = 'launch' THEN false
                        WHEN k IN ('region_loss_recovery', 'format_upgrade') THEN
                            g <> parent_gen AND generation_first = ord
                            AND b->>'parent_gen' = encode(parent_gen, 'hex')
                            AND b->>'parent_hash' = encode(parent_hash, 'hex')
                            AND jsonb_typeof(b->'parent_seq') = 'number'
                            AND b->>'parent_seq' = (s - 1)::text
                            AND NOT EXISTS (SELECT 1 FROM public.journal
                                            WHERE kind IN ('launch', 'region_loss_recovery', 'format_upgrade')
                                            AND generation = g)
                            AND CASE WHEN k = 'format_upgrade' THEN f = '2' AND parent_fmt = '1'
                                     ELSE f = parent_fmt END
                        ELSE g = parent_gen AND f = parent_fmt
                    END
                ) IS TRUE AS valid
                FROM predecessors
            )
            SELECT bool_and(valid), array_agg(g ORDER BY ord), array_agg(h ORDER BY ord)
            INTO accepted, generations, hashes
            FROM checked;

            IF accepted THEN
                INSERT INTO public.journal (seq, generation, line, hash, epoch)
                SELECT coalesce(tail.seq, 0) + ord, g, line, h, p_epoch
                FROM unnest(p_lines, generations, hashes) WITH ORDINALITY AS checked(line, g, h, ord)
                ORDER BY ord;
                RETURN;
            END IF;
        EXCEPTION WHEN data_exception OR integrity_constraint_violation OR program_limit_exceeded
            OR feature_not_supported THEN
            NULL;
        END;
    END IF;

    PERFORM public.fbx_append_v21(p_epoch, p_lines);
END;
$$;

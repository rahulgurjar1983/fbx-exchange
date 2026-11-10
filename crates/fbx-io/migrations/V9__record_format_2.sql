INSERT INTO public.record_kind (kind) VALUES
    ('format_upgrade'), ('deposit_address'), ('house_address'), ('house_funded'), ('foreign_received'),
    ('deposit_credited'), ('deposit_suspense'), ('deposit_removed'), ('suspense_credited'),
    ('withdrawal_requested'), ('withdrawal_cancelled'), ('withdrawal_prepared'), ('withdrawal_sent'),
    ('withdrawal_broadcast'), ('withdrawal_completed'), ('withdrawal_reopened'), ('withdrawal_paid_twice'),
    ('withdrawal_paid_twice_reversed'), ('withdrawal_failed'), ('withdrawal_failure_reversed'),
    ('house_adjusted'), ('custody_cursor'), ('reconciliation'), ('segment_confirmed');

CREATE OR REPLACE FUNCTION public.fbx_append(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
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
    PERFORM public.fbx_check_lease(p_epoch);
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
        IF f <> '2' AND k IN (
            'format_upgrade', 'deposit_address', 'house_address', 'house_funded', 'foreign_received',
            'deposit_credited', 'deposit_suspense', 'deposit_removed', 'suspense_credited',
            'withdrawal_requested', 'withdrawal_cancelled', 'withdrawal_prepared', 'withdrawal_sent',
            'withdrawal_broadcast', 'withdrawal_completed', 'withdrawal_reopened', 'withdrawal_paid_twice',
            'withdrawal_paid_twice_reversed', 'withdrawal_failed', 'withdrawal_failure_reversed',
            'house_adjusted', 'custody_cursor', 'reconciliation', 'segment_confirmed') THEN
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
                IF k = 'format_upgrade' THEN
                    IF f <> '2' OR tail_fmt <> '1' THEN
                        RAISE EXCEPTION 'chain break at %: a format_upgrade moves a format-1 journal to format 2', s
                            USING ERRCODE = 'FB003';
                    END IF;
                    IF EXISTS (SELECT 1 FROM public.journal WHERE generation = g) THEN
                        RAISE EXCEPTION 'chain break at %: a format_upgrade''s generation is already used', s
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

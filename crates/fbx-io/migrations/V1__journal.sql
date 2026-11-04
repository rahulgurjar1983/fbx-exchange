CREATE TABLE public.lease (
    id smallint PRIMARY KEY CHECK (id = 1),
    epoch bigint NOT NULL CHECK (epoch >= 0),
    holder text NOT NULL,
    expires_at timestamptz NOT NULL
);

INSERT INTO public.lease (id, epoch, holder, expires_at) VALUES (1, 0, '', '-infinity');

CREATE TABLE public.journal (
    seq bigint PRIMARY KEY CHECK (seq > 0),
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    line text NOT NULL,
    hash bytea NOT NULL UNIQUE CHECK (octet_length(hash) = 32),
    epoch bigint NOT NULL CHECK (epoch > 0)
);

CREATE TABLE public.segment (
    first bigint PRIMARY KEY CHECK (first > 0),
    last bigint NOT NULL,
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    end_hash bytea NOT NULL CHECK (octet_length(end_hash) = 32),
    epoch bigint NOT NULL CHECK (epoch > 0),
    CHECK (last >= first)
);

CREATE FUNCTION public.fbx_check_lease(p_epoch bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR SHARE;
    IF l.epoch IS DISTINCT FROM p_epoch OR NOT (l.expires_at > clock_timestamp()) THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
END;
$$;

CREATE FUNCTION public.fbx_acquire(p_holder text, p_ttl_ms bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1;
    IF l.expires_at > clock_timestamp() THEN
        RAISE EXCEPTION 'held by %', l.holder USING ERRCODE = 'FB001';
    END IF;
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR UPDATE;
    IF l.expires_at > clock_timestamp() THEN
        RAISE EXCEPTION 'held by %', l.holder USING ERRCODE = 'FB001';
    END IF;
    UPDATE public.lease
    SET epoch = l.epoch + 1,
        holder = p_holder,
        expires_at = clock_timestamp() + p_ttl_ms * interval '1 millisecond'
    WHERE id = 1;
    RETURN l.epoch + 1;
END;
$$;

CREATE FUNCTION public.fbx_renew(p_epoch bigint, p_ttl_ms bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR UPDATE;
    IF l.epoch IS DISTINCT FROM p_epoch OR NOT (l.expires_at > clock_timestamp()) THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
    UPDATE public.lease SET expires_at = clock_timestamp() + p_ttl_ms * interval '1 millisecond'
    WHERE id = 1;
END;
$$;

CREATE FUNCTION public.fbx_append(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    tail public.journal%ROWTYPE;
    line text;
    j jsonb;
    b jsonb;
    s bigint;
    g bytea;
    pv bytea;
    k text;
    h bytea;
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    SELECT * INTO tail FROM public.journal ORDER BY seq DESC LIMIT 1;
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
               IS DISTINCT FROM ARRAY['account', 'body', 'gen', 'kind', 'prev', 'seq', 'time']
            OR jsonb_typeof(j->'seq') IS DISTINCT FROM 'number'
            OR jsonb_typeof(b) IS DISTINCT FROM 'object'
            OR coalesce(j->>'gen', '') !~ '^[0-9a-f]{32}$'
            OR coalesce(j->>'prev', '') !~ '^[0-9a-f]{64}$'
            OR coalesce(j->>'time', '') !~ '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$'
            OR coalesce(k, '') NOT IN ('launch', 'clock_sample', 'seal', 'seal_skipped', 'region_loss_recovery') THEN
            RAISE EXCEPTION 'chain break: a line is not a journal record' USING ERRCODE = 'FB003';
        END IF;
        s := (j->>'seq')::bigint;
        g := decode(j->>'gen', 'hex');
        pv := decode(j->>'prev', 'hex');
        h := sha256(convert_to(line, 'UTF8'));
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
            ELSIF k = 'region_loss_recovery' THEN
                IF g = tail.generation
                    OR coalesce(b->>'parent_gen', '') !~ '^[0-9a-f]{32}$'
                    OR coalesce(b->>'parent_hash', '') !~ '^[0-9a-f]{64}$'
                    OR jsonb_typeof(b->'parent_seq') IS DISTINCT FROM 'number'
                    OR decode(b->>'parent_gen', 'hex') <> tail.generation
                    OR (b->>'parent_seq')::bigint <> tail.seq
                    OR decode(b->>'parent_hash', 'hex') <> tail.hash THEN
                    RAISE EXCEPTION 'chain break at %: a recovery must start a new generation from the tail', s
                        USING ERRCODE = 'FB003';
                END IF;
            ELSIF g IS DISTINCT FROM tail.generation THEN
                RAISE EXCEPTION 'chain break at %: only a recovery changes generation', s
                    USING ERRCODE = 'FB003';
            END IF;
        END IF;
        INSERT INTO public.journal (seq, generation, line, hash, epoch) VALUES (s, g, line, h, p_epoch);
        tail := ROW(s, g, line, h, p_epoch);
    END LOOP;
END;
$$;

CREATE FUNCTION public.fbx_define_segment(p_epoch bigint, p_first bigint, p_last bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    due bigint;
    n bigint;
    gens bigint;
    g bytea;
    h bytea;
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    SELECT last + 1 INTO due FROM public.segment ORDER BY first DESC LIMIT 1;
    IF due IS NULL THEN
        SELECT min(seq) INTO due FROM public.journal;
    END IF;
    IF due IS DISTINCT FROM p_first OR p_last < p_first THEN
        RAISE EXCEPTION 'chain break: a segment % to % does not follow the last one', p_first, p_last
            USING ERRCODE = 'FB003';
    END IF;
    SELECT count(*), count(DISTINCT generation) INTO n, gens
    FROM public.journal WHERE seq BETWEEN p_first AND p_last;
    IF n <> p_last - p_first + 1 OR gens <> 1 THEN
        RAISE EXCEPTION 'chain break: records % to % are not all present in one generation', p_first, p_last
            USING ERRCODE = 'FB003';
    END IF;
    SELECT generation, hash INTO g, h FROM public.journal WHERE seq = p_last;
    INSERT INTO public.segment (first, last, generation, end_hash, epoch)
    VALUES (p_first, p_last, g, h, p_epoch);
END;
$$;

REVOKE ALL ON public.lease, public.journal, public.segment FROM PUBLIC;
REVOKE ALL ON FUNCTION public.fbx_check_lease(bigint), public.fbx_acquire(text, bigint),
    public.fbx_renew(bigint, bigint), public.fbx_append(bigint, text[]),
    public.fbx_define_segment(bigint, bigint, bigint) FROM PUBLIC;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;

DO $$
BEGIN
    EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
END;
$$;

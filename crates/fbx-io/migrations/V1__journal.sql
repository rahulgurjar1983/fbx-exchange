CREATE TABLE lease (
    id smallint PRIMARY KEY CHECK (id = 1),
    epoch bigint NOT NULL CHECK (epoch >= 0),
    holder text NOT NULL,
    expires_at timestamptz NOT NULL
);

INSERT INTO lease (id, epoch, holder, expires_at) VALUES (1, 0, '', '-infinity');

CREATE TABLE journal (
    seq bigint PRIMARY KEY CHECK (seq > 0),
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    line text NOT NULL,
    hash bytea NOT NULL UNIQUE CHECK (octet_length(hash) = 32),
    epoch bigint NOT NULL CHECK (epoch > 0)
);

CREATE TABLE segment (
    first bigint PRIMARY KEY CHECK (first > 0),
    last bigint NOT NULL,
    generation bytea NOT NULL CHECK (octet_length(generation) = 16),
    end_hash bytea NOT NULL CHECK (octet_length(end_hash) = 32),
    epoch bigint NOT NULL CHECK (epoch > 0),
    CHECK (last >= first)
);

CREATE FUNCTION fbx_check_lease(p_epoch bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    l lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM lease WHERE id = 1 FOR SHARE;
    IF l.epoch <> p_epoch OR l.expires_at <= clock_timestamp() THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
END;
$$;

CREATE FUNCTION fbx_acquire(p_holder text, p_ttl_ms bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    l lease%ROWTYPE;
    waited int := 0;
BEGIN
    LOOP
        BEGIN
            SET LOCAL lock_timeout = '5s';
            SELECT * INTO l FROM lease WHERE id = 1 FOR UPDATE;
            EXIT;
        EXCEPTION WHEN lock_not_available THEN
            waited := waited + 1;
            IF waited > 3 THEN
                RAISE;
            END IF;
            PERFORM pg_terminate_backend(a.pid)
            FROM pg_locks k
            JOIN pg_stat_activity a ON a.pid = k.pid
            WHERE k.relation = 'lease'::regclass
              AND k.granted
              AND a.pid <> pg_backend_pid()
              AND a.usename = session_user;
        END;
    END LOOP;
    IF l.expires_at > clock_timestamp() THEN
        RAISE EXCEPTION 'held by %', l.holder USING ERRCODE = 'FB001';
    END IF;
    UPDATE lease
    SET epoch = l.epoch + 1,
        holder = p_holder,
        expires_at = clock_timestamp() + p_ttl_ms * interval '1 millisecond'
    WHERE id = 1;
    RETURN l.epoch + 1;
END;
$$;

CREATE FUNCTION fbx_renew(p_epoch bigint, p_ttl_ms bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    l lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM lease WHERE id = 1 FOR UPDATE;
    IF l.epoch <> p_epoch OR l.expires_at <= clock_timestamp() THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
    UPDATE lease SET expires_at = clock_timestamp() + p_ttl_ms * interval '1 millisecond'
    WHERE id = 1;
END;
$$;

CREATE FUNCTION fbx_append(p_epoch bigint, p_lines text[]) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    tail journal%ROWTYPE;
    line text;
    j jsonb;
    s bigint;
    g bytea;
    pv bytea;
    k text;
    h bytea;
BEGIN
    PERFORM fbx_check_lease(p_epoch);
    SELECT * INTO tail FROM journal ORDER BY seq DESC LIMIT 1;
    FOREACH line IN ARRAY coalesce(p_lines, ARRAY[]::text[]) LOOP
        j := line::jsonb;
        s := (j->>'seq')::bigint;
        g := decode(j->>'gen', 'hex');
        pv := decode(j->>'prev', 'hex');
        k := j->>'kind';
        h := sha256(convert_to(line, 'UTF8'));
        IF tail.seq IS NULL THEN
            IF k <> 'launch' OR s <> 1 OR pv <> decode(repeat('00', 32), 'hex') THEN
                RAISE EXCEPTION 'chain break at %: an empty journal starts with a launch', s
                    USING ERRCODE = 'FB003';
            END IF;
        ELSE
            IF s <> tail.seq + 1 OR pv <> tail.hash THEN
                RAISE EXCEPTION 'chain break at %: does not follow %', s, tail.seq
                    USING ERRCODE = 'FB003';
            END IF;
            IF k = 'launch' THEN
                RAISE EXCEPTION 'chain break at %: a launch after the first record', s
                    USING ERRCODE = 'FB003';
            ELSIF k = 'region_loss_recovery' THEN
                IF g = tail.generation
                    OR decode(j->'body'->>'parent_gen', 'hex') <> tail.generation
                    OR (j->'body'->>'parent_seq')::bigint <> tail.seq
                    OR decode(j->'body'->>'parent_hash', 'hex') <> tail.hash THEN
                    RAISE EXCEPTION 'chain break at %: a recovery must start a new generation from the tail', s
                        USING ERRCODE = 'FB003';
                END IF;
            ELSIF g <> tail.generation THEN
                RAISE EXCEPTION 'chain break at %: only a recovery changes generation', s
                    USING ERRCODE = 'FB003';
            END IF;
        END IF;
        INSERT INTO journal (seq, generation, line, hash, epoch) VALUES (s, g, line, h, p_epoch);
        tail := ROW(s, g, line, h, p_epoch);
    END LOOP;
END;
$$;

CREATE FUNCTION fbx_define_segment(p_epoch bigint, p_first bigint, p_last bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    due bigint;
    n bigint;
    gens bigint;
    g bytea;
    h bytea;
BEGIN
    PERFORM fbx_check_lease(p_epoch);
    SELECT last + 1 INTO due FROM segment ORDER BY first DESC LIMIT 1;
    IF due IS NULL THEN
        SELECT min(seq) INTO due FROM journal;
    END IF;
    IF due IS DISTINCT FROM p_first OR p_last < p_first THEN
        RAISE EXCEPTION 'chain break: a segment % to % does not follow the last one', p_first, p_last
            USING ERRCODE = 'FB003';
    END IF;
    SELECT count(*), count(DISTINCT generation) INTO n, gens
    FROM journal WHERE seq BETWEEN p_first AND p_last;
    IF n <> p_last - p_first + 1 OR gens <> 1 THEN
        RAISE EXCEPTION 'chain break: records % to % are not all present in one generation', p_first, p_last
            USING ERRCODE = 'FB003';
    END IF;
    SELECT generation, hash INTO g, h FROM journal WHERE seq = p_last;
    INSERT INTO segment (first, last, generation, end_hash, epoch) VALUES (p_first, p_last, g, h, p_epoch);
END;
$$;

REVOKE ALL ON lease, journal, segment FROM PUBLIC;
REVOKE ALL ON FUNCTION fbx_check_lease(bigint), fbx_acquire(text, bigint), fbx_renew(bigint, bigint),
    fbx_append(bigint, text[]), fbx_define_segment(bigint, bigint, bigint) FROM PUBLIC;

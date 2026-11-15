-- The primary key provides the ordered scan. Stop fetching as soon as the next
-- record cannot belong to this segment, even if the generation continues.
CREATE FUNCTION public.fbx_generation_end(p_first bigint, p_max bigint) RETURNS bigint
LANGUAGE plpgsql STABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    r record;
    g bytea;
    total bigint := 0;
    result bigint := NULL;
BEGIN
    FOR r IN SELECT seq, generation, octet_length(line) AS line_bytes
             FROM public.journal WHERE seq >= p_first ORDER BY seq
    LOOP
        IF result IS NULL THEN
            IF r.seq <> p_first THEN RETURN NULL; END IF;
            g := r.generation;
        ELSIF r.generation <> g THEN
            EXIT;
        END IF;
        total := total + r.line_bytes::bigint + 1;
        IF total + 150 + length(p_first::text) + length(r.seq::text) > p_max THEN
            EXIT;
        END IF;
        result := r.seq;
    END LOOP;
    RETURN result;
END;
$$;

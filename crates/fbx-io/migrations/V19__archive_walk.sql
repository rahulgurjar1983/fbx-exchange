ALTER TABLE public.segment ADD COLUMN defined_at timestamptz NOT NULL DEFAULT public.fbx_now();

CREATE TABLE public.archive_walk (
    id smallint PRIMARY KEY CHECK (id = 1),
    through bigint NOT NULL CHECK (through >= 0),
    through_generation bytea CHECK (octet_length(through_generation) = 16),
    through_hash bytea CHECK (octet_length(through_hash) = 32),
    breach_first bigint,
    breach_generation bytea CHECK (octet_length(breach_generation) = 16),
    breach text,
    epoch bigint NOT NULL CHECK (epoch >= 0),
    CHECK ((through = 0) = (through_hash IS NULL) AND (through_hash IS NULL) = (through_generation IS NULL)),
    CHECK ((breach IS NULL) = (breach_first IS NULL) AND (breach IS NULL) = (breach_generation IS NULL))
);

INSERT INTO public.archive_walk (id, through, epoch) VALUES (1, 0, 0);

CREATE FUNCTION public.fbx_note_walk(
    p_epoch bigint,
    p_through bigint,
    p_hash bytea,
    p_breach_first bigint,
    p_breach_generation bytea,
    p_breach text
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    w public.archive_walk%ROWTYPE;
    s public.segment%ROWTYPE;
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    SELECT * INTO w FROM public.archive_walk WHERE id = 1 FOR UPDATE;
    IF p_through < w.through THEN
        RAISE EXCEPTION 'chain break: the archive walk moves only forward, not from % to %', w.through, p_through
            USING ERRCODE = 'FB003';
    END IF;
    IF p_through > 0 THEN
        SELECT * INTO s FROM public.segment WHERE last = p_through;
        IF s.first IS NULL OR s.end_hash IS DISTINCT FROM p_hash THEN
            RAISE EXCEPTION 'chain break: the archive walk names % and a hash that are not a segment end', p_through
                USING ERRCODE = 'FB003';
        END IF;
    END IF;
    IF (p_breach IS NULL) <> (p_breach_first IS NULL) OR (p_breach IS NULL) <> (p_breach_generation IS NULL) THEN
        RAISE EXCEPTION 'chain break: a breach names its segment' USING ERRCODE = 'FB003';
    END IF;
    UPDATE public.archive_walk
    SET through = p_through,
        through_generation = s.generation,
        through_hash = CASE WHEN p_through > 0 THEN p_hash END,
        breach_first = coalesce(w.breach_first, p_breach_first),
        breach_generation = CASE WHEN w.breach IS NULL THEN p_breach_generation ELSE w.breach_generation END,
        breach = coalesce(w.breach, p_breach),
        epoch = p_epoch
    WHERE id = 1;
END;
$$;

REVOKE ALL ON public.archive_walk FROM PUBLIC;
REVOKE ALL ON FUNCTION public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text) FROM PUBLIC;

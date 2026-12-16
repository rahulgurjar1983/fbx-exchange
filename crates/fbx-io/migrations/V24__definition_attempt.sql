CREATE TABLE public.definition_attempt (
    id smallint PRIMARY KEY CHECK (id = 1),
    first bigint NOT NULL CHECK (first >= 0),
    last bigint NOT NULL CHECK (last >= first),
    epoch bigint NOT NULL CHECK (epoch >= 0)
);

-- additive: seeds the one row of definition_attempt, a table this migration creates; the
-- previous release never reads or writes it.
INSERT INTO public.definition_attempt (id, first, last, epoch) VALUES (1, 0, 0, 0);

CREATE FUNCTION public.fbx_note_definition_attempt(p_epoch bigint, p_first bigint, p_last bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    a public.definition_attempt%ROWTYPE;
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    IF p_first < 1 OR p_last < p_first THEN
        RAISE EXCEPTION 'chain break: a definition attempt % to % is not a range', p_first, p_last
            USING ERRCODE = 'FB003';
    END IF;
    SELECT * INTO a FROM public.definition_attempt WHERE id = 1 FOR UPDATE;
    UPDATE public.definition_attempt
    SET first = p_first,
        last = CASE WHEN a.first = p_first THEN LEAST(a.last, p_last) ELSE p_last END,
        epoch = p_epoch
    WHERE id = 1;
END;
$$;

-- additive: keeps the new table private, as V19 does for archive_walk; the previous release
-- never reads or writes it.
REVOKE ALL ON public.definition_attempt FROM PUBLIC;
REVOKE ALL ON FUNCTION public.fbx_note_definition_attempt(bigint, bigint, bigint) FROM PUBLIC;

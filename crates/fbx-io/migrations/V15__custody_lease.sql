CREATE TABLE public.custody_lease (
    id smallint PRIMARY KEY CHECK (id = 1),
    token bigint NOT NULL CHECK (token >= 0),
    holder uuid
);

INSERT INTO public.custody_lease (id, token, holder) VALUES (1, 0, NULL);

CREATE FUNCTION public.fbx_custody_lease(p_epoch bigint, p_holder uuid, p_grant boolean)
RETURNS TABLE (token bigint, holder text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.custody_lease%ROWTYPE;
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    SELECT * INTO STRICT l FROM public.custody_lease WHERE id = 1 FOR UPDATE;
    IF p_grant IS NULL OR (p_grant AND p_holder IS NULL) THEN
        RAISE EXCEPTION 'invalid custody lease operation';
    ELSIF p_grant THEN
        IF l.token = 9223372036854775807 THEN
            RAISE EXCEPTION 'custody token overflow';
        END IF;
        UPDATE public.custody_lease SET token = l.token + 1, holder = p_holder WHERE id = 1
        RETURNING * INTO l;
    ELSIF p_holder IS NOT NULL AND l.holder IS DISTINCT FROM p_holder THEN
        RAISE EXCEPTION 'custody holder mismatch';
    END IF;
    RETURN QUERY SELECT l.token, replace(l.holder::text, '-', '');
END;
$$;

REVOKE ALL ON public.custody_lease FROM PUBLIC;
REVOKE ALL ON FUNCTION public.fbx_custody_lease(bigint, uuid, boolean) FROM PUBLIC;

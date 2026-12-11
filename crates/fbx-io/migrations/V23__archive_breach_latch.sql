CREATE FUNCTION public.fbx_latch_archive_breach(
    p_epoch bigint,
    p_first bigint,
    p_generation bytea,
    p_breach text
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM public.fbx_check_lease(p_epoch);
    UPDATE public.archive_walk
    SET breach_first = p_first, breach_generation = p_generation, breach = p_breach, epoch = p_epoch
    WHERE id = 1 AND breach IS NULL;
END;
$$;

REVOKE ALL ON FUNCTION public.fbx_latch_archive_breach(bigint, bigint, bytea, text) FROM PUBLIC;

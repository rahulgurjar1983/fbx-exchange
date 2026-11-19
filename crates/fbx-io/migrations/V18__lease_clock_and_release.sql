CREATE FUNCTION public.fbx_now() RETURNS timestamptz
LANGUAGE sql VOLATILE AS $$
    SELECT pg_catalog.clock_timestamp()
$$;

REVOKE ALL ON FUNCTION public.fbx_now() FROM PUBLIC;

CREATE OR REPLACE FUNCTION public.fbx_check_lease(p_epoch bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR SHARE;
    IF l.epoch IS DISTINCT FROM p_epoch OR NOT (l.expires_at > public.fbx_now()) THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
END;
$$;

CREATE OR REPLACE FUNCTION public.fbx_acquire(p_holder text, p_ttl_ms bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1;
    IF l.expires_at > public.fbx_now() THEN
        RAISE EXCEPTION 'held by %', l.holder USING ERRCODE = 'FB001';
    END IF;
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR UPDATE;
    IF l.expires_at > public.fbx_now() THEN
        RAISE EXCEPTION 'held by %', l.holder USING ERRCODE = 'FB001';
    END IF;
    UPDATE public.lease
    SET epoch = l.epoch + 1,
        holder = p_holder,
        expires_at = public.fbx_now() + p_ttl_ms * interval '1 millisecond'
    WHERE id = 1;
    RETURN l.epoch + 1;
END;
$$;

CREATE OR REPLACE FUNCTION public.fbx_renew(p_epoch bigint, p_ttl_ms bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR UPDATE;
    IF l.epoch IS DISTINCT FROM p_epoch OR NOT (l.expires_at > public.fbx_now()) THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
    UPDATE public.lease SET expires_at = public.fbx_now() + p_ttl_ms * interval '1 millisecond'
    WHERE id = 1;
END;
$$;

CREATE FUNCTION public.fbx_release(p_epoch bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    l public.lease%ROWTYPE;
BEGIN
    SELECT * INTO l FROM public.lease WHERE id = 1 FOR UPDATE;
    IF l.epoch IS DISTINCT FROM p_epoch OR NOT (l.expires_at > public.fbx_now()) THEN
        RAISE EXCEPTION 'fenced: epoch % is not the live lease', p_epoch USING ERRCODE = 'FB002';
    END IF;
    UPDATE public.lease SET expires_at = '-infinity' WHERE id = 1;
END;
$$;

REVOKE ALL ON FUNCTION public.fbx_release(bigint) FROM PUBLIC;

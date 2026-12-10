CREATE TEMP TABLE append_cases (id integer PRIMARY KEY, lines text[]);
CREATE TEMP TABLE append_differences (id integer, v21 text, v22 text);
CREATE TEMP TABLE append_counts (compared integer, v21_accepted integer, v21_accepted_multi integer);

CREATE PROCEDURE pg_temp.compare_appends(p_epoch bigint, p_tail bigint)
LANGUAGE plpgsql AS $$
DECLARE
    c record;
    old_state text;
    old_message text;
    old_rows text[];
    new_state text;
    new_message text;
    new_rows text[];
    compared integer := 0;
    accepted integer := 0;
    accepted_multi integer := 0;
BEGIN
    FOR c IN SELECT * FROM pg_temp.append_cases ORDER BY id LOOP
        old_state := NULL;
        old_message := NULL;
        old_rows := NULL;
        BEGIN
            PERFORM public.fbx_append_reference(p_epoch, c.lines);
            SELECT array_agg(ROW(seq, encode(generation, 'hex'), encode(hash, 'hex'), kind, epoch, line)::text
                             ORDER BY seq)
            INTO old_rows FROM public.journal WHERE seq > p_tail;
        EXCEPTION WHEN others THEN
            GET STACKED DIAGNOSTICS old_state = RETURNED_SQLSTATE, old_message = MESSAGE_TEXT;
        END;
        ROLLBACK;
        IF old_state IS NULL THEN
            accepted := accepted + 1;
            IF cardinality(old_rows) > 1 THEN
                accepted_multi := accepted_multi + 1;
            END IF;
        END IF;
        new_state := NULL;
        new_message := NULL;
        new_rows := NULL;
        BEGIN
            PERFORM public.fbx_append(p_epoch, c.lines);
            SELECT array_agg(ROW(seq, encode(generation, 'hex'), encode(hash, 'hex'), kind, epoch, line)::text
                             ORDER BY seq)
            INTO new_rows FROM public.journal WHERE seq > p_tail;
        EXCEPTION WHEN others THEN
            GET STACKED DIAGNOSTICS new_state = RETURNED_SQLSTATE, new_message = MESSAGE_TEXT;
        END;
        ROLLBACK;
        compared := compared + 1;
        IF ROW(old_state, old_message, old_rows) IS DISTINCT FROM ROW(new_state, new_message, new_rows) THEN
            INSERT INTO pg_temp.append_differences VALUES
                (c.id, ROW(old_state, old_message, left(old_rows::text, 300))::text,
                       ROW(new_state, new_message, left(new_rows::text, 300))::text);
            COMMIT;
        END IF;
    END LOOP;
    INSERT INTO pg_temp.append_counts VALUES (compared, accepted, accepted_multi);
END;
$$;

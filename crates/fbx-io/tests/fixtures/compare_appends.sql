CREATE TEMP TABLE append_cases (id integer PRIMARY KEY, lines text[]);
CREATE TEMP TABLE append_differences (id integer, v21 text, v22 text);
CREATE TEMP TABLE append_counts (compared integer, v21_accepted integer);

CREATE PROCEDURE pg_temp.compare_appends(p_epoch bigint, p_tail bigint)
LANGUAGE plpgsql AS $$
DECLARE
    c record;
    old_state text;
    old_message text;
    old_lines text[];
    new_state text;
    new_message text;
    new_lines text[];
    compared integer := 0;
    accepted integer := 0;
BEGIN
    FOR c IN SELECT * FROM pg_temp.append_cases ORDER BY id LOOP
        old_state := NULL;
        old_message := NULL;
        old_lines := NULL;
        BEGIN
            PERFORM public.fbx_append_reference(p_epoch, c.lines);
            SELECT array_agg(line ORDER BY seq) INTO old_lines FROM public.journal WHERE seq > p_tail;
        EXCEPTION WHEN others THEN
            GET STACKED DIAGNOSTICS old_state = RETURNED_SQLSTATE, old_message = MESSAGE_TEXT;
        END;
        ROLLBACK;
        IF old_state IS NULL THEN
            accepted := accepted + 1;
        END IF;
        new_state := NULL;
        new_message := NULL;
        new_lines := NULL;
        BEGIN
            PERFORM public.fbx_append(p_epoch, c.lines);
            SELECT array_agg(line ORDER BY seq) INTO new_lines FROM public.journal WHERE seq > p_tail;
        EXCEPTION WHEN others THEN
            GET STACKED DIAGNOSTICS new_state = RETURNED_SQLSTATE, new_message = MESSAGE_TEXT;
        END;
        ROLLBACK;
        compared := compared + 1;
        IF ROW(old_state, old_message, old_lines) IS DISTINCT FROM ROW(new_state, new_message, new_lines) THEN
            INSERT INTO pg_temp.append_differences VALUES
                (c.id, ROW(old_state, old_message, left(old_lines::text, 300))::text,
                       ROW(new_state, new_message, left(new_lines::text, 300))::text);
            COMMIT;
        END IF;
    END LOOP;
    INSERT INTO pg_temp.append_counts VALUES (compared, accepted);
END;
$$;

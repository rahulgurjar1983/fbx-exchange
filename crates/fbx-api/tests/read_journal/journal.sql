INSERT INTO journal (seq, generation, line, hash, epoch)
SELECT seq, decode('6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071', 'hex'), line, sha256(seq::text::bytea), 1
FROM (
    SELECT n * 2 + 1 AS seq,
        '{"kind":"outcome","account":null,"time":"' ||
        to_char($1::text::timestamp + (n / 5000 - 200) * interval '1 hour', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') ||
        '","body":{"result":"no_trade"}}' AS line
    FROM generate_series(500, 1001499) AS batches(n)
    WHERE n % 10000 NOT IN (500, 501, 502)
    UNION ALL
    SELECT n * 2 + slot,
        jsonb_build_object(
            'seq', n * 2 + slot,
            'gen', '6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071',
            'kind', CASE WHEN slot < 2 THEN 'order_accepted' WHEN slot = 2 THEN 'seal' WHEN slot = 3 THEN 'outcome' ELSE 'fill' END,
            'account', CASE WHEN slot IN (0, 4) THEN lpad('1', 32, '0') WHEN slot IN (1, 5) THEN lpad('2', 32, '0') END,
            'time', to_char($1::text::timestamp + (n / 5000 - 200) * interval '1 hour', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'body', CASE
                WHEN slot < 2 THEN jsonb_build_object('side', CASE WHEN slot = 0 THEN 'buy' ELSE 'sell' END,
                    'lots', 1, 'reference', 10000001)
                WHEN slot = 2 THEN jsonb_build_object('reference', 10000001)
                WHEN slot = 3 THEN jsonb_build_object('result', 'clear', 'price', 10000000, 'volume', '1',
                    'batch_seq', n * 2 + 2, 'batch_gen', '6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071')
                ELSE jsonb_build_object('order', n * 2 + slot - 4, 'price', 10000000, 'lots', 1, 'fee', 0)
            END
        )::text
    FROM generate_series(500, 1001499, 10000) AS batches(n)
    CROSS JOIN (VALUES (0), (1), (2), (3), (4), (5)) AS slots(slot)
) AS records;

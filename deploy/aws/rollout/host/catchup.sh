set -euo pipefail
q() { docker exec -i -u postgres fbx-postgres-1 psql -X -At -F ' ' -v ON_ERROR_STOP=1 -d journal | grep -vxE 'BEGIN|COMMIT'; }
echo "T $(date -u +%FT%T.%3NZ)"
q <<'SQL'
BEGIN READ ONLY;
SELECT 'EPOCH ' || epoch || ' first_seq ' || (SELECT min(seq) FROM journal j WHERE j.epoch = l.epoch) FROM lease l;
SELECT 'FIRST_KINDS ' || string_agg(kind || ':' || n, ' ' ORDER BY f) FROM (SELECT kind, count(*) n, min(seq) f FROM journal WHERE epoch = (SELECT epoch FROM lease) AND seq < (SELECT min(seq) FROM journal WHERE epoch = (SELECT epoch FROM lease)) + 400 GROUP BY kind) k;
WITH s AS (SELECT seq, xmin::text AS x FROM journal WHERE epoch = (SELECT epoch FROM lease) AND kind = 'seal_skipped' AND seq < (SELECT min(seq) FROM journal WHERE epoch = (SELECT epoch FROM lease)) + 5000)
SELECT 'XMIN ' || x || ' rows ' || count(*) || ' seq ' || min(seq) || '..' || max(seq) FROM s GROUP BY x ORDER BY min(seq);
WITH s AS (SELECT xmin::text AS x FROM journal WHERE epoch = (SELECT epoch FROM lease) AND kind = 'seal_skipped' AND seq < (SELECT min(seq) FROM journal WHERE epoch = (SELECT epoch FROM lease)) + 5000)
SELECT 'CATCHUP seal_skipped ' || count(*) || ' in ' || count(DISTINCT x) || ' transactions, max per transaction ' || coalesce((SELECT max(c) FROM (SELECT count(*) c FROM s GROUP BY x) t), 0) FROM s;
COMMIT;
SQL

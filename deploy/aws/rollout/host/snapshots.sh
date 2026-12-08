set -euo pipefail
q() { docker exec -i -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal | grep -vxE 'BEGIN|COMMIT'; }
echo "T $(date -u +%FT%T.%3NZ)"
q <<'SQL'
BEGIN READ ONLY;
SELECT 'HEAD ' || (SELECT seq FROM journal ORDER BY seq DESC LIMIT 1);
SELECT 'NEWEST_SNAPSHOT seq ' || seq || ' time ' || (line::jsonb->>'time') || ' epoch ' || epoch FROM journal WHERE kind = 'snapshot' ORDER BY seq DESC LIMIT 1;
SELECT 'SNAPSHOTS_LAST_3 ' || string_agg(seq::text || '@' || substr(line::jsonb->>'time', 12, 8), ' ' ORDER BY seq) FROM (SELECT seq, line FROM journal WHERE kind = 'snapshot' ORDER BY seq DESC LIMIT 3) s;
COMMIT;
SQL
echo "EXCH $(docker inspect -f 'started={{.State.StartedAt}} restarts={{.RestartCount}}' fbx-exchange-1)"
logs="$(docker logs -t fbx-exchange-1 2>&1)"
echo "SNAPSHOT_LOG_LINES:"
grep -iE 'snapshot' <<<"$logs" | tail -5 || true
echo "EXCH_LOG_LINES $(grep -c '' <<<"$logs" || true)"
echo DONE

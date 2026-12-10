set -euo pipefail
q() { docker exec -i -u postgres fbx-postgres-1 psql -X -At -F '|' -v ON_ERROR_STOP=1 -d journal; }
echo "T $(date -u +%FT%T.%3NZ)"
q <<'SQL'
BEGIN READ ONLY;
SELECT 'J_HEAD ' || (SELECT seq FROM journal ORDER BY seq DESC LIMIT 1);
SELECT 'SNAPSHOT_SEQ ' || coalesce((SELECT seq FROM journal WHERE kind = 'snapshot' ORDER BY seq DESC LIMIT 1)::text, 'none');
SELECT 'LEASE ' || epoch || '|' || holder FROM lease;
SELECT 'STAT journal seq_scan ' || seq_scan || ' seq_tup_read ' || seq_tup_read || ' idx_scan ' || coalesce(idx_scan, 0) || ' n_live_tup ' || n_live_tup FROM pg_stat_user_tables WHERE relname = 'journal';
SELECT 'PG_START ' || pg_postmaster_start_time();
SELECT 'REFINERY ' || string_agg(version::text, ',' ORDER BY version) FROM refinery_schema_history;
COMMIT;
SQL
echo "EXCH $(docker inspect -f '{{.Config.Image}} {{.State.StartedAt}} restarts={{.RestartCount}}' fbx-exchange-1)"
echo DONE

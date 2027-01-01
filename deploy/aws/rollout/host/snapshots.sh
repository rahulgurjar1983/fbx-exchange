set -euo pipefail
journal_exclude_dump
echo "T $(date -u +%FT%T.%3NZ)"
journal_read snapshots | sed '/^$/d'
echo "EXCH $(docker inspect -f 'started={{.State.StartedAt}} restarts={{.RestartCount}}' fbx-exchange-1)"
logs="$(docker logs -t fbx-exchange-1 2>&1)"
echo "SNAPSHOT_LOG_LINES:"
grep -iE 'snapshot' <<<"$logs" || true
echo "EXCH_LOG_LINES $(grep -c '' <<<"$logs" || true)"
echo DONE

set -uo pipefail
d="$(cd "$(dirname "$0")" && pwd)"; W="$d/warm.sh"; L="$d/watch.log"
log() { echo "$(date -u +%FT%T.%3NZ) $*" >> "$L"; }
seqscan() { docker exec -u postgres fbx-postgres-1 psql -X -At -d journal -c "SELECT seq_scan || ' seq_tup_read ' || seq_tup_read FROM pg_stat_user_tables WHERE relname = 'journal'" </dev/null 2>&1 | head -1; }
log "WATCH armed; unit $(systemctl is-active fbx-pilot)"
bash "$W" full >> "$d/keepwarm.log" 2>&1
n=0
while [ "$(systemctl is-active fbx-pilot)" = active ]; do
  n=$((n+1))
  if [ $((n % 6)) = 0 ]; then bash "$W" quick >> "$d/keepwarm.log" 2>&1; echo "$(date -u +%FT%T.%3NZ) SEQSCAN $(seqscan)" >> "$d/keepwarm.log"; fi
  sleep 1
done
bash "$W" quick >> "$d/keepwarm.log" 2>&1 || true
log "UNIT left active: $(systemctl is-active fbx-pilot); last keep-warm pass done; last SEQSCAN line: $(grep SEQSCAN "$d/keepwarm.log" | tail -1)"
tleft=$(date -u +%FT%TZ); end=$(( $(date +%s) + 300 )); last=""; lastrc=""; first200=""; measured=""; rewarm=0
while [ "$(date +%s)" -lt $end ]; do
  ex=$(docker inspect -f '{{.State.Status}} started={{.State.StartedAt}} restarts={{.RestartCount}}' fbx-exchange-1 2>/dev/null || echo absent)
  pid=$(docker inspect -f '{{.State.Pid}}' fbx-net-1 2>/dev/null || echo 0)
  code=000; [ "${pid:-0}" != 0 ] && code=$(nsenter -t "$pid" -n curl -s -o /dev/null --max-time 1 -w '%{http_code}' http://127.0.0.1:8080/v1/markets 2>/dev/null || echo 000)
  now="exch=[$ex] markets=$code unit=$(systemctl is-active fbx-pilot)"
  [ "$now" != "$last" ] && { log "$now"; last="$now"; }
  if [ -z "$measured" ] && [ "$(docker inspect -f '{{.State.Health.Status}}' fbx-postgres-1 2>/dev/null)" = healthy ] && [[ "$(docker inspect -f '{{.State.StartedAt}}' fbx-postgres-1 2>/dev/null)" > "$tleft" ]]; then
    bash "$W" measure >> "$L" 2>&1; measured=1
  fi
  rc=$(echo "$ex" | sed -nE 's/.*restarts=([0-9]+).*/\1/p')
  if [ -n "$rc" ] && [ -n "$lastrc" ] && [ "$rc" -gt "$lastrc" ]; then log "EXCHANGE RESTARTED ($lastrc -> $rc): re-warm indexes now"; bash "$W" indexes >> "$L" 2>&1; rewarm=$((rewarm+1)); fi
  [ -n "$rc" ] && lastrc=$rc
  [ -z "$first200" ] && [ "$code" = 200 ] && { first200=1; log "FIRST markets 200 (exchange $ex)"; }
  sleep 0.25
done
log "WATCH end; rewarms=$rewarm; SEQSCAN $(seqscan)"

set -euo pipefail
watch_armed_max_s=1800
watch_after_s=300
d="$(cd "$(dirname "$0")" && pwd)"; W="$d/warm.sh"; L="$d/watch.log"; P="$d/watch.pid"
log() { echo "$(date -u +%FT%T.%3NZ) $*" >> "$L"; }
if [ "${1:-}" = stop ]; then
  if [ -f "$P" ]; then
    p="$(cat "$P")"
    if [[ "$p" =~ ^[0-9]+$ ]] && [ -r "/proc/$p/cmdline" ] && tr '\0' ' ' < "/proc/$p/cmdline" | grep -qF watch.sh; then
      kill -TERM -- "-$p" 2>/dev/null || kill -TERM "$p"
      log "WATCH stopped by the rollout command"
    fi
    rm -f "$P"
  fi
  echo DONE
  exit 0
fi
[ -z "${1:-}" ] || { echo "usage: watch.sh [stop]" >&2; exit 1; }
echo "$$" > "$P"
trap 'rm -f "$P"' EXIT
seqscan() { docker exec -u postgres fbx-postgres-1 psql -X -At -d journal -c "SELECT seq_scan || ' seq_tup_read ' || seq_tup_read FROM pg_stat_user_tables WHERE relname = 'journal'" </dev/null 2>&1 | head -1 || true; }
unit() { systemctl is-active fbx-pilot || true; }
warm() { bash "$W" "$1" >> "$2" 2>&1 || log "warm.sh $1 exited $?"; }
armed_exchange="$(docker inspect -f '{{.State.StartedAt}}' fbx-exchange-1)" || { log "WATCH not armed: fbx-exchange-1 is not there"; exit 1; }
armed_postgres="$(docker inspect -f '{{.State.StartedAt}}' fbx-postgres-1)" || { log "WATCH not armed: fbx-postgres-1 is not there"; exit 1; }
log "WATCH armed; unit $(unit); exchange started=$armed_exchange; postgres started=$armed_postgres; bound ${watch_armed_max_s} s armed, ${watch_after_s} s after the exchange restarts or the unit leaves active"
warm full "$d/keepwarm.log"
n=0
armed_end=$(( $(date +%s) + watch_armed_max_s ))
restarted() {
  local now
  now="$(docker inspect -f '{{.State.StartedAt}}' fbx-exchange-1 2>/dev/null || true)"
  [ -n "$now" ] && [ "$now" != "$armed_exchange" ]
}
while :; do
  u="$(unit)"
  if [ "$u" != active ]; then
    log "UNIT left active: $u"
    break
  fi
  if restarted; then
    log "EXCHANGE restarted: $(docker inspect -f '{{.State.StartedAt}}' fbx-exchange-1 2>/dev/null || true)"
    break
  fi
  if [ "$(date +%s)" -ge "$armed_end" ]; then
    log "WATCH timeout: the unit stayed active and the exchange did not restart for ${watch_armed_max_s} s after the watcher was armed; no restart seen"
    exit 0
  fi
  n=$((n+1))
  if [ $((n % 6)) = 0 ]; then warm quick "$d/keepwarm.log"; echo "$(date -u +%FT%T.%3NZ) SEQSCAN $(seqscan)" >> "$d/keepwarm.log"; fi
  sleep 1
done
warm quick "$d/keepwarm.log"
log "last keep-warm pass done; last SEQSCAN line: $(grep SEQSCAN "$d/keepwarm.log" | tail -1 || true)"
end=$(( $(date +%s) + watch_after_s )); last=""; lastrc=""; first200=""; measured=""; rewarm=0
while [ "$(date +%s)" -lt $end ]; do
  ex=$(docker inspect -f '{{.State.Status}} started={{.State.StartedAt}} restarts={{.RestartCount}}' fbx-exchange-1 2>/dev/null || echo absent)
  pid=$(docker inspect -f '{{.State.Pid}}' fbx-net-1 2>/dev/null || echo 0)
  code=000; if [ "${pid:-0}" != 0 ]; then code=$(nsenter -t "$pid" -n curl -s -o /dev/null --max-time 1 -w '%{http_code}' http://127.0.0.1:8080/v1/markets 2>/dev/null) || true; fi
  [[ "$code" =~ ^[0-9]{3}$ ]] || code=000
  started=$(sed -nE 's/.*started=([^ ]+).*/\1/p' <<<"$ex")
  now="exch=[$ex] markets=$code unit=$(unit)"
  if [ "$now" != "$last" ]; then log "$now"; last="$now"; fi
  if [ -z "$measured" ] && [ "$(docker inspect -f '{{.State.Health.Status}}' fbx-postgres-1 2>/dev/null || true)" = healthy ] && pg_started="$(docker inspect -f '{{.State.StartedAt}}' fbx-postgres-1 2>/dev/null || true)" && [ -n "$pg_started" ] && [ "$pg_started" != "$armed_postgres" ]; then
    warm measure "$L"; measured=1
  fi
  rc=$(sed -nE 's/.*restarts=([0-9]+).*/\1/p' <<<"$ex")
  if [ -n "$rc" ] && [ -n "$lastrc" ] && [ "$rc" -gt "$lastrc" ]; then log "EXCHANGE RESTARTED ($lastrc -> $rc): re-warm indexes now"; warm indexes "$L"; rewarm=$((rewarm+1)); fi
  if [ -n "$rc" ]; then lastrc=$rc; fi
  if [ -z "$first200" ] && [ "$code" = 200 ] && [ -n "$started" ] && [ "$started" != "$armed_exchange" ]; then first200=1; log "FIRST markets 200 (exchange $ex)"; fi
  sleep 0.25
done
log "WATCH end; rewarms=$rewarm; SEQSCAN $(seqscan)"

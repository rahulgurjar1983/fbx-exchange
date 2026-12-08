set -euo pipefail
umask 077
id="${1:?usage: backup.sh <rollout id> <last seq already copied>}"
from="${2:?usage: backup.sh <rollout id> <last seq already copied>}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes" >&2; exit 1; }
[[ "$from" =~ ^[0-9]+$ ]] || { echo "the first seq is a whole number" >&2; exit 1; }
d="/var/backups/fbx-$id"
bad=0
mkdir -p "$d"
chmod 700 "$d"
pg() { docker exec -i -u postgres fbx-postgres-1 "$@"; }
lease() { pg psql -X -At -d journal -c "SELECT epoch || '|' || holder FROM lease" </dev/null; }
restarts() { docker inspect -f '{{.RestartCount}}' fbx-exchange-1; }
ok() { echo "BACKUP_CHECK $1 ok ${*:2}"; }
no() { echo "BACKUP_CHECK $1 FAIL ${*:2}"; bad=1; }
lease0="$(lease)"
restarts0="$(restarts)"
echo "T0 $(date -u +%FT%T.%3NZ) lease $lease0 restarts $restarts0"
start="$(date +%s.%N)"
for db in identity kratos; do
  pg nice -n 19 ionice -c 3 pg_dump -Fc -d "$db" </dev/null > "$d/$db.dump"
  tables="$(pg pg_restore -l < "$d/$db.dump" | grep -c 'TABLE DATA' || true)"
  if [ "$tables" -gt 0 ] && [ -s "$d/$db.dump" ]; then ok "${db}_dump" tables "$tables"; else no "${db}_dump" tables "$tables"; fi
done
pg nice -n 19 ionice -c 3 pg_dump -Fc -Z 1 -d journal --exclude-table-data=journal </dev/null > "$d/journal-except-journal-rows.dump"
if [ -s "$d/journal-except-journal-rows.dump" ]; then ok journal_dump bytes "$(stat -c %s "$d/journal-except-journal-rows.dump")"; else no journal_dump empty; fi
pg nice -n 19 ionice -c 3 psql -X -v ON_ERROR_STOP=1 -d journal -c "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > $from ORDER BY seq) TO STDOUT" </dev/null > "$d/journal-rows-from-$from.copy"
first="$(head -1 "$d/journal-rows-from-$from.copy" | cut -f1)"
prev="$(pg psql -X -At -d journal -c "SELECT (line::jsonb)->>'prev' FROM journal WHERE seq = $((from + 1))" </dev/null)"
hash="$(pg psql -X -At -d journal -c "SELECT encode(hash, 'hex') FROM journal WHERE seq = $from" </dev/null)"
if [ "$first" = "$((from + 1))" ] && [ -n "$hash" ] && [ "$prev" = "$hash" ]; then ok journal_rows_first seq "$first" prev_matches yes; else no journal_rows_first seq "$first" prev "$prev" hash "$hash"; fi
pg psql -X -At -d journal -c "SELECT pg_get_functiondef('public.fbx_append(bigint,text[])'::regprocedure)" </dev/null > "$d/fbx_append-current.sql"
if [ -s "$d/fbx_append-current.sql" ]; then ok function_saved lines "$(wc -l < "$d/fbx_append-current.sql")"; else no function_saved empty; fi
cp /opt/fbx/deploy/Caddyfile.pilot "$d/Caddyfile.pilot"
cp /opt/fbx/deploy/kratos/kratos.yml "$d/kratos.yml"
grep -E '^FBX_(EXCHANGE|MINIO|CHRONY|FRONT)_IMAGE=' /opt/fbx/host.env > "$d/host-image-lines.env"
docker ps -a --format '{{.Names}}' | sort | while read -r c; do echo "$c $(docker inspect -f '{{.Config.Image}} {{.Image}}' "$c")"; done > "$d/running-images.txt"
if [ "$(lease)" = "$lease0" ]; then ok lease_unchanged; else no lease_unchanged; fi
if [ "$(restarts)" = "$restarts0" ]; then ok restarts_unchanged; else no restarts_unchanged; fi
[ "$bad" = 0 ] || exit 1
echo "BACKUP_DONE dir $d rows $(wc -l < "$d/journal-rows-from-$from.copy") seconds $(awk -v a="$(date +%s.%N)" -v b="$start" 'BEGIN {printf "%.1f", a - b}')"

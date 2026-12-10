set -euo pipefail
shopt -s nullglob
umask 077
usage="usage: backup.sh <rollout id> run|check [first_backup]"
id="${1:?$usage}"
mode="${2:?$usage}"
first="${3:-}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes" >&2; exit 1; }
case "$mode" in run | check) ;; *) echo "$usage" >&2; exit 1 ;; esac
case "$first" in "" | first_backup) ;; *) echo "$usage" >&2; exit 1 ;; esac
dump_max_s=600
dump_kill_after_s=10
backups=/var/backups
d="$backups/fbx-$id"
bad=0
pg() { docker exec -i -u postgres fbx-postgres-1 "$@"; }
sql() { pg psql -X -At -v ON_ERROR_STOP=1 -d journal -c "$1" </dev/null; }
bounded() { pg timeout -k "$dump_kill_after_s" "$dump_max_s" nice -n 19 ionice -c 3 "$@"; }
lease() { sql "SELECT epoch || '|' || holder FROM lease"; }
restarts() { docker inspect -f '{{.RestartCount}}' fbx-exchange-1; }
stop() { echo "BACKUP_PRECHECK FAIL $*"; exit 1; }
ok() { echo "BACKUP_CHECK $1 ok ${*:2}"; }
no() { echo "BACKUP_CHECK $1 FAIL ${*:2}"; bad=1; }
prev_last=""
prev_file=""
for f in "$backups"/fbx-*/journal-rows-from-*.copy; do
  [ -s "$f" ] || continue
  last="$(tail -n 1 "$f" | cut -f1)"
  [[ "$last" =~ ^[0-9]+$ ]] || stop "the last row of $f has no seq"
  if [ -z "$prev_last" ] || [ "$last" -gt "$prev_last" ]; then prev_last="$last"; prev_file="$f"; fi
done
head="$(sql "SELECT max(seq) FROM journal")"
[[ "$head" =~ ^[0-9]+$ ]] || stop "the journal gives no head"
if [ -z "$prev_last" ]; then
  [ "$first" = first_backup ] || stop "no earlier backup under $backups holds journal rows, and the input does not say first_backup"
  from=0
  echo "BACKUP_PLAN previous none from 0 head $head first_backup yes"
else
  [ "$head" -gt "$prev_last" ] || stop "the journal head $head is not past row $prev_last, the last row of $prev_file"
  kept="$(tail -n 1 "$prev_file" | cut -f4 | sed -E 's/^\\+x//')"
  now="$(sql "SELECT encode(hash, 'hex') FROM journal WHERE seq = $prev_last")"
  [ -n "$kept" ] && [ "$kept" = "$now" ] || stop "row $prev_last in $prev_file has hash ${kept:-none}, the journal has ${now:-none}: not this journal"
  from="$prev_last"
  echo "BACKUP_PLAN previous $prev_file last $prev_last from $from head $head previous_matches yes"
fi
pg sh -c 'command -v timeout && command -v ionice && command -v pg_dump' </dev/null >/dev/null || stop "the postgres container lacks timeout, ionice or pg_dump"
echo "BACKUP_TOOLS timeout ionice pg_dump"
if [ "$mode" = check ]; then
  echo "BACKUP_PRECHECK ok"
  echo DONE
  exit 0
fi
mkdir -p "$d"
chmod 700 "$d"
copy="$d/journal-rows-from-$from.copy"
trap 'rm -f "$copy.part"' EXIT
lease0="$(lease)"
restarts0="$(restarts)"
echo "T0 $(date -u +%FT%T.%3NZ) lease $lease0 restarts $restarts0"
start="$(date +%s.%N)"
for db in identity kratos; do
  bounded pg_dump -Fc -d "$db" </dev/null > "$d/$db.dump"
  tables="$(pg pg_restore -l < "$d/$db.dump" | grep -c 'TABLE DATA' || true)"
  if [ "$tables" -gt 0 ] && [ -s "$d/$db.dump" ]; then ok "${db}_dump" tables "$tables"; else no "${db}_dump" tables "$tables"; fi
done
bounded pg_dump -Fc -Z 1 -d journal --exclude-table-data=journal </dev/null > "$d/journal-except-journal-rows.dump"
if [ -s "$d/journal-except-journal-rows.dump" ]; then ok journal_dump bytes "$(stat -c %s "$d/journal-except-journal-rows.dump")"; else no journal_dump empty; fi
bounded psql -X -v ON_ERROR_STOP=1 -d journal -c "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > $from ORDER BY seq) TO STDOUT" </dev/null > "$copy.part"
first_seq="$(head -n 1 "$copy.part" | cut -f1)"
last_seq="$(tail -n 1 "$copy.part" | cut -f1)"
if [ "$from" = 0 ]; then
  want="$(sql "SELECT min(seq) FROM journal")"
  if [ -n "$first_seq" ] && [ "$first_seq" = "$want" ]; then ok journal_rows_first seq "$first_seq" first_row_of_journal yes; else no journal_rows_first seq "$first_seq" want "$want"; fi
else
  prev="$(sql "SELECT (line::jsonb)->>'prev' FROM journal WHERE seq = $((from + 1))")"
  hash="$(sql "SELECT encode(hash, 'hex') FROM journal WHERE seq = $from")"
  if [ "$first_seq" = "$((from + 1))" ] && [ -n "$hash" ] && [ "$prev" = "$hash" ]; then ok journal_rows_first seq "$first_seq" prev_matches yes; else no journal_rows_first seq "$first_seq" prev "$prev" hash "$hash"; fi
fi
[[ "$last_seq" =~ ^[0-9]+$ ]] || no journal_rows_last none
sql "SELECT pg_get_functiondef('public.fbx_append(bigint,text[])'::regprocedure)" > "$d/fbx_append-current.sql"
if [ -s "$d/fbx_append-current.sql" ]; then ok function_saved lines "$(wc -l < "$d/fbx_append-current.sql")"; else no function_saved empty; fi
cp /opt/fbx/deploy/Caddyfile.pilot "$d/Caddyfile.pilot"
cp /opt/fbx/deploy/kratos/kratos.yml "$d/kratos.yml"
grep -E '^FBX_(EXCHANGE|MINIO|CHRONY|FRONT|POSTGRES)_IMAGE=' /opt/fbx/host.env > "$d/host-image-lines.env"
docker ps -a --format '{{.Names}}' | sort | while read -r c; do echo "$c $(docker inspect -f '{{.Config.Image}} {{.Image}}' "$c")"; done > "$d/running-images.txt"
if [ "$(lease)" = "$lease0" ]; then ok lease_unchanged; else no lease_unchanged; fi
if [ "$(restarts)" = "$restarts0" ]; then ok restarts_unchanged; else no restarts_unchanged; fi
[ "$bad" = 0 ] || exit 1
mv "$copy.part" "$copy"
echo "BACKUP_DONE dir $d first $first_seq last $last_seq rows $(wc -l < "$copy") seconds $(awk -v a="$(date +%s.%N)" -v b="$start" 'BEGIN {printf "%.1f", a - b}')"
echo DONE

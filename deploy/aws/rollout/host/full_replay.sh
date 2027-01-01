set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: full_replay.sh <rollout id> <registry>/fbx-exchange@sha256:<digest> <commit>"
[ "$#" = 3 ] || { echo "$usage" >&2; exit 1; }
id="$1"
image="$2"
commit="$3"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes" >&2; exit 1; }
[[ "$image" =~ ^[a-z0-9][a-z0-9.:/-]*/fbx-exchange@sha256:[0-9a-f]{64}$ ]] || { echo "the image is not an fbx-exchange image named by its digest: $image; $usage" >&2; exit 1; }
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || { echo "the commit is not 40 lower-case hex digits: $commit; $usage" >&2; exit 1; }
journal_exclude_dump
copy_max_s=1800
replay_max_s=3600
kill_after_s=10
space_multiple=3
replay_memory=768m
replay_cpus=0.5
replay_pids=256
role_work_mem=4MB
role_statement_s=600
pgc="${FBX_REPLAY_POSTGRES:-fbx-postgres-1}"
export journal_container="$pgc"
[[ "$pgc" =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}$ ]] || { echo "FBX_REPLAY_POSTGRES is not a container name: $pgc" >&2; exit 1; }
pgdata=/var/lib/postgresql/data
read_only="-c default_transaction_read_only=on"
restore_options="-c maintenance_work_mem=64MB -c work_mem=4MB -c statement_timeout=$((copy_max_s * 1000))"
scratch="fbx_replay_${commit:0:12}"
role="${scratch}_reader"
container="fbx-replay-${commit:0:12}"
fail() { echo "FULL_REPLAY FAIL $*" >&2; exit 1; }
for tool in docker timeout awk head od tr; do command -v "$tool" >/dev/null || fail "$tool is required on the host"; done
pg() { docker exec -i -u postgres "$pgc" "$@"; }
admin() { pg psql -X -At -q -v ON_ERROR_STOP=1 -d postgres -c "$1" </dev/null; }
in_scratch() { pg psql -X -At -q -v ON_ERROR_STOP=1 -d "$scratch" -c "$1" </dev/null; }
live() { docker exec -i -u postgres -e "PGOPTIONS=$read_only" "$pgc" psql -X -At -q -v ON_ERROR_STOP=1 -d journal -c "$1" </dev/null; }
as_role() { PGPASSWORD="$password" docker exec -i -u postgres -e PGPASSWORD "$pgc" psql -X -At -q -v ON_ERROR_STOP=1 -h 127.0.0.1 -U "$role" -d "$1" -c "$2" </dev/null; }
pg sh -c 'command -v psql && command -v pg_dump && command -v pg_restore && command -v timeout && command -v nice && command -v ionice && command -v df' </dev/null >/dev/null \
  || fail "the postgres container lacks psql, pg_dump, pg_restore, timeout, nice, ionice or df"
docker image inspect "$image" >/dev/null 2>&1 || fail "the image $image is not on the host; the rollout pulls the release's image at U4"
[ "$(admin "SELECT count(*) FROM pg_database WHERE datname = '$scratch'")" = 0 ] \
  || fail "a database $scratch is already there, left by an earlier run; check it is a replay copy and drop it by hand (DROP DATABASE $scratch WITH (FORCE)), then run again"
[ "$(admin "SELECT count(*) FROM pg_roles WHERE rolname = '$role'")" = 0 ] \
  || fail "a role $role is already there, left by an earlier run; drop it by hand (DROP ROLE $role), then run again"
[ -z "$(docker ps -aq --filter "name=^${container}\$")" ] || fail "a container $container is already there, left by an earlier run; remove it by hand (docker rm -f $container), then run again"
size="$(live "SELECT pg_database_size('journal')")"
wal="$(admin "SELECT coalesce(sum(size), 0) FROM pg_ls_waldir()")"
free_kb="$(pg df -Pk "$pgdata" | awk 'NR == 2 { print $4 }')"
[[ "$size" =~ ^[0-9]+$ && "$wal" =~ ^[0-9]+$ && "$free_kb" =~ ^[0-9]+$ ]] || fail "no journal size ($size), WAL size ($wal) or free disk ($free_kb KB) reading"
need=$((space_multiple * (size + wal)))
[ "$((free_kb * 1024))" -ge "$need" ] || fail "the postgres data disk has $free_kb KB free, not at least three times the journal's $size bytes plus the WAL's $wal ($need bytes)"
before="$(journal_read head)"
[[ "$before" =~ ^[1-9][0-9]*$ ]] || fail "the journal gives no head ($before)"
dropped() {
  local bad=0
  docker rm -f "$container" >/dev/null 2>&1 || true
  [ -z "$(docker ps -aq --filter "name=^${container}\$")" ] || bad=1
  admin "DROP DATABASE IF EXISTS $scratch WITH (FORCE)" || bad=1
  admin "DROP ROLE IF EXISTS $role" || bad=1
  [ "$(admin "SELECT count(*) FROM pg_database WHERE datname = '$scratch'")" = 0 ] || bad=1
  [ "$(admin "SELECT count(*) FROM pg_roles WHERE rolname = '$role'")" = 0 ] || bad=1
  return "$bad"
}
on_exit() {
  local rc=$?
  trap - EXIT
  set +e
  dropped || { echo "FULL_REPLAY FAIL the scratch database $scratch, the role $role or the container $container could not be removed; remove them by hand" >&2; exit 1; }
  exit "$rc"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
admin "CREATE DATABASE $scratch"
admin "REVOKE ALL ON DATABASE $scratch FROM PUBLIC"
heavy_start full-replay stop
copy_started="$(date +%s)"
docker exec -u postgres -e "PGOPTIONS=$read_only" "$pgc" timeout -k "$kill_after_s" "$copy_max_s" nice -n 19 ionice -c 3 \
  pg_dump -Fc -Z 1 --exclude-table-data=journal --lock-wait-timeout="${FBX_ROLLOUT_JOURNAL_LOCK_MS}ms" -d journal </dev/null \
  | docker exec -i -u postgres -e "PGOPTIONS=$restore_options" "$pgc" timeout -k "$kill_after_s" "$copy_max_s" nice -n 19 ionice -c 3 pg_restore --no-owner --no-privileges --single-transaction -d "$scratch" \
  || fail "the copy of the journal into $scratch failed"
heavy_between full-replay stop
first="$(journal_read first)"
last="$before"
[[ "$first" =~ ^[1-9][0-9]*$ && "$first" -le "$last" ]] || fail "the journal gives no first row ($first)"
rows=$((last - first + 1))
journal_copy "$((first - 1))" "$last" timeout -k "$kill_after_s" "$copy_max_s" \
  | journal_load_replay "$scratch" "$restore_options" timeout -k "$kill_after_s" "$copy_max_s" > /dev/null \
  || fail "the copy is short or could not be loaded into $scratch"
echo "FULL_REPLAY copy $scratch rows $rows first $first last $last head_before $before seconds $(( $(date +%s) - copy_started ))"
password="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
[[ "$password" =~ ^[0-9a-f]{48}$ ]] || fail "no password could be drawn from /dev/urandom"
printf '\\set pw %s\nCREATE ROLE %s LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS CONNECTION LIMIT 2 PASSWORD :'"'pw'"';\n' "$password" "$role" \
  | pg psql -X -q -v ON_ERROR_STOP=1 -d postgres >/dev/null
admin "ALTER ROLE $role SET work_mem = '$role_work_mem'"
admin "ALTER ROLE $role SET statement_timeout = '${role_statement_s}s'"
admin "GRANT CONNECT ON DATABASE $scratch TO $role"
in_scratch "REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA public FROM PUBLIC"
in_scratch "GRANT SELECT ON ALL TABLES IN SCHEMA public TO $role"
[ "$(admin "SELECT has_database_privilege('$role', 'journal', 'CONNECT')")" = f ] || fail "the role $role may connect to the live journal database"
if as_role journal "SELECT 1" >/dev/null 2>&1; then fail "the role $role opened the live journal database"; fi
[ "$(as_role "$scratch" "SELECT current_user || ' ' || current_database()")" = "$role $scratch" ] || fail "the role $role cannot open $scratch over 127.0.0.1"
rc=0
replay_started="$(date +%s)"
heavy_between full-replay stop
said="$(FBX_JOURNAL_URL="postgres://$role:$password@127.0.0.1:5432/$scratch" timeout -k "$kill_after_s" "$replay_max_s" nice -n 19 ionice -c 3 docker run --pull never --name "$container" \
  --network "container:$pgc" --memory "$replay_memory" --memory-swap "$replay_memory" --cpus "$replay_cpus" --pids-limit "$replay_pids" --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true -e FBX_JOURNAL_URL "$image" restore replay 2>&1)" || rc=$?
replay_seconds=$(( $(date +%s) - replay_started ))
[ "$rc" != 124 ] || fail "the replay by $image did not finish within $replay_max_s s"
oom="$(docker inspect -f '{{.State.OOMKilled}}' "$container" 2>/dev/null || true)"
last_said="$(tail -n 1 <<<"$said" | tr -cd '[:print:]' | cut -c1-300)"
last_said="${last_said//"$password"/[password]}"
if [ "$oom" = true ]; then
  last_said="killed for memory at the limit of $replay_memory"
elif [ "$rc" = 137 ]; then
  fail "the replay by $image was killed, not for memory"
fi
verdict=refused
if [ "$rc" = 0 ] && [[ "$last_said" =~ ^REPLAY\ ok\ records=([0-9]+)\ generations=[1-9][0-9]*$ ]] && [ "${BASH_REMATCH[1]}" = "$rows" ]; then verdict=ok; fi
trap - EXIT
dropped || fail "the scratch database $scratch, the role $role or the container $container could not be removed; remove them by hand"
echo "FULL_REPLAY replay seconds $replay_seconds"
echo "REPLAY_SAID exit $rc: ${last_said:-nothing}"
echo "FACT full_replay $commit $verdict"
echo DONE

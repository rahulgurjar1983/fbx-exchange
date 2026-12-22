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
copy_max_s=1800
replay_max_s=3600
kill_after_s=10
pgc=fbx-postgres-1
pgdata=/var/lib/postgresql/data
read_only="-c default_transaction_read_only=on"
scratch="fbx_replay_${commit:0:12}"
role="${scratch}_reader"
container="fbx-replay-${commit:0:12}"
fail() { echo "FULL_REPLAY FAIL $*" >&2; exit 1; }
for tool in docker timeout awk; do command -v "$tool" >/dev/null || fail "$tool is required on the host"; done
pg() { docker exec -i -u postgres "$pgc" "$@"; }
admin() { pg psql -X -At -q -v ON_ERROR_STOP=1 -d postgres -c "$1" </dev/null; }
in_scratch() { pg psql -X -At -q -v ON_ERROR_STOP=1 -d "$scratch" -c "$1" </dev/null; }
live() { docker exec -i -u postgres -e "PGOPTIONS=$read_only" "$pgc" psql -X -At -q -v ON_ERROR_STOP=1 -d journal -c "$1" </dev/null; }
as_role() { pg psql -X -At -q -v ON_ERROR_STOP=1 -h 127.0.0.1 -U "$role" -d "$1" -c "$2" </dev/null; }
pg sh -c 'command -v psql && command -v pg_dump && command -v pg_restore && command -v timeout && command -v nice && command -v ionice && command -v df' </dev/null >/dev/null \
  || fail "the postgres container lacks psql, pg_dump, pg_restore, timeout, nice, ionice or df"
docker image inspect "$image" >/dev/null 2>&1 || fail "the image $image is not on the host; the rollout pulls the release's image at U4"
[ "$(admin "SELECT count(*) FROM pg_database WHERE datname = '$scratch'")" = 0 ] \
  || fail "a database $scratch is already there, left by an earlier run; check it is a replay copy and drop it by hand (DROP DATABASE $scratch WITH (FORCE)), then run again"
[ "$(admin "SELECT count(*) FROM pg_roles WHERE rolname = '$role'")" = 0 ] \
  || fail "a role $role is already there, left by an earlier run; drop it by hand (DROP ROLE $role), then run again"
size="$(live "SELECT pg_database_size('journal')")"
free_kb="$(pg df -Pk "$pgdata" | awk 'NR == 2 { print $4 }')"
[[ "$size" =~ ^[0-9]+$ && "$free_kb" =~ ^[0-9]+$ ]] || fail "no journal size ($size) or free disk ($free_kb KB) reading"
[ "$((free_kb * 1024))" -gt "$((2 * size))" ] || fail "the postgres data disk has $free_kb KB free, not more than twice the journal's $size bytes"
before="$(live "SELECT coalesce(max(seq), 0) FROM journal")"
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
docker exec -u postgres -e "PGOPTIONS=$read_only" "$pgc" timeout -k "$kill_after_s" "$copy_max_s" nice -n 19 ionice -c 3 pg_dump -Fc -d journal </dev/null \
  | pg timeout -k "$kill_after_s" "$copy_max_s" nice -n 19 ionice -c 3 pg_restore --no-owner --no-privileges --single-transaction -d "$scratch" \
  || fail "the copy of the journal into $scratch failed"
read -r rows first last <<<"$(in_scratch "SELECT count(*) || ' ' || coalesce(min(seq), 0) || ' ' || coalesce(max(seq), 0) FROM journal")"
[[ "$rows" =~ ^[0-9]+$ && "$last" =~ ^[0-9]+$ ]] || fail "the copy gives no row count and head"
read -r source_rows source_first <<<"$(live "SELECT count(*) || ' ' || coalesce(min(seq), 0) FROM journal WHERE seq <= $last")"
[ "$last" -ge "$before" ] && [ "$rows" = "$source_rows" ] && [ "$first" = "$source_first" ] \
  || fail "the copy is short: it holds $rows rows from $first to $last, the journal held $source_rows rows from $source_first to $last and its head was $before before the copy"
echo "FULL_REPLAY copy $scratch rows $rows first $first last $last head_before $before"
admin "CREATE ROLE $role LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS CONNECTION LIMIT 2"
admin "GRANT CONNECT ON DATABASE $scratch TO $role"
in_scratch "REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA public FROM PUBLIC"
in_scratch "GRANT SELECT ON ALL TABLES IN SCHEMA public TO $role"
[ "$(admin "SELECT has_database_privilege('$role', 'journal', 'CONNECT')")" = f ] || fail "the role $role may connect to the live journal database"
if as_role journal "SELECT 1" >/dev/null 2>&1; then fail "the role $role opened the live journal database"; fi
[ "$(as_role "$scratch" "SELECT current_user || ' ' || current_database()")" = "$role $scratch" ] || fail "the role $role cannot open $scratch over 127.0.0.1"
rc=0
said="$(timeout -k "$kill_after_s" "$replay_max_s" docker run --rm --pull never --name "$container" --network "container:$pgc" --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true -e "FBX_JOURNAL_URL=postgres://$role@127.0.0.1:5432/$scratch" "$image" restore replay 2>&1)" || rc=$?
[ "$rc" != 124 ] && [ "$rc" != 137 ] || fail "the replay by $image did not finish within $replay_max_s s"
last_said="$(tail -n 1 <<<"$said" | tr -cd '[:print:]' | cut -c1-300)"
verdict=refused
if [ "$rc" = 0 ] && [[ "$last_said" =~ ^REPLAY\ ok\ records=([0-9]+)\ generations=[1-9][0-9]*$ ]] && [ "${BASH_REMATCH[1]}" = "$rows" ]; then verdict=ok; fi
trap - EXIT
dropped || fail "the scratch database $scratch, the role $role or the container $container could not be removed; remove them by hand"
echo "REPLAY_SAID exit $rc: ${last_said:-nothing}"
echo "FACT full_replay $commit $verdict"
echo DONE

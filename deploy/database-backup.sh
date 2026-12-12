#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/database-backup.sh stanza|full|diff|check|info"
what="${1:?$usage}"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
container="${FBX_POSTGRES_CONTAINER:-fbx-postgres-1}"
pgbr() { docker exec -u postgres "$container" pgbackrest "$@" </dev/null; }
case "$what" in
  stanza)
    docker exec -u postgres "$container" sh -c 'command -v pgbackrest >/dev/null' \
      || { echo "$container has no pgbackrest; it is not the release's postgres image, so the stack must restart before the stanza is made" >&2; exit 1; }
    pgbr stanza-create ;;
  full | diff) pgbr stanza-create && pgbr --type="$what" backup && pgbr info ;;
  check) pgbr check ;;
  info) pgbr info --output=json ;;
  *) echo "$usage" >&2; exit 2 ;;
esac

#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/recovery/restore-database.sh newest | <UTC time, YYYY-MM-DD HH:MM:SS+00> [<repo time, as before>]"
target="${1:?$usage}"
repo_time="${2:-}"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
: "${FBX_COMPOSE:?FBX_COMPOSE must hold the compose arguments the unit runs the stack with}"
read -r -a compose <<<"$FBX_COMPOSE"
running="$(docker compose "${compose[@]}" ps -q)"
[ -z "$running" ] || { echo "the stack runs; stop it before a restore" >&2; exit 1; }
volume="$(docker compose "${compose[@]}" config --format json | python3 -c 'import json,sys; c=json.load(sys.stdin); print(c["name"] + "_postgres")')"
if docker volume inspect "$volume" >/dev/null 2>&1; then
  echo "volume $volume exists; a restore goes into a new, empty volume only" >&2; exit 1
fi
docker compose "${compose[@]}" run --rm --no-deps -T exchange restore mark || { echo "the recovery marker could not be written into the exchange's data volume; nothing was restored" >&2; exit 1; }
args=(restore)
case "$target" in
  newest) ;;
  *) args+=(--type=time "--target=$target" --target-action=promote) ;;
esac
[ -z "$repo_time" ] || args+=(--repo=1 "--repo-target-time=$repo_time")
started="$(date +%s.%N)"
docker compose "${compose[@]}" run --rm --no-deps -T --user postgres --entrypoint pgbackrest postgres "${args[@]}"
echo "restored into $volume in $(awk -v a="$(date +%s.%N)" -v b="$started" 'BEGIN{printf "%.1f", a-b}') s"

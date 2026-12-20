#!/usr/bin/env bash
set -euo pipefail
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
. "$here/lib.sh"
staging_args "$@"
no_more_args "$@"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
own_marker
[ -d "$state" ] || fail "the state $state is missing"
stack_env
now="$(date +%s)"
if [ "$now" -ge "$limit_deadline" ]; then
  why="the $limit_hours h journal limit passed at $(utc "$limit_deadline")"
else
  why="stop.sh ran before the $limit_hours h limit (deadline $(utc "$limit_deadline"))"
fi
printf 'the %s stack was stopped at %s: %s (launched %s). Run wipe.sh %s, then up.sh %s.\n' \
  "$chain" "$(utc "$now")" "$why" "$(utc "$marker_launched")" "$chain" "$chain" > "$state/stopped"
compose stop --timeout 30 || fail "docker compose stop did not stop $project"
left="$(docker ps -q --filter "label=com.docker.compose.project=$project")" || fail "docker could not list $project's containers"
[ -z "$left" ] || fail "$project still runs: $(tr '\n' ' ' <<<"$left")"
echo "PASS: $(cat "$state/stopped")"

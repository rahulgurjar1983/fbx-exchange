#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"
pg="fbx-pg17-$(printf '%s' "$root" | sha256sum | cut -c1-16)"

database_volumes() {
  local names
  names="$(docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}}{{"\n"}}{{end}}{{end}}' "$pg")"
  [ -n "$names" ] || { echo "FAIL: the test database $pg has no volume to check" >&2; exit 1; }
  printf '%s\n' "$names"
}

gone() {
  local volume found
  while read -r volume; do
    [ -n "$volume" ] || continue
    found="$(docker volume ls -q --filter "name=^${volume}\$")"
    [ -z "$found" ] || { echo "FAIL: $1 left the test database's volume $volume" >&2; exit 1; }
  done <<<"$2"
}

"$here/test_env.sh" >/dev/null
first="$(database_volumes)"
"$here/test_env.sh" >/dev/null
gone "a second test_env.sh" "$first"
second="$(database_volumes)"
"$here/test_env.sh" stop
gone "test_env.sh stop" "$second"

"$here/test_env.sh" >/dev/null
third="$(database_volumes)"
GITHUB_WORKSPACE="$root" "$here/ci_cleanup.sh" >/dev/null
gone "ci_cleanup.sh" "$third"
"$here/test_env.sh" stop

echo "PASS: test_env.sh, test_env.sh stop and ci_cleanup.sh each remove the test database's volume with it"

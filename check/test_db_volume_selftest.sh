#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"

database_volume() {
  local id
  id="$(docker ps -q --filter "label=fbx.test-env.root=$root" | head -n 1)"
  [ -n "$id" ] || { echo "FAIL: test_env.sh started no database" >&2; exit 1; }
  docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}}{{end}}{{end}}' "$id"
}

gone() {
  if docker volume inspect "$1" >/dev/null 2>&1; then
    echo "FAIL: $2 left the test database's volume $1" >&2
    exit 1
  fi
}

"$here/test_env.sh" >/dev/null
first="$(database_volume)"
[ -n "$first" ] || { echo "FAIL: the test database has no volume to check" >&2; exit 1; }
"$here/test_env.sh" >/dev/null
gone "$first" "a second test_env.sh"
second="$(database_volume)"
"$here/test_env.sh" stop
gone "$second" "test_env.sh stop"

"$here/test_env.sh" >/dev/null
third="$(database_volume)"
GITHUB_WORKSPACE="$root" "$here/ci_cleanup.sh" >/dev/null
gone "$third" "ci_cleanup.sh"

echo "PASS: test_env.sh, test_env.sh stop and ci_cleanup.sh each remove the test database's volume with it"

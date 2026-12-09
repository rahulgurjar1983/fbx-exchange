#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"
pg="fbx-pg17-$(printf '%s' "$root" | sha256sum | cut -c1-16)"

mounted=""

in_memory() {
  local volumes tmpfs
  volumes="$(docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}} {{end}}{{end}}' "$pg")"
  mounted="$mounted $volumes"
  [ -z "$volumes" ] || { echo "FAIL: the test database $pg keeps its data in a volume: $volumes" >&2; exit 1; }
  tmpfs="$(docker inspect -f '{{json .HostConfig.Tmpfs}}' "$pg")"
  grep -q '"/var/lib/postgresql/data"' <<<"$tmpfs" \
    || { echo "FAIL: the test database $pg keeps its data off a tmpfs: $tmpfs" >&2; exit 1; }
}

gone() {
  [ -z "$(docker ps -aq --filter "name=^${pg}\$")" ] || { echo "FAIL: $1 left the test database $pg" >&2; exit 1; }
}

"$here/test_env.sh" >/dev/null
in_memory
"$here/test_env.sh" >/dev/null
in_memory
"$here/test_env.sh" stop
gone "test_env.sh stop"
"$here/test_env.sh" >/dev/null
in_memory
GITHUB_WORKSPACE="$root" "$here/ci_cleanup.sh" >/dev/null
gone "ci_cleanup.sh"
"$here/test_env.sh" stop
left=""
for volume in $mounted; do
  if docker volume inspect "$volume" >/dev/null 2>&1; then left="$left $volume"; fi
done
[ -z "$left" ] || { echo "FAIL: the test environments left volumes:$left" >&2; exit 1; }

echo "PASS: test_env.sh keeps the test database's data on a tmpfs, and it, test_env.sh stop and ci_cleanup.sh leave no database or volume behind"

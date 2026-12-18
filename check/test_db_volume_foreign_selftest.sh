#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
tag="fbx-foreign-volume-$$"
made="$(mktemp)"
producer=""
finish() {
  if [ -n "$producer" ]; then kill "$producer" 2>/dev/null || true; wait "$producer" 2>/dev/null || true; fi
  docker volume ls -q --filter "name=^${tag}-" | xargs -r docker volume rm >/dev/null 2>&1 || true
  rm -f "$made" "$made.next"
}
trap finish EXIT

(
  n=0
  while :; do
    n=$((n + 1))
    docker volume create "${tag}-${n}" >/dev/null
    echo "$n" >"$made.next"
    mv "$made.next" "$made"
    sleep 0.2
  done
) &
producer=$!

"$here/test_db_volume_selftest.sh"

kill "$producer"
wait "$producer" 2>/dev/null || true
producer=""
count="$(cat "$made")"
[ -n "$count" ] && [ "$count" -ge 2 ] || { echo "FAIL: the foreign run made $count volume(s), too few to prove anything" >&2; exit 1; }
echo "PASS: the test database's volume check passed beside a foreign run that left $count dangling volumes of its own"

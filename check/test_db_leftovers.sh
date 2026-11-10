#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
container="${1:?usage: $0 <the test PostgreSQL container>}"
left="$(docker exec "$container" psql -U postgres -tAc \
  "SELECT count(*) FROM pg_database WHERE datname LIKE 'fbx\_test\_%'")" \
  || { echo "FAIL: could not count the test databases in $container" >&2; exit 1; }
[ "$left" = 0 ] || { echo "FAIL: the tests left $left fbx_test_ database(s) in $container" >&2; exit 1; }
echo "PASS: the tests left no fbx_test_ database in $container"

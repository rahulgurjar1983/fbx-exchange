#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
TEST_DB_VOLUME_HARNESS=1
. "$here/test_db_volume_selftest.sh"
"$here/test_env.sh" >/dev/null
in_memory
GITHUB_WORKSPACE="$root" "$here/ci_cleanup.sh" >/dev/null
gone "ci_cleanup.sh"
"$here/test_env.sh" stop
left=""
for volume in $mounted; do
  if docker volume inspect "$volume" >/dev/null 2>&1; then left="$left $volume"; fi
done
[ -z "$left" ] || { echo "FAIL: ci_cleanup.sh left volumes:$left" >&2; exit 1; }
echo "PASS: ci_cleanup.sh removes the test database test_env.sh started and leaves no volume behind"

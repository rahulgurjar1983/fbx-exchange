#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
printf 'ELF an ordinary binary with the setting FBX_LISTEN and the route /operator/v1/pilot/rail_resumed\n' > "$work/clean"
"$root/check/production_binary.sh" "$work/clean" > "$work/out"
grep -q '^PASS' "$work/out" || { echo "FAIL: a clean binary was not passed" >&2; exit 1; }
for marker in FBX_TEST_PAUSE FBX_TEST_PILOT_S3_ENDPOINT /operator/v1/rail_resume fbx-recover-at; do
  printf 'ELF the setting %s inside\n' "$marker" > "$work/planted"
  rc=0
  "$root/check/production_binary.sh" "$work/planted" > "$work/out" 2> "$work/err" || rc=$?
  [ "$rc" = 1 ] && grep -qF "$marker" "$work/err" || { echo "FAIL: a binary holding $marker was not refused naming it (exit $rc)" >&2; exit 1; }
done
rc=0
"$root/check/production_binary.sh" "$work/missing" > /dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || { echo "FAIL: a missing binary was not refused (exit $rc)" >&2; exit 1; }
echo "PASS: the production binary check refuses each test-build hook by name, a missing binary, and passes a clean one"

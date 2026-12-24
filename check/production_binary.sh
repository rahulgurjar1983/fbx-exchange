#!/usr/bin/env bash
set -euo pipefail
binary="${1:?usage: production_binary.sh <the production fbx-exchange binary>}"
[ -f "$binary" ] || { echo "FAIL: $binary is not a file" >&2; exit 1; }
rc=0
for marker in FBX_TEST_PAUSE FBX_TEST_PILOT_S3_ENDPOINT /operator/v1/rail_resume fbx-recover-at; do
  if grep -aqF -- "$marker" "$binary"; then
    echo "FAIL: the production binary holds the test-build hook $marker" >&2
    rc=1
  fi
done
[ "$rc" = 0 ] || exit 1
echo "PASS: the production binary holds no test-build hook"

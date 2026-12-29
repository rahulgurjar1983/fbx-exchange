#!/usr/bin/env bash
set -euo pipefail

command -v python3 >/dev/null || { echo "FAIL: python3 is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
pids=()
finish() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${pids[@]}"; do wait "$p" 2>/dev/null || true; done
  rm -rf "$work"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

for n in 1 2; do
  python3 -I "$here/pilot_identity_local.py" >"$work/$n.log" 2>&1 &
  pids+=("$!")
done
failed=0
for i in 0 1; do
  rc=0
  wait "${pids[$i]}" || rc=$?
  echo "--- run $((i + 1)) of two at once exited $rc"
  cat "$work/$((i + 1)).log"
  [ "$rc" = 0 ] || failed=$((failed + 1))
done
pids=()
[ "$failed" = 0 ] || { echo "FAIL: $failed of two identity-reset runs at once on one Docker failed" >&2; exit 1; }
echo "PASS: two identity-reset runs at once on one Docker both pass, L.5 included"
echo "--- the operator's abuse commands (deploy/aws/pilot-ops.sh)"
python3 -I "$here/pilot_ops_local.py"

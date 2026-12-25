#!/usr/bin/env bash
set -euo pipefail

for t in gh git python3; do
  command -v "$t" >/dev/null || { echo "FAIL: $t is required" >&2; exit 2; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
exec python3 -I "$here/ci_release_evidence.py" "$@"

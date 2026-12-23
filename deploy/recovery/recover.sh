#!/usr/bin/env bash
set -euo pipefail
for tool in docker python3 bash curl tar; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
exec python3 -I "$(cd "$(dirname "$0")" && pwd -P)/recover.py" "$@"

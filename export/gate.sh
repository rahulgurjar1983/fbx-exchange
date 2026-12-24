#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

die() { echo "FAIL $*" >&2; exit 1; }

[ "$#" -eq 1 ] || die "usage: export/gate.sh <out-dir>"
[ -d "$1" ] || die "$1 is not a directory"
want_gitleaks="8.30.1"
for tool in python3 gitleaks; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is not installed; the gate cannot run without it"
done
have="$(gitleaks version 2>/dev/null || true)"
[ "$have" = "$want_gitleaks" ] || die "gitleaks is ${have:-unreadable}, not $want_gitleaks"
python3 -I -c "import yaml" 2>/dev/null || die "PyYAML is not installed for python3; the gate parses the workflows with it"
exec python3 -I "$(dirname "$(readlink -f "$0")")/gate.py" "$1"

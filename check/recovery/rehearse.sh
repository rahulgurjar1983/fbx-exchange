#!/usr/bin/env bash
set -uo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd -P)"
: "${FBX_RIG_DIR:?FBX_RIG_DIR must name an empty rig directory}"
for tool in docker python3 openssl awk; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
rc=0
if [ "$#" -eq 0 ]; then
  set -- up seed grow
  if [ -n "${FBX_RIG_GROW_TO:-}" ]; then set -- "$@" grow checkpoint; fi
  set -- "$@" traffic restore audit fence measure evidence
fi
for phase in "$@"; do
  if [ "$rc" != 0 ] && [ "$phase" != measure ] && [ "$phase" != evidence ]; then
    echo "== phase $phase not run: an earlier phase stopped"
    continue
  fi
  echo "== phase $phase $(date -u +%FT%TZ) load $(cut -d' ' -f1 /proc/loadavg)"
  if ! python3 -u "$root/check/recovery/rehearsal.py" "$phase"; then
    echo "== phase $phase FAILED"
    rc=1
  fi
done
echo "== steps"
if [ -f "$FBX_RIG_DIR/steps.jsonl" ]; then cat "$FBX_RIG_DIR/steps.jsonl"; fi
exit "$rc"

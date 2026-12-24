#!/usr/bin/env bash
set -euo pipefail

command -v pgrep >/dev/null || { echo "pgrep is required" >&2; exit 1; }
data="${FBX_CI_MINIO_DATA:?FBX_CI_MINIO_DATA is required: the runner's slot setup sets the MinIO data dir of the slot}"
path="$(printf '%s' "$data" | sed 's/[][\.*^$()+?{}|]/\\&/g')"
minio="(^|/)minio server ${path}( |\$)"
pkill -u "$(id -u)" -f -- "$minio" || true
for _ in $(seq 1 40); do
  pgrep -u "$(id -u)" -f -- "$minio" >/dev/null || break
  sleep 0.25
done
if pgrep -u "$(id -u)" -f -- "$minio" >/dev/null; then
  echo "CI's MinIO did not stop within 10 s" >&2
  exit 1
fi
rm -rf "$data"

#!/usr/bin/env bash
set -euo pipefail
for tool in systemctl docker; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
[ "$(id -u)" = 0 ] || { echo "run pilot-wipe.sh as root on the pilot host" >&2; exit 1; }
volume=fbx_postgres
state=/opt/fbx/state
marker_dir=/opt/fbx/exchange-state
systemctl stop fbx-pilot
if docker volume inspect "$volume" >/dev/null 2>&1; then docker volume rm "$volume" >/dev/null; fi
rm -rf --one-file-system "$state" "$marker_dir"
if docker volume inspect "$volume" >/dev/null 2>&1; then echo "FAIL: $volume is still there" >&2; exit 1; fi
[ ! -e "$state" ] || { echo "FAIL: $state is still there" >&2; exit 1; }
[ ! -e "$marker_dir" ] || { echo "FAIL: $marker_dir is still there" >&2; exit 1; }
echo "wiped: $volume, $state and $marker_dir (with any breach marker) are gone; the next play makes new secrets for new databases"

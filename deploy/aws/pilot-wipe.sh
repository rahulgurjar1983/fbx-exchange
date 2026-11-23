#!/usr/bin/env bash
set -euo pipefail
for tool in systemctl docker; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
[ "$(id -u)" = 0 ] || { echo "run pilot-wipe.sh as root on the pilot host" >&2; exit 1; }
volume=fbx_postgres
state=/opt/fbx/state
systemctl stop fbx-pilot
if docker volume inspect "$volume" >/dev/null 2>&1; then docker volume rm "$volume" >/dev/null; fi
rm -rf --one-file-system "$state"
if docker volume inspect "$volume" >/dev/null 2>&1; then echo "FAIL: $volume is still there" >&2; exit 1; fi
[ ! -e "$state" ] || { echo "FAIL: $state is still there" >&2; exit 1; }
echo "wiped: $volume and $state are gone; the next play makes new secrets for new databases"

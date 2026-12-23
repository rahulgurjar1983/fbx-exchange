#!/usr/bin/env bash
set -euo pipefail
for tool in systemctl docker sed; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
[ "$(id -u)" = 0 ] || { echo "run pilot-wipe.sh as root on the pilot host" >&2; exit 1; }
if [ -e /opt/fbx/phase ]; then
  phase="$(cat /opt/fbx/phase)"
  [ "$phase" = certification ] || { echo "refused: this is a ${phase:-blank-marked} host (/opt/fbx/phase); pilot-wipe.sh wipes certification hosts alone, and a production host is restored, never wiped" >&2; exit 1; }
fi
if [ -e /opt/fbx/host.env ]; then
  environment="$(sed -n 's/^FBX_ENVIRONMENT=//p' /opt/fbx/host.env)"
  [ -z "$environment" ] || [ "$environment" = certification ] || { echo "refused: /opt/fbx/host.env names FBX_ENVIRONMENT=$environment; pilot-wipe.sh never wipes a production host" >&2; exit 1; }
fi
volumes=(fbx_postgres fbx_exchange-data)
state=/opt/fbx/state
systemctl stop fbx-pilot
for volume in "${volumes[@]}"; do
  if docker volume inspect "$volume" >/dev/null 2>&1; then docker volume rm "$volume" >/dev/null; fi
done
rm -rf --one-file-system "$state"
for volume in "${volumes[@]}"; do
  if docker volume inspect "$volume" >/dev/null 2>&1; then echo "FAIL: $volume is still there" >&2; exit 1; fi
done
[ ! -e "$state" ] || { echo "FAIL: $state is still there" >&2; exit 1; }
echo "wiped: ${volumes[*]} and $state are gone; the next play makes new secrets for new databases"

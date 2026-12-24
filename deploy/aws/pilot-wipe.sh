#!/usr/bin/env bash
set -euo pipefail
for tool in systemctl docker grep python3; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
[ "$(id -u)" = 0 ] || { echo "run pilot-wipe.sh as root on the pilot host" >&2; exit 1; }
pilot_account=688090942172
reasons=()
marker() {
  if [ -L "$1" ]; then reasons+=("$1 is a symlink"); return 1; fi
  if [ ! -e "$1" ]; then reasons+=("$1 is missing"); return 1; fi
  if [ ! -f "$1" ] || [ ! -r "$1" ]; then reasons+=("$1 is not a regular file it can read"); return 1; fi
}
if marker /opt/fbx/phase; then
  phase="$(cat /opt/fbx/phase)"
  [ "$phase" = certification ] || reasons+=("/opt/fbx/phase says '$phase', not certification; a production host is restored, never wiped")
fi
if marker /opt/fbx/host.env; then
  lines="$(grep -c '^FBX_ENVIRONMENT=' /opt/fbx/host.env || true)"
  environment="$(grep '^FBX_ENVIRONMENT=' /opt/fbx/host.env | head -1 | cut -d= -f2- || true)"
  if [ "$lines" != 1 ]; then
    reasons+=("/opt/fbx/host.env names FBX_ENVIRONMENT $lines times, not exactly one")
  elif [ "$environment" != certification ]; then
    reasons+=("/opt/fbx/host.env names FBX_ENVIRONMENT=$environment, not certification")
  fi
fi
account="$(python3 -I -c '
import json, urllib.request
base = "http://169.254.169.254/latest"
direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
token = direct.open(urllib.request.Request(base + "/api/token", method="PUT", headers={"X-aws-ec2-metadata-token-ttl-seconds": "60"}), timeout=5).read().decode()
document = direct.open(urllib.request.Request(base + "/dynamic/instance-identity/document", headers={"X-aws-ec2-metadata-token": token}), timeout=5).read()
print(json.loads(document)["accountId"])
' 2>/dev/null || true)"
if [ -z "$account" ]; then
  reasons+=("the instance metadata service did not answer, so the host's account is unknown")
elif [ "$account" != "$pilot_account" ]; then
  reasons+=("this instance is in account $account, not the pilot's $pilot_account")
fi
if [ "${#reasons[@]}" != 0 ]; then
  echo "refused: pilot-wipe.sh wipes only the pilot's certification host, and this host does not prove it is one:" >&2
  printf '  %s\n' "${reasons[@]}" >&2
  echo "a legitimately unmarked pilot host is marked first (docs/pilot-runbook.md, Marking an unmarked pilot host)" >&2
  exit 1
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

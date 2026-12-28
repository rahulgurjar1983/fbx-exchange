#!/usr/bin/env bash
set -euo pipefail

mirror='https://mirror.gcr.io'
conf="${FBX_DOCKER_DAEMON_JSON:-/etc/docker/daemon.json}"
for tool in jq sudo systemctl docker; do
  command -v "$tool" >/dev/null || { echo "FAIL: $tool is required to point Docker at $mirror" >&2; exit 1; }
done
current='{}'
if [ -s "$conf" ]; then
  current="$(cat "$conf")"
fi
merged="$(printf '%s' "$current" | jq --arg m "$mirror" '.["registry-mirrors"] = [$m]')"
printf '%s\n' "$merged" | sudo tee "$conf.fbx-new" >/dev/null
sudo mv "$conf.fbx-new" "$conf"
sudo systemctl restart docker
got="$(docker info --format '{{json .RegistryConfig.Mirrors}}')"
if [ "$got" != "[\"$mirror/\"]" ]; then
  echo "FAIL: after its restart Docker reports the registry mirrors $got, not $mirror" >&2
  exit 1
fi
echo "PASS: Docker pulls from Docker Hub through $mirror, the runner's other daemon settings kept"

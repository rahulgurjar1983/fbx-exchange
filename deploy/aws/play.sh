#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in ansible-playbook aws date git seq sleep ssh ssh-keyscan ssh-keygen python3 tee mktemp timeout; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
commit="${1:?usage: deploy/aws/play.sh <commit>}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
[ "$(git -C "$root" rev-parse HEAD)" = "$(git -C "$root" rev-parse --verify "$commit^{commit}")" ] || { echo "check out $commit first: the host's files come from this checkout" >&2; exit 1; }
[ -z "$(git -C "$root" status --porcelain)" ] || { echo "the checkout has changes; the host's files must be $commit's" >&2; exit 1; }
config="${FBX_TRY_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
region=ap-southeast-2
host=cert.fbatchex.com
known="$config/try-host-known_hosts"
instance="$(aws ec2 describe-instances --region "$region" --filters Name=tag:Name,Values=fbx-try-host Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
[ "$(wc -w <<<"$instance")" = 1 ] || { echo "not one running try host: $instance" >&2; exit 1; }
if [ -n "${FBX_TRY_SSH_PROXY:-}" ]; then
  fresh="$(mktemp)"
  trap 'rm -f "$fresh"' EXIT
  timeout 60 ssh -o ProxyCommand="$FBX_TRY_SSH_PROXY" -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$fresh" -o HashKnownHosts=no -o HostKeyAlgorithms=ssh-ed25519 -o BatchMode=yes -o LogLevel=ERROR -o PubkeyAuthentication=no -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -o PreferredAuthentications=none -o IdentitiesOnly=yes -o IdentityFile=none "admin@$host" true </dev/null 2>/dev/null || true
  scanned="$(cat "$fresh")"
else
  scanned="$(ssh-keyscan -t ed25519 "$host" 2>/dev/null)"
fi
seen="$(ssh-keygen -lf - <<<"$scanned" | awk '{print $2}')"
if [ -s "$known" ]; then
  [ "$(ssh-keygen -lf "$known" | awk '{print $2}')" = "$seen" ] || { echo "the host's key is not the one pinned in $known" >&2; exit 1; }
else
  printed=""
  for _ in $(seq 1 30); do
    printed="$(aws ec2 get-console-output --region "$region" --instance-id "$instance" --output text --query Output | sed -n 's/.*\(SHA256:[A-Za-z0-9+/]*\) .*(ED25519).*/\1/p' | sort -u)"
    [ -z "$printed" ] || break
    sleep 10
  done
  [ "$(wc -l <<<"$printed")" = 1 ] && [ -n "$printed" ] || { echo "the console does not print one ED25519 host key: $printed" >&2; exit 1; }
  [ "$seen" = "$printed" ] || { echo "the host's key is not the one its console printed" >&2; exit 1; }
  umask 077
  printf '%s\n' "$scanned" > "$known"
fi
registry="$(aws sts get-caller-identity --query Account --output text).dkr.ecr.$region.amazonaws.com"
images="{"
for service in exchange minio chrony front; do
  digest="$(aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  images="$images\"fbx-$service\":\"$registry/fbx-$service@$digest\","
done
images="${images%,}}"
export ANSIBLE_PRIVATE_KEY_FILE="$config/try-host-ssh"
export ANSIBLE_SSH_ARGS="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes -o ControlMaster=auto -o ControlPersist=120s"
export ANSIBLE_PIPELINING=True
if [ -n "${FBX_TRY_SSH_PROXY:-}" ]; then ANSIBLE_SSH_ARGS="$ANSIBLE_SSH_ARGS -o ProxyCommand=\"$FBX_TRY_SSH_PROXY\""; fi
export ANSIBLE_HOST_KEY_CHECKING=True
ansible-playbook -i "$here/ansible/inventory" "$here/ansible/host.yml" \
  -e "{\"images\":$images,\"registry\":\"$registry\"}" 2>&1 | tee "$config/try-host-ansible-$(date -u +%Y%m%dT%H%M%SZ).log"
exit "${PIPESTATUS[0]}"

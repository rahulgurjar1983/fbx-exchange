#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in ansible-playbook aws date git ssh python3 tee; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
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
"$here/host-key.sh" "$host" "$instance" "$known" "$region"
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

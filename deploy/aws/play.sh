#!/usr/bin/env bash
set -euo pipefail
for tool in ansible-playbook aws ssh-keyscan ssh-keygen python3 tee; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
commit="${1:?usage: deploy/aws/play.sh <commit>}"
config="${FBX_TRY_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
region=ap-southeast-2
host=cert.fbatchex.com
known="$config/try-host-known_hosts"
instance="$(aws ec2 describe-instances --region "$region" --filters Name=tag:Name,Values=fbx-try-host Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
[ "$(wc -w <<<"$instance")" = 1 ] || { echo "not one running try host: $instance" >&2; exit 1; }
printed="$(aws ec2 get-console-output --region "$region" --instance-id "$instance" --latest --output text --query Output | sed -n 's/.*\(SHA256:[A-Za-z0-9+/]*\) .*(ED25519).*/\1/p' | sort -u)"
[ "$(wc -l <<<"$printed")" = 1 ] && [ -n "$printed" ] || { echo "the console does not print one ED25519 host key: $printed" >&2; exit 1; }
scanned="$(ssh-keyscan -t ed25519 "$host" 2>/dev/null)"
[ "$(ssh-keygen -lf - <<<"$scanned" | awk '{print $2}')" = "$printed" ] || { echo "the host's key is not the one its console printed" >&2; exit 1; }
umask 077
printf '%s\n' "$scanned" > "$known"
registry="$(aws sts get-caller-identity --query Account --output text).dkr.ecr.$region.amazonaws.com"
images="{"
for service in exchange minio chrony front; do
  digest="$(aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  images="$images\"fbx-$service\":\"$registry/fbx-$service@$digest\","
done
images="${images%,}}"
export ANSIBLE_PRIVATE_KEY_FILE="$config/try-host-ssh"
export ANSIBLE_SSH_ARGS="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes"
export ANSIBLE_HOST_KEY_CHECKING=True
ansible-playbook -i "$here/ansible/inventory" "$here/ansible/host.yml" \
  -e "{\"images\":$images,\"registry\":\"$registry\"}" 2>&1 | tee "$config/try-host-ansible.log"
exit "${PIPESTATUS[0]}"

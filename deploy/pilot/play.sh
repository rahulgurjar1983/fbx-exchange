#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in ansible-playbook aws date git mktemp session-manager-plugin ssh tee terraform; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
commit="${1:?usage: deploy/pilot/play.sh <commit> [--check]}"
shift
root="$(cd "$(dirname "$0")/../.." && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
pilot_account=688090942172
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
[ "$(git -C "$root" rev-parse HEAD)" = "$(git -C "$root" rev-parse --verify "$commit^{commit}")" ] || { echo "check out $commit first: the instance's files come from this checkout" >&2; exit 1; }
[ -z "$(git -C "$root" status --porcelain)" ] || { echo "the checkout has changes; the instance's files must be $commit's" >&2; exit 1; }
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
region="$(bash "$here/tf.sh" output -raw region)"
instance="$(bash "$here/tf.sh" output -raw custody_instance_id)"
volume="$(bash "$here/tf.sh" output -raw node_volume_id)"
proxy="aws ssm start-session --region $region --target %h --document-name AWS-StartSSHSession --parameters portNumber=%p"
known="$config/pilot-custody-known_hosts"
FBX_TRY_SSH_PROXY="$proxy" "$root/deploy/aws/host-key.sh" "$instance" "$instance" "$known" "$region"
inventory="$(mktemp)"
trap 'rm -f "$inventory"' EXIT
printf '[custody]\n%s ansible_user=ubuntu\n' "$instance" > "$inventory"
export ANSIBLE_PRIVATE_KEY_FILE="$config/pilot-node-ssh"
export ANSIBLE_SSH_ARGS="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes -o ControlMaster=auto -o ControlPersist=120s -o ProxyCommand=\"$proxy\""
export ANSIBLE_PIPELINING=True
export ANSIBLE_HOST_KEY_CHECKING=True
ansible-playbook -i "$inventory" "$here/ansible/node.yml" -e "{\"node_volume_id\":\"$volume\"}" "$@" 2>&1 | tee "$config/pilot-node-ansible-$(date -u +%Y%m%dT%H%M%SZ).log"
exit "${PIPESTATUS[0]}"

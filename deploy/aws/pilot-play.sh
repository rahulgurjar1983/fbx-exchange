#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in ansible-playbook aws cat date git mktemp ssh tee wc; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
commit="${1:?usage: deploy/aws/pilot-play.sh <commit>}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
[ "$(git -C "$root" rev-parse HEAD)" = "$(git -C "$root" rev-parse --verify "$commit^{commit}")" ] || { echo "check out $commit first: the hosts' files come from this checkout" >&2; exit 1; }
[ -z "$(git -C "$root" status --porcelain)" ] || { echo "the checkout has changes; the hosts' files must be $commit's" >&2; exit 1; }
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
domain="${FBX_PILOT_DOMAIN:?set FBX_PILOT_DOMAIN to the pilot public hostname}"
primary_bucket="${FBX_PRIMARY_BUCKET:?set FBX_PRIMARY_BUCKET from terraform output primary_bucket}"
backup_bucket="${FBX_BACKUP_BUCKET:?set FBX_BACKUP_BUCKET from terraform output backup_bucket}"
primary_region=us-east-1
backup_region=us-west-2
account="$(aws sts get-caller-identity --query Account --output text)"
registry_region=ap-southeast-2
registry="$account.dkr.ecr.$registry_region.amazonaws.com"
exchange="$(aws ec2 describe-instances --region "$primary_region" --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
verifier="$(aws ec2 describe-instances --region "$backup_region" --filters Name=tag:Name,Values=fbx-pilot-verifier Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
[ "$(wc -w <<<"$exchange")" = 1 ] || { echo "not one running exchange host: $exchange" >&2; exit 1; }
[ "$(wc -w <<<"$verifier")" = 1 ] || { echo "not one running verifier host: $verifier" >&2; exit 1; }
exchange_ip="$(aws ec2 describe-instances --region "$primary_region" --instance-ids "$exchange" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)"
verifier_ip="$(aws ec2 describe-instances --region "$backup_region" --instance-ids "$verifier" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)"
exchange_known="$config/pilot-exchange-known_hosts"
verifier_known="$config/pilot-verifier-known_hosts"
"$here/host-key.sh" "$exchange_ip" "$exchange" "$exchange_known" "$primary_region"
"$here/host-key.sh" "$verifier_ip" "$verifier" "$verifier_known" "$backup_region"
known="$config/pilot-known_hosts"
cat "$exchange_known" "$verifier_known" > "$known"
inventory="$(mktemp)"
trap 'rm -f "$inventory"' EXIT
printf '[pilot]\n%s ansible_user=admin\n[verifier]\n%s ansible_user=admin\n' "$exchange_ip" "$verifier_ip" > "$inventory"
images="{"
for service in exchange minio chrony front; do
  digest="$(aws ecr describe-images --region "$registry_region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  images="$images\"fbx-$service\":\"$registry/fbx-$service@$digest\","
done
images="${images%,}}"
export ANSIBLE_PRIVATE_KEY_FILE="$config/try-host-ssh"
export ANSIBLE_SSH_ARGS="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes -o ControlMaster=auto -o ControlPersist=120s"
export ANSIBLE_PIPELINING=True
if [ -n "${FBX_PILOT_SSH_PROXY:-}" ]; then ANSIBLE_SSH_ARGS="$ANSIBLE_SSH_ARGS -o ProxyCommand=\"$FBX_PILOT_SSH_PROXY\""; fi
export ANSIBLE_HOST_KEY_CHECKING=True
ansible-playbook -i "$inventory" "$here/ansible/pilot-site.yml" \
  -e "{\"images\":$images,\"registry\":\"$registry\",\"primary_bucket\":\"$primary_bucket\",\"backup_bucket\":\"$backup_bucket\",\"primary_region\":\"$primary_region\",\"backup_region\":\"$backup_region\",\"aws_account_id\":\"$account\",\"pilot_domain\":\"$domain\"}" 2>&1 | tee "$config/pilot-ansible-$(date -u +%Y%m%dT%H%M%SZ).log"
exit "${PIPESTATUS[0]}"

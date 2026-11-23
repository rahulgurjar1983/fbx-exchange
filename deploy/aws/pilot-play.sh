#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in ansible-playbook aws cat date git mktemp ssh tee terraform wc; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
commit="${1:?usage: deploy/aws/pilot-play.sh <commit> [invites_enforced|totp_enabled|seal_interval_ms|session_lifespan=<value>]...}"
shift
breaks=()
for setting in "$@"; do
  case "$setting" in
    invites_enforced=true | invites_enforced=false | totp_enabled=true | totp_enabled=false) ;;
    seal_interval_ms=[1-9]*) [[ "$setting" =~ ^seal_interval_ms=[1-9][0-9]*$ ]] || { echo "seal_interval_ms takes a whole number" >&2; exit 1; } ;;
    session_lifespan=[1-9]*) [[ "$setting" =~ ^session_lifespan=[1-9][0-9]*[mh]$ ]] || { echo "session_lifespan takes minutes or hours, as 2m or 24h" >&2; exit 1; } ;;
    *) echo "pilot-play.sh takes only invites_enforced, totp_enabled, seal_interval_ms and session_lifespan after the commit, not $setting" >&2; exit 1 ;;
  esac
  breaks+=(-e "$setting")
done
root="$(cd "$(dirname "$0")/../.." && pwd)"
pilot_account=688090942172
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
[ "$(git -C "$root" rev-parse HEAD)" = "$(git -C "$root" rev-parse --verify "$commit^{commit}")" ] || { echo "check out $commit first: the hosts' files come from this checkout" >&2; exit 1; }
[ -z "$(git -C "$root" status --porcelain)" ] || { echo "the checkout has changes; the hosts' files must be $commit's" >&2; exit 1; }
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
domain="${FBX_PILOT_DOMAIN:?set FBX_PILOT_DOMAIN to the pilot public hostname}"
phase="${FBX_PILOT_PHASE:?set FBX_PILOT_PHASE to certification or production}"
case "$phase" in certification | production) ;; *) echo "FBX_PILOT_PHASE must be certification or production, not $phase" >&2; exit 1 ;; esac
output() { bash "$here/pilot-tf.sh" output -raw "$1"; }
primary_bucket="$(output primary_bucket)"
backup_bucket="$(output backup_bucket)"
primary_region="$(output primary_region)"
backup_region="$(output backup_region)"
verifier_host="$(output verifier_host)"
registry="$(output registry)"
test_bucket="$(output test_bucket)"
exchange="$(aws ec2 describe-instances --region "$primary_region" --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
[ "$(wc -w <<<"$exchange")" = 1 ] || { echo "not one running exchange host: $exchange" >&2; exit 1; }
exchange_ip="$(aws ec2 describe-instances --region "$primary_region" --instance-ids "$exchange" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)"
exchange_known="$config/pilot-exchange-known_hosts"
"$here/host-key.sh" "$exchange_ip" "$exchange" "$exchange_known" "$primary_region"
known="$config/pilot-known_hosts"
cat "$exchange_known" > "$known"
inventory="$(mktemp)"
trap 'rm -f "$inventory"' EXIT
printf '[pilot]\n%s ansible_user=admin\n[verifier]\n' "$exchange_ip" > "$inventory"
case "$verifier_host" in
  true)
    verifier="$(aws ec2 describe-instances --region "$backup_region" --filters Name=tag:Name,Values=fbx-pilot-verifier Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
    [ "$(wc -w <<<"$verifier")" = 1 ] || { echo "not one running verifier host: $verifier" >&2; exit 1; }
    verifier_ip="$(aws ec2 describe-instances --region "$backup_region" --instance-ids "$verifier" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)"
    verifier_known="$config/pilot-verifier-known_hosts"
    "$here/host-key.sh" "$verifier_ip" "$verifier" "$verifier_known" "$backup_region"
    cat "$verifier_known" >> "$known"
    printf '%s ansible_user=admin\n' "$verifier_ip" >> "$inventory"
    ;;
  false) ;;
  *) echo "terraform output verifier_host is neither true nor false: $verifier_host" >&2; exit 1 ;;
esac
images="{"
for service in exchange minio chrony front; do
  digest="$(aws ecr describe-images --region "$primary_region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  images="$images\"fbx-$service\":\"$registry/fbx-$service@$digest\","
done
images="${images%,}}"
export ANSIBLE_PRIVATE_KEY_FILE="$config/try-host-ssh"
export ANSIBLE_SSH_ARGS="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes -o ControlMaster=auto -o ControlPersist=120s"
export ANSIBLE_PIPELINING=True
if [ -n "${FBX_PILOT_SSH_PROXY:-}" ]; then ANSIBLE_SSH_ARGS="$ANSIBLE_SSH_ARGS -o ProxyCommand=\"$FBX_PILOT_SSH_PROXY\""; fi
export ANSIBLE_HOST_KEY_CHECKING=True
ansible-playbook -i "$inventory" "$here/ansible/pilot-site.yml" "${breaks[@]}" \
  -e "{\"images\":$images,\"registry\":\"$registry\",\"primary_bucket\":\"$primary_bucket\",\"backup_bucket\":\"$backup_bucket\",\"primary_region\":\"$primary_region\",\"backup_region\":\"$backup_region\",\"aws_account_id\":\"$pilot_account\",\"pilot_domain\":\"$domain\",\"phase\":\"$phase\",\"test_bucket\":\"$test_bucket\",\"invites_file\":\"$config/pilot-invites\",\"smtp_file\":\"$config/pilot-ses-smtp.yml\"}" 2>&1 | tee "$config/pilot-ansible-$(date -u +%Y%m%dT%H%M%SZ).log"
exit "${PIPESTATUS[0]}"

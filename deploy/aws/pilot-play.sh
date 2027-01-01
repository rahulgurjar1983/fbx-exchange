#!/usr/bin/env bash
set -euo pipefail
umask 077
for variable in $(compgen -e); do
  case "$variable" in
    ANSIBLE_*) echo "refused: $variable is set; pilot-play.sh takes no Ansible settings from the environment, unset it" >&2; exit 2 ;;
  esac
done
for tool in ansible-playbook aws cat date git mktemp ssh tee wc; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
commit="${1:?usage: deploy/aws/pilot-play.sh <commit> [invites_enforced|totp_enabled|seal_interval_ms|session_lifespan|account_open_max|book_open_max|account_order_max|order_window|format3_switch|format2_step|compressed_snapshots|pruned_snapshots=<value>]... [stack_running=false] [[overlay=custody] custody_leaf_keys=<hex>[,<hex>]... operator_leaf_keys=<hex>[,<hex>]...]}"
shift
breaks=()
invites_off=false
custody_keys=""
operator_keys=""
playbook=pilot-site.yml
leaf_keys='^[0-9a-f]{64}(,[0-9a-f]{64})*$'
for setting in "$@"; do
  case "$setting" in
    custody_leaf_keys=* | operator_leaf_keys=*)
      list="${setting#*=}"
      [[ "$list" =~ $leaf_keys ]] || { echo "${setting%%=*} takes comma-separated SHA-256 digests, 64 lowercase hex digits each" >&2; exit 1; }
      if [ "${setting%%=*}" = custody_leaf_keys ]; then
        [ -z "$custody_keys" ] || { echo "custody_leaf_keys is given twice" >&2; exit 1; }
        custody_keys="$list"
      else
        [ -z "$operator_keys" ] || { echo "operator_leaf_keys is given twice" >&2; exit 1; }
        operator_keys="$list"
      fi
      continue
      ;;
    overlay=custody)
      [ "$playbook" = pilot-site.yml ] || { echo "overlay=custody is given twice" >&2; exit 1; }
      playbook=pilot-custody-overlay.yml
      continue
      ;;
    invites_enforced=false) invites_off=true ;;
    invites_enforced=true | totp_enabled=true | totp_enabled=false | stack_running=false) ;;
    seal_interval_ms=[1-9]*) [[ "$setting" =~ ^seal_interval_ms=[1-9][0-9]*$ ]] || { echo "seal_interval_ms takes a whole number" >&2; exit 1; } ;;
    session_lifespan=[1-9]*) [[ "$setting" =~ ^session_lifespan=[1-9][0-9]*[mh]$ ]] || { echo "session_lifespan takes minutes or hours, as 2m or 24h" >&2; exit 1; } ;;
    account_open_max=*) [[ "$setting" =~ ^account_open_max=([1-9]|[1-9][0-9]|1[0-9][0-9]|200)$ ]] || { echo "account_open_max takes a whole number from 1 to 200" >&2; exit 1; } ;;
    book_open_max=*) [[ "$setting" =~ ^book_open_max=([1-9][0-9]{0,3}|10000)$ ]] || { echo "book_open_max takes a whole number from 1 to 10000" >&2; exit 1; } ;;
    account_order_max=*) [[ "$setting" =~ ^account_order_max=([1-9]|[1-9][0-9]|[1-9][0-9]{2}|1[0-9]{3}|2000)$ ]] || { echo "account_order_max takes a whole number from 1 to 2000" >&2; exit 1; } ;;
    order_window=*) [[ "$setting" =~ ^order_window=([1-9]|[1-9][0-9]|[1-9][0-9]{2}|[1-9][0-9]{3}|[1-9][0-9]{4}|[1-2][0-9]{5}|3[0-3][0-9]{4}|34[0-4][0-9]{3}|345[0-5][0-9]{2}|345600)$ ]] || { echo "order_window takes a whole number from 1 to 345600" >&2; exit 1; } ;;
    compressed_snapshots=*) [[ "$setting" =~ ^compressed_snapshots=(true|false)$ ]] || { echo "compressed_snapshots takes true or false" >&2; exit 1; } ;;
    pruned_snapshots=*) [[ "$setting" =~ ^pruned_snapshots=(true|false)$ ]] || { echo "pruned_snapshots takes true or false" >&2; exit 1; } ;;
    format3_switch=*) [[ "$setting" =~ ^format3_switch=(true|false)$ ]] || { echo "format3_switch takes true or false" >&2; exit 1; } ;;
    format2_step=*) [[ "$setting" =~ ^format2_step=[0-9a-f]{64}$ ]] || { echo "format2_step takes 64 lower-case hex, the SHA-256 of the step file" >&2; exit 1; } ;;
    *) echo "pilot-play.sh takes only invites_enforced, totp_enabled, seal_interval_ms, session_lifespan, account_open_max, book_open_max, account_order_max, order_window, format3_switch, format2_step, compressed_snapshots, pruned_snapshots, stack_running=false, overlay=custody, custody_leaf_keys and operator_leaf_keys after the commit, not $setting" >&2; exit 1 ;;
  esac
  breaks+=(-e "$setting")
done
if [ -n "$custody_keys$operator_keys" ]; then
  [ -n "$custody_keys" ] && [ -n "$operator_keys" ] || { echo "custody_leaf_keys and operator_leaf_keys come together: the custody overlay needs both listeners' lists" >&2; exit 1; }
  [ "$invites_off" = false ] || { echo "custody_leaf_keys refuses invites_enforced=false: there is no decision yet to allow open sign-up on an instance with custody" >&2; exit 1; }
fi
if [ "$playbook" != pilot-site.yml ] && [ -z "$custody_keys" ]; then echo "overlay=custody needs custody_leaf_keys and operator_leaf_keys" >&2; exit 1; fi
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
database_backup_bucket="$(output database_backup_bucket)"
exchange="$(aws ec2 describe-instances --region "$primary_region" --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
[ "$(wc -w <<<"$exchange")" = 1 ] || { echo "not one running exchange host: $exchange" >&2; exit 1; }
exchange_ip="$(aws ec2 describe-instances --region "$primary_region" --instance-ids "$exchange" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)"
custody=()
if [ -n "$custody_keys" ]; then
  private_ip="$(aws ec2 describe-instances --region "$primary_region" --instance-ids "$exchange" --query 'Reservations[0].Instances[0].PrivateIpAddress' --output text)"
  [[ "$private_ip" =~ ^172\.31\.[0-9]{1,3}\.[0-9]{1,3}$ ]] || { echo "refused: the exchange host's private address is '$private_ip', not in 172.31.0.0/16" >&2; exit 1; }
  custody=(-e "{\"custody_listeners\":{\"private_ip\":\"$private_ip\",\"custody_leaf_keys\":\"$custody_keys\",\"operator_leaf_keys\":\"$operator_keys\"}}")
fi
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
for service in exchange minio chrony front postgres; do
  digest="$(aws ecr describe-images --region "$primary_region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "refused: fbx-$service has no image $commit in ECR (describe-images gave '$digest'); run W1 for $commit first" >&2; exit 1; }
  images="$images\"fbx-$service\":\"$registry/fbx-$service@$digest\","
done
images="${images%,}}"
cfg="$here/ansible/ansible.cfg"
[ -f "$cfg" ] || { echo "$cfg is missing" >&2; exit 1; }
ssh_args="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes -o ControlMaster=auto -o ControlPersist=120s -o IdentitiesOnly=yes"
if [ -n "${FBX_PILOT_SSH_PROXY:-}" ]; then ssh_args="$ssh_args -o ProxyCommand=\"$FBX_PILOT_SSH_PROXY\""; fi
play=(env -i PATH="$PATH" HOME="$HOME" LANG=C.UTF-8 ANSIBLE_CONFIG="$cfg" ANSIBLE_PRIVATE_KEY_FILE="$config/try-host-ssh" ANSIBLE_SSH_ARGS="$ssh_args")
for variable in AWS_PROFILE AWS_REGION AWS_DEFAULT_REGION AWS_CONFIG_FILE AWS_SHARED_CREDENTIALS_FILE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN; do
  [ -z "${!variable+set}" ] || play+=("$variable=${!variable}")
done
"${play[@]}" ansible-playbook -i "$inventory" "$here/ansible/$playbook" "${breaks[@]}" "${custody[@]}" \
  -e "{\"images\":$images,\"registry\":\"$registry\",\"primary_bucket\":\"$primary_bucket\",\"backup_bucket\":\"$backup_bucket\",\"primary_region\":\"$primary_region\",\"backup_region\":\"$backup_region\",\"aws_account_id\":\"$pilot_account\",\"pilot_domain\":\"$domain\",\"phase\":\"$phase\",\"test_bucket\":\"$test_bucket\",\"database_backup_bucket\":\"$database_backup_bucket\",\"recipients_file\":\"$config/pilot-recovery-recipients\",\"invites_file\":\"$config/pilot-invites\",\"smtp_file\":\"$config/pilot-ses-smtp.yml\",\"terms_file\":\"$config/pilot-launch-terms.json\"}" 2>&1 | tee "$config/pilot-ansible-$(date -u +%Y%m%dT%H%M%SZ).log"
exit "${PIPESTATUS[0]}"

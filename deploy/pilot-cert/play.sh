#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: deploy/pilot-cert/play.sh <commit> [--check]
       deploy/pilot-cert/play.sh <commit> custody sha256:<digest> [--check]"
part=node
if [ "$#" -ge 2 ] && [ "$2" = custody ]; then
  { [ "$#" = 3 ] || { [ "$#" = 4 ] && [ "$4" = --check ]; }; } && [[ "$3" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "$usage" >&2; exit 2; }
  part=custody
  digest="$3"
else
  [ "$#" = 1 ] || { [ "$#" = 2 ] && [ "$2" = --check ]; } || { echo "$usage" >&2; exit 2; }
fi
for variable in $(compgen -e); do
  case "$variable" in
    ANSIBLE_*) echo "refused: $variable is set; play.sh takes no Ansible settings from the environment, unset it" >&2; exit 2 ;;
  esac
done
for tool in ansible-playbook aws cut date git mktemp python3 readlink sha256sum ssh tee terraform; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
smp_version=1.2.896.0
smp_url="https://s3.amazonaws.com/session-manager-downloads/plugin/$smp_version/ubuntu_64bit/session-manager-plugin.deb"
smp_sha256=53f51fcc67314a4bf85888a38a3967cd41f8d0f28a60a9469a63acf935ba713e
smp_binary_sha256=6f6971b0ea322215cb8b316cd290c09a13c916114149a6b4c65358c232be6130
smp="$(command -v session-manager-plugin || true)"
if [ -z "$smp" ] || [ "$(sha256sum "$(readlink -f "$smp")" | cut -d' ' -f1)" != "$smp_binary_sha256" ] || [ "$("$smp" --version 2>/dev/null)" != "$smp_version" ]; then
  echo "session-manager-plugin $smp_version is required, the binary from AWS's package with SHA-256 $smp_binary_sha256; install the package, checked: curl -fsSLo /tmp/session-manager-plugin.deb $smp_url && echo '$smp_sha256  /tmp/session-manager-plugin.deb' | sha256sum -c - && sudo dpkg -i /tmp/session-manager-plugin.deb" >&2
  exit 1
fi
commit="$1"
shift
[ "$part" = node ] || shift 2
root="$(cd "$(dirname "$0")/../.." && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
cfg="$here/ansible/ansible.cfg"
[ -f "$cfg" ] || { echo "$cfg is missing" >&2; exit 1; }
pilot_account=688090942172
mainnet_instance=i-011bee10bcf21df2a
cert_name=fbx-pilot-cert-custody
cert_subnet=subnet-037f5520da25bd279
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
[ "$(git -C "$root" rev-parse HEAD)" = "$(git -C "$root" rev-parse --verify "$commit^{commit}")" ] || { echo "check out $commit first: the instance's files come from this checkout" >&2; exit 1; }
[ -z "$(git -C "$root" status --porcelain)" ] || { echo "the checkout has changes; the instance's files must be $commit's" >&2; exit 1; }
if [ "$part" = custody ]; then
  evidence="$here/evidence/cert-artifacts.json"
  journal="$(python3 -I -c 'import json, re, sys
launch = json.load(open(sys.argv[1])).get("launch")
if not isinstance(launch, list) or len(launch) != 1 or not isinstance(launch[0], str) or not re.fullmatch("[0-9a-f]{64}", launch[0]):
    sys.exit(1)
print(launch[0])' "$evidence" 2>/dev/null)" || { echo "refused: deploy/pilot-cert/evidence/cert-artifacts.json does not hold exactly one launch hash of 64 hex digits (W6 writes it)" >&2; exit 1; }
fi
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
if [ "$part" = custody ]; then
  backup="$config/pilot-cert-backup/descriptors.age"
  [ -f "$backup" ] || { echo "refused: the fetched backup $backup is missing (W7)" >&2; exit 1; }
  [ -f "$here/evidence/testnet4-wallet.json" ] || { echo "refused: deploy/pilot-cert/evidence/testnet4-wallet.json is missing (W7)" >&2; exit 1; }
  restore="$(python3 -I -c 'import json, re, sys
v = json.load(open(sys.argv[1]))
if v.get("stage") != "restore-verified" or v.get("wallet") != "fbx-pilot-testnet4":
    sys.exit(1)
for k in ("backup_sha256", "evidence_sha256"):
    if not isinstance(v.get(k), str) or not re.fullmatch("[0-9a-f]{64}", v[k]):
        sys.exit(1)
print(v["backup_sha256"], v["evidence_sha256"])' "$here/evidence/testnet4-restore.json" 2>/dev/null)" || { echo "refused: deploy/pilot-cert/evidence/testnet4-restore.json is not a restore-verified record of the wallet fbx-pilot-testnet4 with both hashes; W10 waits for stage 5, the restore drill (W8)" >&2; exit 1; }
  read -r restore_backup restore_evidence <<<"$restore"
  [ "$(sha256sum "$backup" | cut -d' ' -f1)" = "$restore_backup" ] || { echo "refused: the restore evidence's backup_sha256 $restore_backup is not the SHA-256 of $backup; run the drill on this backup" >&2; exit 1; }
  [ "$(sha256sum "$here/evidence/testnet4-wallet.json" | cut -d' ' -f1)" = "$restore_evidence" ] || { echo "refused: the restore evidence's evidence_sha256 $restore_evidence is not the SHA-256 of deploy/pilot-cert/evidence/testnet4-wallet.json" >&2; exit 1; }
fi
region="$(bash "$here/tf.sh" output -raw region)"
instance="$(bash "$here/tf.sh" output -raw cert_custody_instance_id)"
volume="$(bash "$here/tf.sh" output -raw data_volume_id)"
[ "$instance" != "$mainnet_instance" ] || { echo "refused: $instance is the mainnet node's instance, which no step of plan 1zb targets" >&2; exit 1; }
[[ "$instance" =~ ^i-[0-9a-f]{17}$ ]] || { echo "refused: the module's output cert_custody_instance_id is '$instance', not an instance id" >&2; exit 1; }
[[ "$volume" =~ ^vol-[0-9a-f]{17}$ ]] || { echo "refused: the module's output data_volume_id is '$volume', not a volume id" >&2; exit 1; }
if [ "$part" = custody ]; then
  repository="$(bash "$here/tf.sh" output -raw custody_repository_url)"
  [ "$repository" = "$pilot_account.dkr.ecr.$region.amazonaws.com/fbx-custody" ] || { echo "refused: the module's output custody_repository_url is '$repository', not the pilot's fbx-custody repository" >&2; exit 1; }
fi
seen="$(aws ec2 describe-instances --region "$region" --instance-ids "$instance" --query "Reservations[0].Instances[0].[InstanceId, Tags[?Key=='Name'] | [0].Value, SubnetId, State.Name]" --output text)"
read -r seen_id seen_name seen_subnet seen_state <<<"$seen"
[ "$seen_id" = "$instance" ] || { echo "refused: describe-instances answered for '$seen_id', not $instance" >&2; exit 1; }
[ "$seen_name" = "$cert_name" ] || { echo "refused: $instance is tagged Name=$seen_name, not $cert_name" >&2; exit 1; }
[ "$seen_subnet" = "$cert_subnet" ] || { echo "refused: $instance is in $seen_subnet, not the exchange host's $cert_subnet" >&2; exit 1; }
[ "$seen_state" = running ] || { echo "refused: $instance is $seen_state, not running" >&2; exit 1; }
proxy="aws ssm start-session --region $region --target %h --document-name AWS-StartSSHSession --parameters portNumber=%p"
known="$config/pilot-cert-known_hosts"
FBX_TRY_SSH_PROXY="$proxy" "$root/deploy/aws/host-key.sh" "$instance" "$instance" "$known" "$region"
inventory="$(mktemp)"
trap 'rm -f "$inventory"' EXIT
printf '[cert_custody]\n%s ansible_user=ubuntu\n' "$instance" > "$inventory"
play=(env -i PATH="$PATH" HOME="$HOME" LANG=C.UTF-8 ANSIBLE_CONFIG="$cfg" ANSIBLE_PRIVATE_KEY_FILE="$config/pilot-cert-ssh"
  ANSIBLE_SSH_ARGS="-o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes -o ControlMaster=auto -o ControlPersist=120s -o ProxyCommand=\"$proxy\"")
for variable in AWS_PROFILE AWS_REGION AWS_DEFAULT_REGION AWS_CONFIG_FILE AWS_SHARED_CREDENTIALS_FILE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN; do
  [ -z "${!variable+set}" ] || play+=("$variable=${!variable}")
done
if [ "$part" = custody ]; then
  playbook="$here/ansible/custody.yml"
  extra="{\"cert_instance_id\":\"$instance\",\"custody_image\":\"$repository@$digest\",\"custody_journal\":\"$journal\",\"custody_restore\":{\"backup_sha256\":\"$restore_backup\",\"evidence_sha256\":\"$restore_evidence\"}}"
else
  playbook="$here/ansible/node.yml"
  extra="{\"data_volume_id\":\"$volume\",\"cert_instance_id\":\"$instance\"}"
fi
"${play[@]}" ansible-playbook -i "$inventory" "$playbook" -e "$extra" "$@" 2>&1 | tee "$config/pilot-cert-ansible-$part-$(date -u +%Y%m%dT%H%M%SZ).log"
exit "${PIPESTATUS[0]}"

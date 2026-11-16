#!/usr/bin/env bash
set -euo pipefail
for tool in terraform aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
[ -s "$config/try-host-state-bucket" ] || { echo "run deploy/aws/state-bucket.sh first" >&2; exit 1; }
bucket="$(cat "$config/try-host-state-bucket")"
operator_cidr="$(cat "$config/try-host-operator-cidr")"
ssh_public_key="$(cat "$config/try-host-ssh.pub")"
export TF_VAR_operator_cidr="$operator_cidr"
export TF_VAR_ssh_public_key="$ssh_public_key"
account="$(aws sts get-caller-identity --query Account --output text)"
export TF_VAR_aws_account_id="$account"
saved="$config/pilot.plan"
export TF_DATA_DIR="$config/pilot-terraform"
for arg in "$@"; do
  case "$arg" in
    -out | -out=*) echo "pilot-tf.sh writes the plan to $saved itself; drop $arg" >&2; exit 1 ;;
  esac
done
terraform -chdir="$here/terraform/pilot" init -input=false -reconfigure -backend-config="bucket=$bucket" >/dev/null
umask 077
case "${1:-}" in
  plan) exec terraform -chdir="$here/terraform/pilot" "$@" -out="$saved" ;;
  apply)
    [ "$#" = 1 ] || { echo "pilot-tf.sh apply takes no arguments; it reads $saved" >&2; exit 1; }
    exec terraform -chdir="$here/terraform/pilot" apply "$saved"
    ;;
  show)
    [ "$#" = 1 ] && exec terraform -chdir="$here/terraform/pilot" show "$saved"
    [ "$#" = 2 ] && [ "$2" = -json ] && exec terraform -chdir="$here/terraform/pilot" show -json "$saved"
    echo "pilot-tf.sh show takes only -json; it reads $saved" >&2
    exit 1
    ;;
esac
exec terraform -chdir="$here/terraform/pilot" "$@"

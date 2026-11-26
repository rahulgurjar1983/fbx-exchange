#!/usr/bin/env bash
set -euo pipefail
for tool in terraform aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
vars="$config/pilot-node.tfvars"
key="$config/pilot-node-ssh.pub"
[ -s "$vars" ] || { echo "write $vars (alert_email, budget_usd) first" >&2; exit 1; }
[ -s "$key" ] || { echo "make the operator's key first: ssh-keygen -t ed25519 -f $config/pilot-node-ssh" >&2; exit 1; }
TF_VAR_ssh_public_key="$(cat "$key")"
export TF_VAR_ssh_public_key
saved="$config/pilot-node.plan"
export TF_DATA_DIR="$config/pilot-node-terraform"
for arg in "$@"; do
  case "$arg" in
    -out | -out=*) echo "tf.sh writes the plan to $saved itself; drop $arg" >&2; exit 1 ;;
    -input | -input=* | --input | --input=*) echo "tf.sh runs Terraform with -input=false itself; drop $arg" >&2; exit 1 ;;
  esac
done
umask 077
module="$here/terraform"
terraform -chdir="$module" init -input=false -reconfigure -backend-config="bucket=fbx-pilot-tfstate-$pilot_account" >/dev/null
case "${1:-}" in
  plan) exec terraform -chdir="$module" plan -input=false "${@:2}" -var-file="$vars" -out="$saved" ;;
  apply)
    [ "$#" = 1 ] || { echo "tf.sh apply takes no arguments; it reads $saved" >&2; exit 1; }
    exec terraform -chdir="$module" apply -input=false "$saved"
    ;;
  show)
    [ "$#" = 1 ] && exec terraform -chdir="$module" show "$saved"
    [ "$#" = 2 ] && [ "$2" = -json ] && exec terraform -chdir="$module" show -json "$saved"
    echo "tf.sh show takes only -json; it reads $saved" >&2
    exit 1
    ;;
  destroy) echo "tf.sh does not destroy; the node volume is kept (spec 1p section 13)" >&2; exit 1 ;;
esac
exec terraform -chdir="$module" "$@"

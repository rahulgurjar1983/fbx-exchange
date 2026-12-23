#!/usr/bin/env bash
set -euo pipefail
for tool in terraform aws python3 git; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
management_account=361248982964
config="${FBX_PRODUCTION_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
[ -s "$config/production-account-id" ] || { echo "write $config/production-account-id, the production account's twelve-digit ID, first" >&2; exit 1; }
production_account="$(cat "$config/production-account-id")"
[[ "$production_account" =~ ^[0-9]{12}$ ]] || { echo "$config/production-account-id holds no twelve-digit account ID" >&2; exit 1; }
case "$production_account" in "$pilot_account" | "$management_account") echo "$config/production-account-id names the pilot or management account; production has its own" >&2; exit 1 ;; esac
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$production_account" ] || { echo "these AWS credentials are account $account, not the production account $production_account; use AWS_PROFILE=fbx-production" >&2; exit 1; }
case "${1:-}" in
  plan)
    for arg in "${@:2}"; do
      case "$arg" in
        -out | -out=* | -input | -input=* | --input | --input=* | -destroy | -var-file | -var-file=*) echo "production-tf.sh plan sets $arg itself or refuses it; drop $arg" >&2; exit 1 ;;
      esac
    done
    ;;
  apply) [ "$#" = 1 ] || { echo "production-tf.sh apply takes no arguments; it applies the saved plan alone" >&2; exit 1; } ;;
  show) [ "$#" = 1 ] || { [ "$#" = 2 ] && [ "$2" = -json ]; } || { echo "production-tf.sh show takes only -json; it reads the saved plan" >&2; exit 1; } ;;
  output) ;;
  *) echo "production-tf.sh takes plan, apply, show or output; production records are never destroyed, imported or edited in state through it" >&2; exit 1 ;;
esac
python3 -I "$here/production-preflight.py" "$config" "$account"
operator_cidr="$(cat "$config/production-operator-cidr")"
ssh_public_key="$(cat "$config/production-ssh.pub")"
export TF_VAR_production_account="$production_account"
export TF_VAR_operator_cidr="$operator_cidr"
export TF_VAR_ssh_public_key="$ssh_public_key"
export TF_DATA_DIR="$config/production-records-terraform"
vars="$config/production.tfvars.json"
saved="$config/production.plan"
umask 077
module="$here/terraform/production"
terraform -chdir="$module" init -input=false -reconfigure -backend-config="bucket=fbx-production-tfstate-$production_account" >/dev/null
case "$1" in
  plan) exec terraform -chdir="$module" plan -input=false "${@:2}" -var-file="$vars" -out="$saved" ;;
  apply) exec terraform -chdir="$module" apply -input=false "$saved" ;;
  show) exec terraform -chdir="$module" show "${@:2}" "$saved" ;;
  output) exec terraform -chdir="$module" "$@" ;;
esac

#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: deploy/aws/release-tf.sh plan|apply|output"
[ "$#" = 1 ] || { echo "$usage" >&2; exit 2; }
for tool in aws grep terraform; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
issuer=token.actions.githubusercontent.com
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
module="$(cd "$(dirname "$0")" && pwd)/terraform/release"
saved="$config/release.plan"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
export TF_DATA_DIR="$config/release-terraform"
terraform -chdir="$module" init -input=false -lockfile=readonly -reconfigure -backend-config="bucket=fbx-pilot-tfstate-$pilot_account" >/dev/null
case "$1" in
  plan)
    make=true
    if ! state="$(terraform -chdir="$module" state list 2>&1)"; then
      grep -qF "No state file was found" <<<"$state" || { echo "$state" >&2; exit 1; }
      state=""
    fi
    if ! grep -q '^aws_iam_openid_connect_provider\.github' <<<"$state"; then
      held="$(aws iam list-open-id-connect-providers --query 'OpenIDConnectProviderList[].Arn' --output text)"
      if grep -qF "oidc-provider/$issuer" <<<"$held"; then make=false; fi
    fi
    exec terraform -chdir="$module" plan -input=false -var "make_provider=$make" -out="$saved"
    ;;
  apply) exec terraform -chdir="$module" apply -input=false "$saved" ;;
  output) exec terraform -chdir="$module" output ;;
  *) echo "$usage" >&2; exit 2 ;;
esac

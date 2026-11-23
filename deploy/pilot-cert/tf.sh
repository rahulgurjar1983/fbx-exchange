#!/usr/bin/env bash
set -euo pipefail
for tool in terraform aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
vars="$config/pilot-cert.tfvars"
key="$config/pilot-cert-ssh.pub"
[ -f "$vars" ] || { echo "write $vars first (empty, or wallet_birth_height after W7)" >&2; exit 1; }
[ -s "$key" ] || { echo "make the operator's key first: ssh-keygen -t ed25519 -f $config/pilot-cert-ssh" >&2; exit 1; }
TF_VAR_ssh_public_key="$(cat "$key")"
export TF_VAR_ssh_public_key
saved="$config/pilot-cert.plan"
destroy_saved="$config/pilot-cert-destroy.plan"
check="$here/../../check/pilot_cert_plan.py"
export TF_DATA_DIR="$config/pilot-cert-terraform"
refuse() { echo "tf.sh runs only: init; plan [-detailed-exitcode]; plan -destroy; apply; apply -destroy; show [-json]; output [-json | -raw NAME]; state list; state show ADDRESS ($1)" >&2; exit 1; }
case "$*" in
  init | plan | "plan -detailed-exitcode" | "plan -destroy" | apply | "apply -destroy" | show | "show -json" | output | "output -json" | "state list") ;;
  "output -raw "* | "state show "*) [ "$#" = 3 ] || refuse "$*" ;;
  *) refuse "${*:-nothing}" ;;
esac
umask 077
module="$here/terraform"
terraform -chdir="$module" init -input=false -reconfigure -backend-config="bucket=fbx-pilot-tfstate-$pilot_account" >/dev/null
sha() { sha256sum "$1" | cut -d' ' -f1; }
case "$1" in
  init) exit 0 ;;
  plan)
    [ "${2:-}" = -destroy ] && exec terraform -chdir="$module" plan -destroy -var-file="$vars" -out="$destroy_saved"
    exec terraform -chdir="$module" "$@" -var-file="$vars" -out="$saved"
    ;;
  apply)
    file="$saved"
    flags=()
    [ "${2:-}" = -destroy ] && { file="$destroy_saved"; flags=(--destroy); }
    [ -s "$file" ] || { echo "no saved plan $file; run tf.sh plan${2:+ $2} first" >&2; exit 1; }
    for tool in python3 sha256sum; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
    [ -f "$check" ] || { echo "$check is missing" >&2; exit 1; }
    before="$(sha "$file")"
    json="$(mktemp)"
    trap 'rm -f "$json"' EXIT
    terraform -chdir="$module" show -json "$file" > "$json"
    python3 -I "$check" "${flags[@]}" "$json"
    [ "$(sha "$file")" = "$before" ] || { echo "refused: $file changed while it was checked" >&2; exit 1; }
    terraform -chdir="$module" apply "$file"
    ;;
  show)
    shift
    exec terraform -chdir="$module" show "$@" "$saved"
    ;;
esac
exec terraform -chdir="$module" "$@"

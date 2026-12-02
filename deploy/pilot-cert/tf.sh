#!/usr/bin/env bash
set -euo pipefail
for variable in $(compgen -e); do
  case "$variable" in
    TF_CLI_ARGS | TF_CLI_ARGS_*) echo "refused: $variable is set; tf.sh takes no Terraform arguments from the environment, unset it" >&2; exit 2 ;;
  esac
done
for tool in terraform aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
vars="$config/pilot-cert.tfvars"
key="$config/pilot-cert-ssh.pub"
[ -f "$vars" ] || { echo "write $vars first (custody_service = false until W10, true from W10; wallet_birth_height from W9)" >&2; exit 1; }
[ -s "$key" ] || { echo "make the operator's key first: ssh-keygen -t ed25519 -f $config/pilot-cert-ssh" >&2; exit 1; }
saved="$config/pilot-cert.plan"
destroy_saved="$config/pilot-cert-destroy.plan"
check="$here/../../check/pilot_cert_plan.py"
refuse() { echo "tf.sh runs only: init; plan [-detailed-exitcode]; plan -destroy; apply; apply -destroy; show [-json]; output [-json | -raw NAME]; state list; state show ADDRESS ($1)" >&2; exit 1; }
case "$*" in
  init | plan | "plan -detailed-exitcode" | "plan -destroy" | apply | "apply -destroy" | show | "show -json" | output | "output -json" | "state list") ;;
  "output -raw "* | "state show "*) [ "$#" = 3 ] || refuse "$*" ;;
  *) refuse "${*:-nothing}" ;;
esac
umask 077
tfenv=(env -i PATH="$PATH" HOME="$HOME" TF_DATA_DIR="$config/pilot-cert-terraform" TF_VAR_ssh_public_key="$(cat "$key")")
for variable in AWS_PROFILE AWS_REGION AWS_DEFAULT_REGION AWS_CONFIG_FILE AWS_SHARED_CREDENTIALS_FILE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN; do
  [ -z "${!variable+set}" ] || tfenv+=("$variable=${!variable}")
done
module="$here/terraform"
tf() { "${tfenv[@]}" terraform -chdir="$module" "$@"; }
tf init -input=false -reconfigure -backend-config="bucket=fbx-pilot-tfstate-$pilot_account" >/dev/null
sha() { sha256sum "$1" | cut -d' ' -f1; }
case "$1" in
  init) exit 0 ;;
  plan)
    if [ "${2:-}" = -destroy ]; then tf plan -destroy -input=false -var-file="$vars" -out="$destroy_saved"; exit; fi
    tf plan -input=false "${@:2}" -var-file="$vars" -out="$saved"
    exit
    ;;
  apply)
    file="$saved"
    flags=()
    [ "${2:-}" = -destroy ] && { file="$destroy_saved"; flags=(--destroy); }
    [ -s "$file" ] || { echo "no saved plan $file; run tf.sh plan${2:+ $2} first" >&2; exit 1; }
    for tool in python3 sha256sum stat; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
    [ -f "$check" ] || { echo "$check is missing" >&2; exit 1; }
    private="$(mktemp -d)"
    trap 'rm -rf "$private"' EXIT
    chmod 0700 "$private"
    [ "$(stat -c %a "$private")" = 700 ] || { echo "refused: $private is not owner-only" >&2; exit 1; }
    copy="$private/$(basename "$file")"
    cp -- "$file" "$copy"
    before="$(sha "$copy")"
    tf show -json "$copy" > "$private/plan.json"
    python3 -I "$check" "${flags[@]}" "$private/plan.json"
    [ "$(sha "$copy")" = "$before" ] || { echo "refused: the private copy of $file changed while it was checked" >&2; exit 1; }
    tf apply -input=false "$copy"
    exit
    ;;
  show)
    shift
    tf show "$@" "$saved"
    exit
    ;;
esac
tf "$@"

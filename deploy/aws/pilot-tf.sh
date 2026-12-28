#!/usr/bin/env bash
set -euo pipefail
if [ "${1:-}" = output ] && [ -n "${FBX_PILOT_OUTPUTS:-}" ]; then
  exec python3 -I -c '
import json, sys
from pathlib import Path
file, args = sys.argv[1], sys.argv[2:]
try:
    held = json.loads(Path(file).read_text())
except (OSError, ValueError):
    sys.exit(f"{file} holds no Terraform outputs")
if args == ["-json"]:
    print(json.dumps(held))
    sys.exit(0)
if len(args) != 2 or args[0] not in ("-raw", "-json"):
    sys.exit("pilot-tf.sh reads -json, -raw <name> or -json <name> from FBX_PILOT_OUTPUTS")
if args[1] not in held:
    sys.exit(f"{file} holds no output {args[1]}")
value = held[args[1]]["value"]
print(value if args[0] == "-raw" and isinstance(value, str) else json.dumps(value), end="" if args[0] == "-raw" else "\n")' "$FBX_PILOT_OUTPUTS" "${@:2}"
fi
for tool in terraform aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
vars="$config/pilot.tfvars"
[ -s "$vars" ] || { echo "write $vars (alert_email, budget_usd) first" >&2; exit 1; }
operator_cidr="$(cat "$config/try-host-operator-cidr")"
ssh_public_key="$(cat "$config/try-host-ssh.pub")"
export TF_VAR_operator_cidr="$operator_cidr"
export TF_VAR_ssh_public_key="$ssh_public_key"
saved="$config/pilot.plan"
export TF_DATA_DIR="$config/pilot-records-terraform"
for arg in "$@"; do
  case "$arg" in
    -out | -out=*) echo "pilot-tf.sh writes the plan to $saved itself; drop $arg" >&2; exit 1 ;;
    -input | -input=* | --input | --input=*) echo "pilot-tf.sh runs Terraform with -input=false itself; drop $arg" >&2; exit 1 ;;
  esac
done
umask 077
module="$here/terraform/pilot"
terraform -chdir="$module" init -input=false -reconfigure -backend-config="bucket=fbx-pilot-tfstate-$pilot_account" >/dev/null
recovery_plan() {
  local d
  d="$(dirname "$1")"
  [ "$(basename "$1")" = R2-plan.tfplan ] && [ "$(dirname "$d")" = "$config" ] && [[ "$(basename "$d")" =~ ^recovery-[a-z0-9][a-z0-9-]{0,39}$ ]] \
    && [ ! -L "$1" ] && [ ! -L "$d" ] && [ -f "$1" ] && [ "$(cd "$d" && pwd -P)" = "$(cd "$config" && pwd -P)/$(basename "$d")" ]
}
case "${1:-}" in
  plan) exec terraform -chdir="$module" plan -input=false -var-file="$vars" "${@:2}" -out="$saved" ;;
  apply)
    [ "$#" = 1 ] && exec terraform -chdir="$module" apply -input=false "$saved"
    [ "$#" = 2 ] && recovery_plan "$2" && exec terraform -chdir="$module" apply -input=false "$2"
    echo "pilot-tf.sh apply takes no arguments (it reads $saved), or a recovery's own plan copy $config/recovery-<id>/R2-plan.tfplan" >&2
    exit 1
    ;;
  destroy) exec terraform -chdir="$module" destroy -input=false "${@:2}" ;;
  show)
    [ "$#" = 1 ] && exec terraform -chdir="$module" show "$saved"
    [ "$#" = 2 ] && [ "$2" = -json ] && exec terraform -chdir="$module" show -json "$saved"
    [ "$#" = 3 ] && [ "$2" = -json ] && recovery_plan "$3" && exec terraform -chdir="$module" show -json "$3"
    echo "pilot-tf.sh show takes only -json; it reads $saved" >&2
    exit 1
    ;;
esac
exec terraform -chdir="$module" "$@"

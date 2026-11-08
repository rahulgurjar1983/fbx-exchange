#!/usr/bin/env bash
set -euo pipefail
for tool in terraform aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
config="${FBX_TRY_CONFIG:-$HOME/.config/fbx}"
here="$(cd "$(dirname "$0")" && pwd)"
[ -s "$config/try-host-state-bucket" ] || { echo "run deploy/aws/state-bucket.sh first" >&2; exit 1; }
bucket="$(cat "$config/try-host-state-bucket")"
export TF_VAR_operator_cidr="$(cat "$config/try-host-operator-cidr")"
export TF_VAR_ssh_public_key="$(cat "$config/try-host-ssh.pub")"
terraform -chdir="$here/terraform" init -input=false -reconfigure -backend-config="bucket=$bucket" >/dev/null
exec terraform -chdir="$here/terraform" "$@"

#!/usr/bin/env bash
set -euo pipefail
for variable in $(compgen -e); do
  case "$variable" in
    TF_CLI_ARGS | TF_CLI_ARGS_* | TF_WORKSPACE | TF_VAR_* | TF_CLI_CONFIG_FILE) echo "refused: $variable is set; production-tf.sh takes no Terraform arguments, workspace, variables or CLI config from the environment, unset it" >&2; exit 2 ;;
  esac
done
here="$(cd "$(dirname "$0")" && pwd)"
bash "$here/production-endpoints.sh"
for rc in "$HOME/.terraformrc" "$HOME/terraform.rc"; do
  if [ -e "$rc" ] && grep -q 'provider_installation' "$rc"; then echo "refused: $rc has a provider_installation block; dev_overrides or a mirror would swap the provider the lock file names" >&2; exit 2; fi
done
refuse() { echo "refused: production-tf.sh takes exactly plan, plan -detailed-exitcode, apply, show, show -json, output, output -json or output -raw <name>; production records are never destroyed, targeted, replaced, imported or edited in state through it" >&2; exit 1; }
case "$#:${1:-}:${2:-}" in
  "1:plan:" | "2:plan:-detailed-exitcode" | "1:apply:" | "1:show:" | "2:show:-json" | "1:output:" | "2:output:-json") ;;
  "3:output:-raw") [[ "$3" =~ ^[a-z][a-z0-9_]*$ ]] || refuse ;;
  *) refuse ;;
esac
for tool in terraform aws python3 git sha256sum cmp; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
management_account=361248982964
config="${FBX_PRODUCTION_CONFIG:-$HOME/.config/fbx}"
module="$here/terraform/production"
for planted in "$module"/*.tfvars "$module"/*.tfvars.json "$module"/override.tf "$module"/override.tf.json "$module"/*_override.tf "$module"/*_override.tf.json; do
  [ ! -e "$planted" ] || { echo "refused: $(basename "$planted") is in the module folder; Terraform would load it by itself" >&2; exit 1; }
done
[ -s "$config/production-account-id" ] || { echo "write $config/production-account-id, the production account's twelve-digit ID, first" >&2; exit 1; }
production_account="$(cat "$config/production-account-id")"
[[ "$production_account" =~ ^[0-9]{12}$ ]] || { echo "$config/production-account-id holds no twelve-digit account ID" >&2; exit 1; }
case "$production_account" in "$pilot_account" | "$management_account") echo "$config/production-account-id names the pilot or management account; production has its own" >&2; exit 1 ;; esac
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$production_account" ] || { echo "these AWS credentials are account $account, not the production account $production_account; use AWS_PROFILE=fbx-production" >&2; exit 1; }
umask 077
saved="$config/production.plan"
record="$saved.provenance.json"
snapshot="$saved.inputs"
inputs=(production.tfvars.json production-operator-cidr production-ssh.pub)
if [ "$1" = plan ]; then
  rm -rf "$snapshot"
  trap 'rm -rf "$snapshot"' EXIT
  mkdir "$snapshot"
  for input in "${inputs[@]}"; do
    [ -f "$config/$input" ] || { echo "write $config/$input first" >&2; exit 1; }
    cp "$config/$input" "$snapshot/$input"
  done
fi
python3 -I "$here/production-preflight.py" "$config" "$account"
export TF_DATA_DIR="$config/production-records-terraform"
export TF_CLI_CONFIG_FILE=/dev/null
terraform -chdir="$module" init -input=false -lockfile=readonly -reconfigure -backend-config="bucket=fbx-production-tfstate-$production_account" >/dev/null
case "$1" in
  plan)
    rm -f "$saved" "$record"
    operator_cidr="$(cat "$snapshot/production-operator-cidr")"
    ssh_public_key="$(cat "$snapshot/production-ssh.pub")"
    set +e
    terraform -chdir="$module" plan -input=false "${@:2}" -out="$saved" -var-file="$snapshot/production.tfvars.json" -var "production_account=$production_account" -var "operator_cidr=$operator_cidr" -var "ssh_public_key=$ssh_public_key"
    rc=$?
    set -e
    if [ "$rc" = 0 ] || [ "$rc" = 2 ]; then
      for input in "${inputs[@]}"; do
        cmp -s "$config/$input" "$snapshot/$input" || { rm -f "$saved"; echo "refused: $config/$input changed while planning; plan again" >&2; exit 1; }
      done
      root="$(cd "$here/../.." && pwd)"
      [ -z "$(git -C "$root" status --porcelain)" ] || { rm -f "$saved"; echo "refused: the checkout changed while planning" >&2; exit 1; }
      commit="$(git -C "$root" rev-parse HEAD)"
      tree="$(git -C "$root" rev-parse HEAD:deploy/aws/terraform/production)"
      digest="$(sha256sum "$saved" | cut -c1-64)"
      checkout="$(cd "$root" && pwd -P)"
      tfvars_sha="$(sha256sum "$snapshot/production.tfvars.json" | cut -c1-64)"
      cidr_sha="$(sha256sum "$snapshot/production-operator-cidr" | cut -c1-64)"
      key_sha="$(sha256sum "$snapshot/production-ssh.pub" | cut -c1-64)"
      printf '{"account": "%s", "checkout": "%s", "commit": "%s", "inputs": {"production-operator-cidr": "%s", "production-ssh.pub": "%s", "production.tfvars.json": "%s"}, "module_tree": "%s", "plan_sha256": "%s"}\n' \
        "$account" "$checkout" "$commit" "$cidr_sha" "$key_sha" "$tfvars_sha" "$tree" "$digest" > "$record.new"
      mv "$record.new" "$record"
    else
      rm -f "$saved"
    fi
    exit "$rc"
    ;;
  apply)
    python3 -I "$here/production-plan-check.py" provenance "$saved" "$record" "$account" "$config"
    json="$(mktemp "$config/production.plan.json.XXXXXX")"
    trap 'rm -f "$json"' EXIT
    terraform -chdir="$module" show -json "$saved" > "$json"
    python3 -I "$here/production-plan-check.py" actions "$json"
    terraform -chdir="$module" apply -input=false "$saved"
    ;;
  show) exec terraform -chdir="$module" show "${@:2}" "$saved" ;;
  output) exec terraform -chdir="$module" "$@" ;;
esac

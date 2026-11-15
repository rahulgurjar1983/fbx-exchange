#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform ansible-playbook shellcheck; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
aws="$root/deploy/aws"
module="$aws/terraform/pilot"
offline=(env -u AWS_PROFILE -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION
  AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true TF_IN_AUTOMATION=1)

terraform fmt -check -recursive "$aws"
echo "PASS: terraform fmt -check -recursive deploy/aws"

"${offline[@]}" terraform -chdir="$module" init -backend=false -input=false -lockfile=readonly -no-color >/dev/null
"${offline[@]}" terraform -chdir="$module" validate -no-color
log="$("${offline[@]}" terraform -chdir="$module" test -no-color 2>&1)" || { printf '%s\n' "$log"; echo "FAIL: terraform test" >&2; exit 1; }
printf '%s\n' "$log"
declared="$(cat "$module"/tests/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$declared" -gt 0 ] && [ "$runs" = "$declared" ] || { echo "FAIL: terraform test passed $runs of $declared declared runs" >&2; exit 1; }
echo "PASS: terraform test, every one of $runs runs passed offline on mock providers"

for playbook in pilot-site.yml pilot.yml verifier.yml; do
  ansible-playbook --syntax-check -i localhost, "$aws/ansible/$playbook" >/dev/null
done
echo "PASS: ansible-playbook --syntax-check pilot-site.yml pilot.yml verifier.yml"

shellcheck "$aws/pilot-tf.sh" "$aws/pilot-play.sh" "$root/check/pilot_deploy.sh"
echo "PASS: shellcheck pilot-tf.sh pilot-play.sh pilot_deploy.sh"

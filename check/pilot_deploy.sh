#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform ansible-playbook shellcheck; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
aws="$root/deploy/aws"
module="$aws/terraform/pilot"
offline=(env -u TF_DATA_DIR -u AWS_PROFILE -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION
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

plain="$(mktemp -d)"
trap 'rm -rf "$plain"' EXIT
mkdir "$plain/.terraform"
cp "$module"/*.tf "$module/.terraform.lock.hcl" "$plain/"
ln -s "$module/.terraform/providers" "$plain/.terraform/providers"
printf 'terraform {\n  backend "local" {}\n}\n' > "$plain/backend_override.tf"
"${offline[@]}" terraform -chdir="$plain" init -input=false -lockfile=readonly -no-color >/dev/null
graph="$("${offline[@]}" terraform -chdir="$plain" graph)"
grep -qF '"aws_sns_topic_subscription.alerts" -> "aws_sns_topic.alerts"' <<<"$graph" || { echo "FAIL: the subscription does not wait for the alerts topic" >&2; exit 1; }
for user in aws_cloudwatch_metric_alarm.replication_failure aws_cloudwatch_metric_alarm.replication_latency aws_s3_bucket_notification.replication; do
  grep -qF "\"$user\" -> \"aws_sns_topic_policy.alerts\"" <<<"$graph" || { echo "FAIL: $user does not wait for the alerts topic's policy" >&2; exit 1; }
done
echo "PASS: the subscription is created after the alerts topic, and both alarms and the bucket notification after its policy"

kept=(aws_s3_bucket.primary aws_s3_bucket.backup aws_s3_bucket_policy.primary aws_s3_bucket_policy.backup
  aws_s3_bucket_object_lock_configuration.primary aws_s3_bucket_object_lock_configuration.backup
  aws_s3_bucket_versioning.primary aws_s3_bucket_versioning.backup aws_s3_bucket_replication_configuration.primary
  aws_s3_bucket_public_access_block.primary aws_s3_bucket_public_access_block.backup aws_instance.exchange)
guards="$module/guards"
header="$(sed -n '1,/^run "/p' "$guards/kept.tftest.hcl" | sed '$d')"
each="$(mktemp -d "$module/kept-each.XXXXXX")"
trap 'rm -rf "$plain" "$each"' EXIT
for address in "${kept[@]}"; do
  printf '%s\nrun "kept" {\n  command = apply\n  plan_options {\n    target = [%s]\n  }\n}\n' "$header" "$address" > "$each/${address//./-}.tftest.hcl"
done
for dir in guards "$(basename "$each")"; do
  if log="$("${offline[@]}" terraform -chdir="$module" test -test-directory="$dir" -no-color 2>&1)"; then
    printf '%s\n' "$log"; echo "FAIL: terraform test $dir tore down every resource; prevent_destroy did not hold" >&2; exit 1
  fi
  declared="$(cat "$module/$dir"/*.tftest.hcl | grep -c '^run "' || true)"
  runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
  [ "$runs" = "$declared" ] || { printf '%s\n' "$log"; echo "FAIL: terraform test $dir passed $runs of $declared declared runs" >&2; exit 1; }
  printf '%s\n' "$log" | grep '\.\.\. pass$'
done
held="$(tr '\n' ' ' <<<"$log" | tr -s ' ' | grep -oE 'Resource [a-z0-9_.]+ has lifecycle.prevent_destroy set' | cut -d' ' -f2 | sort -u)"
[ "$held" = "$(printf '%s\n' "${kept[@]}" | sort -u)" ] || { printf '%s\n' "$log"; echo "FAIL: prevent_destroy held for: $(tr '\n' ' ' <<<"$held")" >&2; exit 1; }
echo "PASS: terraform test guards, the exchange host ignores AMI changes and prevent_destroy holds for ${kept[*]}"

for playbook in pilot-site.yml pilot.yml verifier.yml; do
  ansible-playbook --syntax-check -i localhost, "$aws/ansible/$playbook" >/dev/null
done
echo "PASS: ansible-playbook --syntax-check pilot-site.yml pilot.yml verifier.yml"

fake="$(mktemp -d)"
trap 'rm -rf "$plain" "$each" "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/config"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
printf 'data=%s umask=%s %s\n' "${TF_DATA_DIR:-}" "$(umask)" "$*" >> "$FAKE_LOG"
FAKE
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
echo 000000000000
FAKE
chmod +x "$fake/bin/terraform" "$fake/bin/aws"
echo state > "$fake/config/try-host-state-bucket"
echo 192.0.2.1/32 > "$fake/config/try-host-operator-cidr"
echo ssh-ed25519 > "$fake/config/try-host-ssh.pub"
wrapper=(env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FBX_PILOT_CONFIG="$fake/config" bash "$aws/pilot-tf.sh")
"${wrapper[@]}" apply
"${wrapper[@]}" show
"${wrapper[@]}" show -json
if grep -qv "^data=$fake/config/pilot-terraform " "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-tf.sh ran terraform with its data outside the config directory" >&2; exit 1; fi
if grep " init " "$fake/log" | grep -qv " umask=0077 "; then cat "$fake/log"; echo "FAIL: pilot-tf.sh initialised terraform with files others can read" >&2; exit 1; fi
[ "$(grep -c " \(apply\|show\|show -json\) $fake/config/pilot.plan\$" "$fake/log")" = 3 ] || { cat "$fake/log"; echo "FAIL: pilot-tf.sh apply and show did not name the saved plan" >&2; exit 1; }
for extra in "apply -auto-approve" "apply -json" "apply other.plan" "show other.plan" "show -json other.plan" "plan -out=elsewhere"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if "${wrapper[@]}" "${words[@]}" 2>/dev/null; then echo "FAIL: pilot-tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q " \(apply\|show\|plan\) " "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-tf.sh $extra reached terraform" >&2; exit 1; fi
done
echo "PASS: pilot-tf.sh applies and shows only the plan it saved (show also as -json), and refuses any other argument to either and a plan written elsewhere; its Terraform data stays owner-only in the config directory"

shellcheck "$aws/pilot-tf.sh" "$aws/pilot-play.sh" "$root/check/pilot_deploy.sh"
echo "PASS: shellcheck pilot-tf.sh pilot-play.sh pilot_deploy.sh"

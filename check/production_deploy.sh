#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform shellcheck git python3 awk grep sed sort mktemp; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
aws="$root/deploy/aws"
module="$aws/terraform/production"
pilot_account=688090942172
management_account=361248982964
account=111122223333
offline=(env -u TF_DATA_DIR -u AWS_PROFILE -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION
  AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true TF_IN_AUTOMATION=1)
for f in versions.tf variables.tf main.tf recovery.tf hosts.tf outputs.tf .terraform.lock.hcl; do
  [ -f "$module/$f" ] || { echo "FAIL: deploy/aws/terraform/production/$f does not exist" >&2; exit 1; }
done

"${offline[@]}" terraform -chdir="$module" init -backend=false -input=false -lockfile=readonly -no-color >/dev/null
"${offline[@]}" terraform -chdir="$module" validate -no-color
log="$("${offline[@]}" terraform -chdir="$module" test -no-color 2>&1)" || { printf '%s\n' "$log"; echo "FAIL: terraform test of the production module" >&2; exit 1; }
printf '%s\n' "$log"
declared="$(cat "$module"/tests/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$declared" -gt 0 ] && [ "$runs" = "$declared" ] || { echo "FAIL: the production terraform test passed $runs of $declared declared runs" >&2; exit 1; }
echo "PASS PD.1 production_records_retention_replication_backups_and_isolation_hold_in_the_plan: terraform test, every one of $runs runs passed offline on mock providers"

plain="$(mktemp -d)"
each="$(mktemp -d "$module/kept-each.XXXXXX")"
fake="$(mktemp -d)"
trap 'rm -rf "$plain" "$each" "$fake"' EXIT
mkdir "$plain/.terraform"
cp "$module"/*.tf "$module/.terraform.lock.hcl" "$plain/"
ln -s "$module/.terraform/providers" "$plain/.terraform/providers"
printf 'terraform {\n  backend "local" {}\n}\n' > "$plain/backend_override.tf"
"${offline[@]}" terraform -chdir="$plain" init -input=false -lockfile=readonly -no-color >/dev/null
graph="$("${offline[@]}" terraform -chdir="$plain" graph)"
for edge in '"aws_instance.exchange" -> "aws_kms_key.disk_primary"' '"aws_instance.verifier" -> "aws_kms_key.disk_backup"' \
  '"aws_sns_topic_subscription.alerts" -> "aws_sns_topic.alerts"' '"aws_s3_bucket_notification.replication" -> "aws_sns_topic_policy.alerts"' \
  '"aws_s3_bucket_lifecycle_configuration.database_backup" -> "aws_s3_bucket_versioning.database_backup"'; do
  grep -qF "$edge" <<<"$graph" || { echo "FAIL PD.2: the production graph lacks $edge" >&2; exit 1; }
done
if grep -E '"aws_s3_bucket_lifecycle_configuration\.[a-z_]+" -> "aws_s3_bucket(_versioning)?\.(primary|backup)"' <<<"$graph"; then
  echo "FAIL PD.2: a lifecycle rule acts on a production records bucket, so records could expire" >&2; exit 1
fi
lifecycles="$(grep -ho '^resource "aws_s3_bucket_lifecycle_configuration" "[a-z_]*"' "$module"/*.tf | sort)"
[ "$lifecycles" = 'resource "aws_s3_bucket_lifecycle_configuration" "database_backup"' ] || { printf '%s\n' "$lifecycles"; echo "FAIL PD.2: the production module has lifecycle rules other than the database backup's" >&2; exit 1; }
target="$(awk '/^resource "aws_s3_bucket_lifecycle_configuration" "database_backup" \{/,/^\}/' "$module"/*.tf | grep -E '^  bucket +=' | tr -s ' ')"
[ "$target" = ' bucket = aws_s3_bucket.database_backup.id' ] || { printf '%s\n' "$target"; echo "FAIL PD.2: the database backup's lifecycle rule is not on the database backup bucket" >&2; exit 1; }
if grep -nE '^resource "(aws_iam_access_key|aws_iam_user)"' "$module"/*.tf; then echo "FAIL PD.2: the production module makes an IAM user or access key" >&2; exit 1; fi
echo "PASS PD.2 no_lifecycle_rule_reaches_a_production_records_bucket_and_each_disk_takes_its_regions_key: the graph has each host on its region's disk key, the alerts subscription after its topic, and the only lifecycle rule on the database backup bucket; no IAM user or key"

kept=(aws_s3_bucket.primary aws_s3_bucket.backup aws_s3_bucket.database_backup aws_s3_bucket_policy.primary aws_s3_bucket_policy.backup
  aws_s3_bucket_object_lock_configuration.primary aws_s3_bucket_object_lock_configuration.backup aws_s3_bucket_object_lock_configuration.database_backup
  aws_s3_bucket_versioning.primary aws_s3_bucket_versioning.backup aws_s3_bucket_versioning.database_backup aws_s3_bucket_replication_configuration.primary
  aws_s3_bucket_public_access_block.primary aws_s3_bucket_public_access_block.backup aws_instance.exchange aws_kms_key.disk_primary aws_kms_key.disk_backup)
header="$(sed -n '1,/^run "/p' "$module/guards/kept.tftest.hcl" | sed '$d')"
for address in "${kept[@]}"; do
  printf '%s\nrun "kept" {\n  command = apply\n  plan_options {\n    target = [%s]\n  }\n}\n' "$header" "$address" > "$each/${address//./-}.tftest.hcl"
done
for dir in guards "$(basename "$each")"; do
  if log="$("${offline[@]}" terraform -chdir="$module" test -test-directory="$dir" -no-color 2>&1)"; then
    printf '%s\n' "$log"; echo "FAIL PD.3: terraform test $dir tore down every production resource; prevent_destroy did not hold" >&2; exit 1
  fi
  declared="$(cat "$module/$dir"/*.tftest.hcl | grep -c '^run "' || true)"
  runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
  [ "$runs" = "$declared" ] || { printf '%s\n' "$log"; echo "FAIL PD.3: terraform test $dir passed $runs of $declared declared runs" >&2; exit 1; }
done
held="$(tr '\n' ' ' <<<"$log" | tr -s ' ' | grep -oE 'Resource [a-z0-9_.]+ has lifecycle.prevent_destroy set' | cut -d' ' -f2 | sort -u)"
[ "$held" = "$(printf '%s\n' "${kept[@]}" | sort -u)" ] || { printf '%s\n' "$log"; echo "FAIL PD.3: prevent_destroy held for: $(tr '\n' ' ' <<<"$held")" >&2; exit 1; }
echo "PASS PD.3 production_records_keys_and_host_survive_a_destroy: the exchange host ignores AMI changes and prevent_destroy holds for ${kept[*]}"

providers="$(awk '/^provider "aws" \{/,/^\}/' "$module"/*.tf)"
[ "$(grep -c '^provider "aws" {' <<<"$providers")" = 2 ] || { echo "FAIL PD.4: the production module does not have exactly its primary and backup aws providers" >&2; exit 1; }
[ "$(grep -cxF '  allowed_account_ids = [var.production_account]' <<<"$providers")" = 2 ] || { printf '%s\n' "$providers"; echo "FAIL PD.4: an aws provider does not allow the production account alone" >&2; exit 1; }
[ "$(grep -cxF '      "fbx-env"  = "production"' <<<"$providers")" = 2 ] || { printf '%s\n' "$providers"; echo "FAIL PD.4: an aws provider does not tag every resource fbx-env=production" >&2; exit 1; }
if grep -n "$pilot_account\|$management_account\|fbx-pilot" "$module"/*.tf | grep -vF ':    condition     = !contains(["688090942172", "361248982964"], var.production_account)' | grep -vF ':    error_message = "production_account may not be the pilot'"'"'s account 688090942172 or the management account 361248982964'; then
  echo "FAIL PD.4: the production module names the pilot or management account, or a pilot resource, outside the validation that refuses them" >&2; exit 1
fi
backend="$(awk '/^  backend "s3" \{/,/^  \}/' "$module/versions.tf" | tr -s ' ')"
for want in ' key = "fbx-production/records.tfstate"' ' region = "us-east-1"' ' dynamodb_table = "fbx-production-tflock"' ' encrypt = true'; do
  grep -qxF "$want" <<<"$backend" || { printf '%s\n' "$backend"; echo "FAIL PD.4: the production state backend lacks$want" >&2; exit 1; }
done
echo "PASS PD.4 production_state_and_providers_are_its_own: both aws providers allow only var.production_account and tag fbx-env=production, the module names no pilot account or resource, and the state is fbx-production/records.tfstate under fbx-production-tflock"

mkdir -p "$fake/bin" "$fake/config" "$fake/repo/deploy/aws/terraform/production"
for f in production-tf.sh production-state-bucket.sh production-preflight.py age-recipients.py; do
  [ -f "$aws/$f" ] || { echo "FAIL PD.5: deploy/aws/$f does not exist" >&2; exit 1; }
  cp "$aws/$f" "$fake/repo/deploy/aws/"
done
cp -r "$aws/ansible" "$fake/repo/deploy/aws/ansible"
cp "$module/hosts.tf" "$fake/repo/deploy/aws/terraform/production/"
python3 -I - "$fake/repo/deploy/aws/ansible/pilot.yml" <<'GUARD'
import sys
path = sys.argv[1]
text = open(path).read()
guard = "  tasks:\n    - name: The #496 metadata guard, a stand-in for the real task\n      ansible.builtin.command:\n        argv: [iptables, -I, DOCKER-USER, \"!\", -i, fbx-default, -d, 169.254.169.254/32, -j, DROP]\n"
if "  tasks:\n" not in text:
    sys.exit(f"FAIL PD.6: {path} has no tasks list for the stand-in #496 guard")
open(path, "w").write(text.replace("  tasks:\n", guard, 1))
GUARD
git -C "$fake/repo" init -q
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m copy
copy="$fake/repo/deploy/aws"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
printf 'terraform data=%s umask=%s account=%s cidr=%s %s\n' "${TF_DATA_DIR:-}" "$(umask)" "${TF_VAR_production_account:-}" "${TF_VAR_operator_cidr:-}" "$*" >> "$FAKE_LOG"
FAKE
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
  "s3api head-bucket "* | "dynamodb describe-table "*) exit 254 ;;
esac
FAKE
chmod +x "$fake/bin/"*
config="$fake/config"
printf '%s\n' "$account" > "$config/production-account-id"
printf '{"alert_email":"alerts@example.invalid","budget_usd":"80","exchange_ami":"ami-0123456789abcdef0","production_domain":"exchange.example.test"}\n' > "$config/production.tfvars.json"
chmod 600 "$config/production.tfvars.json"
echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIProductionProductionProductionProductionPro owner" > "$config/production-ssh.pub"
echo 203.0.113.7/32 > "$config/production-operator-cidr"
python3 -I - "$config/production-recovery-recipients" <<'PY'
import sys
cs = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
gen = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
def pm(vals):
    c = 1
    for v in vals:
        t = c >> 25
        c = (c & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            c ^= gen[i] if ((t >> i) & 1) else 0
    return c
data = [cs.index(ch) for ch in "p" * 52]
chk = pm([ord(c) >> 5 for c in "age"] + [0] + [ord(c) & 31 for c in "age"] + data + [0] * 6) ^ 1
open(sys.argv[1], "w").write("age1" + "p" * 52 + "".join(cs[(chk >> 5 * (5 - i)) & 31] for i in range(6)) + "\n")
PY
as() { env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT="$1" FBX_PRODUCTION_CONFIG="$config" "${@:2}"; }

for caller in "$pilot_account" "$management_account"; do
  for run in "production-tf.sh plan" "production-tf.sh apply" "production-state-bucket.sh"; do
    : > "$fake/log"
    read -r -a words <<<"$run"
    if as "$caller" bash "$copy/${words[0]}" "${words[@]:1}" 2>"$fake/err"; then echo "FAIL PD.5: $run ran with account $caller's credentials" >&2; exit 1; fi
    grep -qF "not the production account $account" "$fake/err" || { cat "$fake/err"; echo "FAIL PD.5: $run did not say why it refused account $caller" >&2; exit 1; }
    if grep -v '^aws sts get-caller-identity ' "$fake/log" | grep -q .; then cat "$fake/log"; echo "FAIL PD.5: $run acted with account $caller's credentials before it refused" >&2; exit 1; fi
  done
done
mv "$config/production-account-id" "$config/held"
: > "$fake/log"
if as "$account" bash "$copy/production-tf.sh" plan 2>"$fake/err"; then echo "FAIL PD.5: production-tf.sh ran with no production account file" >&2; exit 1; fi
if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL PD.5: production-tf.sh called a tool with no production account file" >&2; exit 1; fi
mv "$config/held" "$config/production-account-id"
echo "PASS PD.5 pilot_and_management_credentials_never_reach_production: production-tf.sh plan and apply and production-state-bucket.sh refuse the pilot's and the management account's credentials before any call but sts, and production-tf.sh calls nothing without the production account file"

: > "$fake/log"
wrapper=(as "$account" bash "$copy/production-tf.sh")
"${wrapper[@]}" plan > "$fake/out"
"${wrapper[@]}" plan -detailed-exitcode > "$fake/out"
"${wrapper[@]}" apply > "$fake/out"
"${wrapper[@]}" show > "$fake/out"
"${wrapper[@]}" show -json > "$fake/out"
"${wrapper[@]}" output -raw primary_bucket > "$fake/out"
prefix="terraform data=$config/production-records-terraform umask=0077 account=$account cidr=203.0.113.7/32 -chdir=$copy/terraform/production"
init="$(grep '^terraform .* init ' "$fake/log")"
if [ "$(grep -c . <<<"$init")" != 6 ] || grep -qvxF "$prefix init -input=false -reconfigure -backend-config=bucket=fbx-production-tfstate-$account" <<<"$init"; then
  cat "$fake/log"; echo "FAIL PD.6: production-tf.sh did not initialise the production account's state bucket, owner-only, with its data in the config directory" >&2; exit 1
fi
for want in "plan -input=false -var-file=$config/production.tfvars.json -out=$config/production.plan" "plan -input=false -detailed-exitcode -var-file=$config/production.tfvars.json -out=$config/production.plan" \
  "apply -input=false $config/production.plan" "show $config/production.plan" "show -json $config/production.plan" "output -raw primary_bucket"; do
  grep -qxF "$prefix $want" "$fake/log" || { cat "$fake/log"; echo "FAIL PD.6: production-tf.sh did not run terraform $want" >&2; exit 1; }
done
for extra in "destroy" "destroy -auto-approve" "apply -auto-approve" "apply other.plan" "show other.plan" "plan -out=elsewhere" "plan -input=true" "plan -destroy" "state rm aws_s3_bucket.primary" "import x y" "console"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if "${wrapper[@]}" "${words[@]}" > /dev/null 2>&1; then echo "FAIL PD.6: production-tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q '^terraform ' "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh $extra reached terraform" >&2; exit 1; fi
done
chmod 644 "$config/production.tfvars.json"
: > "$fake/log"
if "${wrapper[@]}" apply > "$fake/out" 2>&1; then echo "FAIL PD.6: production-tf.sh applied with a world-readable tfvars file" >&2; exit 1; fi
grep -q '^FAIL P4 ' "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh did not show the preflight's FAIL P4" >&2; exit 1; }
if grep -q '^terraform ' "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh reached terraform after the preflight failed" >&2; exit 1; fi
chmod 600 "$config/production.tfvars.json"
echo "PASS PD.6 the_production_apply_is_one_reviewed_plan_behind_the_preflight: production-tf.sh keeps the state in fbx-production-tfstate-<account>, plans into its saved plan with the owner's JSON tfvars, applies and shows only that plan, refuses destroy, state changes, imports and any other plan file, and runs nothing after a failed preflight"

: > "$fake/log"
as "$account" bash "$copy/production-state-bucket.sh" > "$fake/out"
for want in "aws s3api create-bucket --region us-east-1 --bucket fbx-production-tfstate-$account" \
  "aws s3api put-bucket-versioning --region us-east-1 --bucket fbx-production-tfstate-$account --versioning-configuration Status=Enabled" \
  "aws s3api put-bucket-tagging --region us-east-1 --bucket fbx-production-tfstate-$account --tagging TagSet=[{Key=fbx-env,Value=production}]"; do
  grep -qxF "$want" "$fake/log" || { cat "$fake/log"; echo "FAIL PD.7: production-state-bucket.sh did not run $want" >&2; exit 1; }
done
grep -q "^aws dynamodb create-table --region us-east-1 --table-name fbx-production-tflock " "$fake/log" || { cat "$fake/log"; echo "FAIL PD.7: production-state-bucket.sh did not make fbx-production-tflock" >&2; exit 1; }
echo "PASS PD.7 production_state_lives_in_the_production_account: production-state-bucket.sh makes fbx-production-tfstate-<account> versioned and tagged fbx-env=production, and the lock table fbx-production-tflock, in us-east-1"

shellcheck "$aws/production-tf.sh" "$aws/production-state-bucket.sh" "$root/check/production_deploy.sh"
echo "PASS: shellcheck production-tf.sh production-state-bucket.sh production_deploy.sh"
python3 -I "$root/check/production_preflight_selftest.py"

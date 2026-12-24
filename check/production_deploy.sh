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
  '"aws_sns_topic_subscription.alerts" -> "aws_sns_topic.alerts"' '"aws_s3_bucket_notification.database_backup" -> "aws_sns_topic_policy.database_backup_events"' \
  '"aws_s3_bucket_notification.replication" -> "aws_sns_topic_policy.alerts"' '"aws_sns_topic_subscription.backup_alerts" -> "aws_sns_topic.backup_alerts"' \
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
for pair in "exchange disk_primary" "verifier disk_backup"; do
  read -r host key <<<"$pair"
  block="$(awk "/^resource \"aws_instance\" \"$host\" \\{/,/^\\}/" "$module"/*.tf)"
  grep -qxF "    kms_key_id  = aws_kms_key.$key.arn" <<<"$block" || { printf '%s\n' "$block"; echo "FAIL PD.2: the $host host's root disk does not name aws_kms_key.$key as its key" >&2; exit 1; }
done
echo "PASS PD.2 no_lifecycle_rule_reaches_a_production_records_bucket_and_each_disk_takes_its_regions_key: each host's root disk names its region's disk key, both alerts subscriptions follow their topics, replication events and B1's delete-marker events follow their topics' policies, the only lifecycle rule is on the database backup bucket, and no IAM user or key exists"

kept=(aws_s3_bucket.primary aws_s3_bucket.backup aws_s3_bucket.database_backup aws_s3_bucket_policy.primary aws_s3_bucket_policy.backup
  aws_s3_bucket_object_lock_configuration.primary aws_s3_bucket_object_lock_configuration.backup aws_s3_bucket_object_lock_configuration.database_backup
  aws_s3_bucket_versioning.primary aws_s3_bucket_versioning.backup aws_s3_bucket_versioning.database_backup aws_s3_bucket_replication_configuration.primary
  aws_s3_bucket_public_access_block.primary aws_s3_bucket_public_access_block.backup aws_instance.exchange aws_kms_key.disk_primary aws_kms_key.disk_backup
  aws_s3_bucket_policy.database_backup aws_s3_bucket_public_access_block.database_backup aws_eip.exchange aws_dlm_lifecycle_policy.exchange_disk)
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
for variable in budget_email alert_subscription; do
  awk "/^variable \"$variable\" \\{/,/^\\}/" "$module/variables.tf" | grep -qxF '  sensitive = true' || { echo "FAIL PD.4: variable $variable is not sensitive, so plan and show print it" >&2; exit 1; }
done
backend="$(awk '/^  backend "s3" \{/,/^  \}/' "$module/versions.tf" | tr -s ' ')"
for want in ' key = "fbx-production/records.tfstate"' ' region = "us-east-1"' ' dynamodb_table = "fbx-production-tflock"' ' encrypt = true'; do
  grep -qxF "$want" <<<"$backend" || { printf '%s\n' "$backend"; echo "FAIL PD.4: the production state backend lacks$want" >&2; exit 1; }
done
echo "PASS PD.4 production_state_and_providers_are_its_own: both aws providers allow only var.production_account and tag fbx-env=production, the module names no pilot account or resource, budget_email and alert_subscription are sensitive, and the state is fbx-production/records.tfstate under fbx-production-tflock"

mkdir -p "$fake/bin" "$fake/config" "$fake/repo/deploy/aws/terraform/production"
mkdir -p "$fake/repo/specs" "$fake/repo/check" "$fake/home"
cp "$root/specs/001zze-production-records.md" "$fake/repo/specs/"
printf 'def the_row(problems):\n    check("3.99", "the_metadata_guard_lets_only_the_exempt_network_reach_the_endpoint", problems)\n\n\ndef main():\n    the_row([])\n' > "$fake/repo/check/pilot_play.py"
for f in production-tf.sh production-state-bucket.sh production-endpoints.sh production-preflight.py production-plan-check.py age-recipients.py; do
  [ -f "$aws/$f" ] || { echo "FAIL PD.5: deploy/aws/$f does not exist" >&2; exit 1; }
  cp "$aws/$f" "$fake/repo/deploy/aws/"
done
cp -r "$aws/ansible" "$fake/repo/deploy/aws/ansible"
cp "$module"/*.tf "$module/.terraform.lock.hcl" "$module/updates-allowed.json" "$fake/repo/deploy/aws/terraform/production/"
cp "$root/.gitignore" "$fake/repo/"
python3 -I - "$fake/repo/deploy/aws/ansible/pilot.yml" "$root/specs/001zze-production-records.md" <<'GUARD'
import re, sys
path, spec = sys.argv[1], open(sys.argv[2]).read()
block = re.search(r"\*\*Canonical #496 tasks[^\n]*\n\n```yaml\n(.*?)```", spec, re.S)
if not block:
    sys.exit("FAIL PD.6: the spec holds no canonical #496 tasks block")
text = open(path).read()
if "  tasks:\n" not in text:
    sys.exit(f"FAIL PD.6: {path} has no tasks list for the canonical #496 tasks")
tasks = "".join("    " + line + "\n" for line in block.group(1).splitlines())
open(path, "w").write(text.replace("  tasks:\n", "  tasks:\n" + tasks, 1))
GUARD
git -C "$fake/repo" init -q
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m copy
copy="$fake/repo/deploy/aws"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
printf 'terraform data=%s umask=%s cli=%s %s\n' "${TF_DATA_DIR:-}" "$(umask)" "${TF_CLI_CONFIG_FILE:-}" "$*" >> "$FAKE_LOG"
for a in "$@"; do
  case "$a" in -out=*) printf '%s' "${FAKE_PLAN_BYTES:-plan bytes}" > "${a#-out=}" ;; esac
done
case " $* " in *" plan "*) [ -z "${FAKE_EDIT:-}" ] || printf 'edited while planning\n' > "$FAKE_EDIT" ;; esac
case " $* " in *" show -json "*) cat "$FAKE_PLAN_JSON" ;; esac
exit 0
FAKE
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
role=fbx-production-admin
roles="{\"Roles\":[{\"RoleName\":\"$role\",\"AssumeRolePolicyDocument\":{\"Version\":\"2012-10-17\",\"Statement\":[{\"Effect\":\"Allow\",\"Principal\":{\"AWS\":\"arn:aws:iam::$FAKE_ACCOUNT:root\"},\"Action\":\"sts:AssumeRole\",\"Condition\":{\"Bool\":{\"aws:MultiFactorAuthPresent\":\"true\"}}}]}}]}"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
  "sts get-caller-identity --output json") echo "{\"Account\":\"$FAKE_ACCOUNT\",\"Arn\":\"arn:aws:sts::$FAKE_ACCOUNT:assumed-role/$role/owner\"}" ;;
  "iam list-saml-providers --output json") echo '{"SAMLProviderList":[]}' ;;
  "iam list-open-id-connect-providers --output json") echo '{"OpenIDConnectProviderList":[]}' ;;
  "iam list-roles --output json") echo "$roles" ;;
  "iam get-role --role-name $role --output json") python3 -c 'import json,sys; print(json.dumps({"Role": json.loads(sys.argv[1])["Roles"][0]}))' "$roles" ;;
  "organizations describe-organization --output json") echo "An error occurred (AWSOrganizationsNotInUseException) when calling the DescribeOrganization operation" >&2; exit 254 ;;
  "s3api head-bucket "* | "dynamodb describe-table "*) exit 254 ;;
esac
FAKE
chmod +x "$fake/bin/"*
config="$fake/config"
printf '%s\n' "$account" > "$config/production-account-id"
printf '{"budget_email":"budget@example.invalid","budget_usd":"80","exchange_ami":"ami-0123456789abcdef0","production_domain":"exchange.example.test","alert_subscription":null}\n' > "$config/production.tfvars.json"
chmod 600 "$config/production.tfvars.json"
key="ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIProductionProductionProductionProductionPro owner"
echo "$key" > "$config/production-ssh.pub"
echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPilotPilotPilotPilotPilotPilotPilotPilotPilotPi owner" > "$config/try-host-ssh.pub"
echo 203.0.113.7/32 > "$config/production-operator-cidr"
python3 -I - "$config" <<'PY'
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
for name, ch in (("production-recovery-recipients", "p"), ("pilot-recovery-recipients", "q")):
    data = [cs.index(x) for x in ch * 52]
    chk = pm([ord(c) >> 5 for c in "age"] + [0] + [ord(c) & 31 for c in "age"] + data + [0] * 6) ^ 1
    open(f"{sys.argv[1]}/{name}", "w").write("age1" + ch * 52 + "".join(cs[(chk >> 5 * (5 - i)) & 31] for i in range(6)) + "\n")
PY
plan_json() {
  python3 -I - "$fake/plan.json" "$1" <<'PY'
import json, sys
path, case = sys.argv[1], sys.argv[2]
alarm = {"alarm_name": "fbx-production-replication-failure", "threshold": 1, "actions_enabled": False, "treat_missing_data": "missing"}
def change(address, kind, actions, before=None, after=None):
    c = {"actions": actions, "before": before, "after": after, "after_unknown": {}}
    mode = "data" if address.startswith("data.") else "managed"
    return {"address": address, "mode": mode, "type": kind, "change": c}
declared = [{"address": "aws_s3_bucket.primary", "mode": "managed", "type": "aws_s3_bucket"}]
changes = [change("aws_s3_bucket.primary", "aws_s3_bucket", ["create"]),
           change("aws_sns_topic.alerts", "aws_sns_topic", ["create"]),
           change('aws_ecr_repository.service["fbx-exchange"]', "aws_ecr_repository", ["create"]),
           change("aws_instance.verifier[0]", "aws_instance", ["create"]),
           change("data.aws_caller_identity.current", "aws_caller_identity", ["read"])]
armed = dict(alarm, actions_enabled=True, treat_missing_data="breaching")
if case == "arm":
    changes.append(change("aws_cloudwatch_metric_alarm.replication_failure", "aws_cloudwatch_metric_alarm", ["update"], alarm, armed))
elif case == "update-unlisted-attribute":
    changes.append(change("aws_cloudwatch_metric_alarm.replication_failure", "aws_cloudwatch_metric_alarm", ["update"], alarm, dict(armed, threshold=5)))
elif case == "update-unlisted-address":
    changes.append(change("aws_sns_topic.alerts", "aws_sns_topic", ["update"], {"name": "fbx-production-alerts", "policy": "a"}, {"name": "fbx-production-alerts", "policy": "b"}))
elif case == "update-unknown-after":
    c = change("aws_cloudwatch_metric_alarm.replication_failure", "aws_cloudwatch_metric_alarm", ["update"], alarm, dict(alarm, actions_enabled=True))
    c["change"]["after_unknown"] = {"threshold": True}
    changes.append(c)
elif case == "delete":
    changes[1]["change"]["actions"] = ["delete"]
elif case == "replace":
    changes[1]["change"]["actions"] = ["delete", "create"]
elif case == "replace-create-first":
    changes[1]["change"]["actions"] = ["create", "delete"]
elif case == "undeclared":
    declared.append({"address": "aws_iam_user.backdoor", "mode": "managed", "type": "aws_iam_user"})
    changes.append(change("aws_iam_user.backdoor", "aws_iam_user", ["create"]))
elif case == "undeclared-name":
    changes.append(change("aws_s3_bucket.extra", "aws_s3_bucket", ["create"]))
elif case == "no-changes-list":
    changes = None
plan = {"format_version": "1.2", "configuration": {"root_module": {"resources": declared}}}
if changes is not None:
    plan["resource_changes"] = changes
json.dump(plan, open(path, "w"))
PY
}
as() { env HOME="$fake/home" PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT="$1" FAKE_PLAN_JSON="$fake/plan.json" FBX_PRODUCTION_CONFIG="$config" "${@:2}"; }

for caller in "$pilot_account" "$management_account"; do
  for run in "production-tf.sh plan" "production-tf.sh apply" "production-state-bucket.sh"; do
    : > "$fake/log"
    read -r -a words <<<"$run"
    if as "$caller" bash "$copy/${words[0]}" "${words[@]:1}" 2>"$fake/err"; then echo "FAIL PD.5: $run ran with account $caller's credentials" >&2; exit 1; fi
    grep -qF "not the production account $account" "$fake/err" || { cat "$fake/err"; echo "FAIL PD.5: $run did not say why it refused account $caller" >&2; exit 1; }
    if grep -v '^aws sts get-caller-identity --query Account --output text$' "$fake/log" | grep -q .; then cat "$fake/log"; echo "FAIL PD.5: $run acted with account $caller's credentials before it refused" >&2; exit 1; fi
  done
done
mv "$config/production-account-id" "$config/held"
: > "$fake/log"
if as "$account" bash "$copy/production-tf.sh" plan 2>"$fake/err"; then echo "FAIL PD.5: production-tf.sh ran with no production account file" >&2; exit 1; fi
if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL PD.5: production-tf.sh called a tool with no production account file" >&2; exit 1; fi
mv "$config/held" "$config/production-account-id"
echo "PASS PD.5 pilot_and_management_account_callers_are_refused_before_any_call: production-tf.sh plan and apply and production-state-bucket.sh refuse a caller whose account is the pilot's or the management account's before any call but sts, and production-tf.sh calls nothing without the production account file (a production-account session reached from outside is P12's, PF.1)"

wrapper=(as "$account" bash "$copy/production-tf.sh")
saved="$config/production.plan"
vars_tail="-var-file=$config/production.plan.inputs/production.tfvars.json -var production_account=$account -var operator_cidr=203.0.113.7/32 -var ssh_public_key=$key"
prefix="terraform data=$config/production-records-terraform umask=0077 cli=/dev/null -chdir=$copy/terraform/production"
plan_json good
: > "$fake/log"
for run in "plan" "plan -detailed-exitcode" "show" "show -json" "output" "output -json" "output -raw primary_bucket"; do
  read -r -a words <<<"$run"
  "${wrapper[@]}" "${words[@]}" > "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh $run was refused" >&2; exit 1; }
done
init="$(grep '^terraform .* init ' "$fake/log")"
if [ "$(grep -c . <<<"$init")" != 7 ] || grep -qvxF "$prefix init -input=false -lockfile=readonly -reconfigure -backend-config=bucket=fbx-production-tfstate-$account" <<<"$init"; then
  cat "$fake/log"; echo "FAIL PD.6: production-tf.sh did not initialise the production account's state bucket, owner-only, with its data in the config directory" >&2; exit 1
fi
for want in "plan -input=false -out=$saved $vars_tail" "plan -input=false -detailed-exitcode -out=$saved $vars_tail" \
  "show $saved" "show -json $saved" "output" "output -json" "output -raw primary_bucket"; do
  grep -qxF "$prefix $want" "$fake/log" || { cat "$fake/log"; echo "FAIL PD.6: production-tf.sh did not run terraform $want" >&2; exit 1; }
done
for extra in "destroy" "destroy -auto-approve" "apply -auto-approve" "apply other.plan" "show other.plan" "show -json other.plan" "output -raw" "output -raw a;b" "output -state=x" \
  "plan -out=elsewhere" "plan -input=true" "plan -destroy" "plan -destroy=true" "plan --destroy" "plan -detailed-exitcode -destroy" "plan -var=operator_cidr=0.0.0.0/0" \
  "plan -var operator_cidr=0.0.0.0/0" "plan -var-file=other.tfvars" "plan --var-file=other.tfvars" "plan -target=aws_sns_topic.alerts" "plan -replace=aws_instance.exchange" \
  "plan -lock=false" "plan -refresh=false" "plan -detailed-exitcode -detailed-exitcode" "refresh" "state rm aws_s3_bucket.primary" "import x y" "console" "init" "workspace new x"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if "${wrapper[@]}" "${words[@]}" > /dev/null 2>&1; then echo "FAIL PD.6: production-tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q '^terraform ' "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh $extra reached terraform" >&2; exit 1; fi
done
for variable in TF_CLI_ARGS=-destroy TF_CLI_ARGS_plan=-destroy TF_CLI_ARGS_apply=-auto-approve TF_WORKSPACE=other TF_VAR_operator_cidr=0.0.0.0/0 TF_VAR_ssh_public_key=ssh-ed25519 \
  TF_CLI_CONFIG_FILE=/tmp/other.tfrc AWS_ENDPOINT_URL=http://127.0.0.1:1 AWS_ENDPOINT_URL_STS=http://127.0.0.1:1 AWS_ENDPOINT_URL_S3=http://127.0.0.1:1 \
  AWS_S3_ENDPOINT=http://127.0.0.1:1 AWS_STS_ENDPOINT=http://127.0.0.1:1 AWS_IAM_ENDPOINT=http://127.0.0.1:1 AWS_DYNAMODB_ENDPOINT=http://127.0.0.1:1; do
  : > "$fake/log"
  if as "$account" env "$variable" bash "$copy/production-tf.sh" plan > "$fake/out" 2>&1; then echo "FAIL PD.6: production-tf.sh ran with $variable in its environment" >&2; exit 1; fi
  grep -qF "${variable%%=*}" "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh did not name ${variable%%=*} when it refused" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh called a tool with $variable in its environment" >&2; exit 1; fi
done
for rc in .terraformrc terraform.rc; do
  for body in 'provider_installation {\n  dev_overrides {\n    "hashicorp/aws" = "/tmp/aws"\n  }\n  direct {}\n}' 'provider_installation {\n  filesystem_mirror {\n    path = "/tmp/mirror"\n  }\n}'; do
    : > "$fake/log"
    printf '%b\n' "$body" > "$fake/home/$rc"
    if "${wrapper[@]}" plan > "$fake/out" 2>&1; then echo "FAIL PD.6: production-tf.sh planned with provider_installation in ~/$rc" >&2; exit 1; fi
    grep -qF "$rc" "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh did not name ~/$rc when it refused" >&2; exit 1; }
    if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh called a tool with provider_installation in ~/$rc" >&2; exit 1; fi
    rm -f "$fake/home/$rc"
  done
done
mkdir -p "$fake/home/.terraform.d"
printf 'provider_installation {\n  dev_overrides {\n    "hashicorp/aws" = "/tmp/aws"\n  }\n  direct {}\n}\n' > "$fake/home/.terraform.d/stale.tfrc"
: > "$fake/log"
"${wrapper[@]}" plan > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh refused a plan with a stale ~/.terraform.d/*.tfrc it should make Terraform ignore" >&2; exit 1; }
if grep '^terraform ' "$fake/log" | grep -qv " cli=/dev/null "; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh ran terraform without TF_CLI_CONFIG_FILE=/dev/null, so ~/.terraform.d/*.tfrc applies" >&2; exit 1; fi
rm -rf "$fake/home/.terraform.d"
for planted in "config:[default]\nendpoint_url = http://127.0.0.1:1" "config:[default]\nservices = local\n\n[services local]\nsts =\n  endpoint_url = http://127.0.0.1:1" \
  "config:[profile other]\nregion = us-east-1\n\n[services unused]\ns3 =\n  endpoint_url = http://127.0.0.1:1" "credentials:[default]\nendpoint_url = http://127.0.0.1:1" \
  "other:[default]\nendpoint_url = http://127.0.0.1:1"; do
  kind="${planted%%:*}"
  body="${planted#*:}"
  : > "$fake/log"
  mkdir -p "$fake/home/.aws"
  case "$kind" in
    config) printf '%b\n' "$body" > "$fake/home/.aws/config"; run=("${wrapper[@]}") ;;
    credentials) printf '%b\n' "$body" > "$fake/home/.aws/credentials"; run=("${wrapper[@]}") ;;
    other) printf '%b\n' "$body" > "$fake/other-aws-config"; run=(as "$account" env AWS_CONFIG_FILE="$fake/other-aws-config" bash "$copy/production-tf.sh") ;;
  esac
  if "${run[@]}" plan > "$fake/out" 2>&1; then echo "FAIL PD.6: production-tf.sh planned with an endpoint setting in the $kind file" >&2; exit 1; fi
  grep -qF "endpoint" "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh did not say why it refused the $kind file" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh called a tool with an endpoint setting in the $kind file" >&2; exit 1; fi
  rm -rf "$fake/home/.aws" "$fake/other-aws-config"
done
mkdir -p "$fake/home/.aws"
printf '[default]\nregion = us-east-1\n\n[profile fbx-production]\nregion = us-east-1\n' > "$fake/home/.aws/config"
printf '[default]\naws_access_key_id = AKIAEXAMPLEEXAMPLE00\n' > "$fake/home/.aws/credentials"
"${wrapper[@]}" plan > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh refused shared AWS config with no endpoint setting" >&2; exit 1; }
rm -rf "$fake/home/.aws"
printf 'plugin_cache_dir = "/tmp/cache"\n' > "$fake/home/.terraformrc"
"${wrapper[@]}" plan > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh refused a ~/.terraformrc with no provider_installation" >&2; exit 1; }
rm -f "$fake/home/.terraformrc"
modfolder="$copy/terraform/production"
for planted in terraform.tfvars terraform.tfvars.json extra.auto.tfvars extra.auto.tfvars.json override.tf main_override.tf override.tf.json; do
  : > "$fake/log"
  printf '{}\n' > "$modfolder/$planted"
  if "${wrapper[@]}" plan > "$fake/out" 2>&1; then echo "FAIL PD.6: production-tf.sh planned with $planted in the module folder" >&2; exit 1; fi
  grep -qF "$planted" "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh did not name $planted when it refused" >&2; exit 1; }
  if grep -q '^terraform ' "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh reached terraform with $planted in the module folder" >&2; exit 1; fi
  rm -f "$modfolder/$planted"
done
chmod 644 "$config/production.tfvars.json"
: > "$fake/log"
if "${wrapper[@]}" plan > "$fake/out" 2>&1; then echo "FAIL PD.6: production-tf.sh planned with a world-readable tfvars file" >&2; exit 1; fi
grep -q '^FAIL P4 ' "$fake/out" || { cat "$fake/out"; echo "FAIL PD.6: production-tf.sh did not show the preflight's FAIL P4" >&2; exit 1; }
if grep -q '^terraform ' "$fake/log"; then cat "$fake/log"; echo "FAIL PD.6: production-tf.sh reached terraform after the preflight failed" >&2; exit 1; fi
chmod 600 "$config/production.tfvars.json"
echo "PASS PD.6 the_wrapper_runs_only_its_own_commands_with_its_own_values: production-tf.sh accepts exactly plan [-detailed-exitcode], show [-json], output [-json | -raw <name>] and apply, passes the owner's values as the last -var, refuses every other argument (-destroy in each spelling, -var, -var-file, -target, -replace, -lock, -refresh), any TF_CLI_ARGS, TF_WORKSPACE, TF_VAR_, TF_CLI_CONFIG_FILE, AWS_ENDPOINT_URL or the S3 backend's deprecated AWS_S3_ENDPOINT, AWS_STS_ENDPOINT, AWS_IAM_ENDPOINT or AWS_DYNAMODB_ENDPOINT in its environment, a provider_installation block in ~/.terraformrc or ~/terraform.rc, an endpoint_url or services section in the shared AWS config or credentials file, and any tfvars or override file in the module folder, each before any tool runs; it runs terraform with TF_CLI_CONFIG_FILE=/dev/null, so a stale ~/.terraform.d/*.tfrc never applies, and init with -lockfile=readonly; and it runs nothing after a failed preflight"

record="$saved.provenance.json"
commit="$(git -C "$fake/repo" rev-parse HEAD)"
tree="$(git -C "$fake/repo" rev-parse HEAD:deploy/aws/terraform/production)"
replan() {
  rm -f "$saved" "$record"
  "${wrapper[@]}" plan > "$fake/out" || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh plan failed" >&2; exit 1; }
  [ ! -e "$saved.inputs" ] || { echo "FAIL PD.7: production-tf.sh left its input snapshot behind after the plan" >&2; exit 1; }
}
replan
python3 -I - "$record" "$commit" "$tree" "$account" "$(printf '%s' 'plan bytes' | sha256sum | cut -c1-64)" "$(cd "$fake/repo" && pwd -P)" "$config" <<'PY' || exit 1
import hashlib, json, sys
path, commit, tree, account, digest, checkout, config = sys.argv[1:8]
got = json.load(open(path))
inputs = {n: hashlib.sha256(open(f"{config}/{n}", "rb").read()).hexdigest() for n in ("production.tfvars.json", "production-operator-cidr", "production-ssh.pub")}
want = {"commit": commit, "module_tree": tree, "account": account, "plan_sha256": digest, "checkout": checkout, "inputs": inputs}
if got != want:
    sys.exit(f"FAIL PD.7: the provenance record is {got}, not {want}")
PY
[ "$(stat -c %a "$record")" = 600 ] || { echo "FAIL PD.7: the provenance record is not owner-only" >&2; exit 1; }
: > "$fake/log"
"${wrapper[@]}" apply > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh refused a good plan from its own commit" >&2; exit 1; }
if ! { grep -qxF "$prefix show -json $saved" "$fake/log" && grep -qxF "$prefix apply -input=false $saved" "$fake/log"; }; then
  cat "$fake/log"; echo "FAIL PD.7: production-tf.sh did not read the plan as JSON and then apply it" >&2; exit 1
fi
refused_apply() {
  : > "$fake/log"
  if "${wrapper[@]}" apply > "$fake/out" 2>&1; then cat "$fake/log"; echo "FAIL PD.7: production-tf.sh applied $1" >&2; exit 1; fi
  if grep -q "^terraform .* apply " "$fake/log"; then cat "$fake/log"; echo "FAIL PD.7: production-tf.sh reached terraform apply with $1" >&2; exit 1; fi
}
rm -f "$record"; refused_apply "a plan with no provenance record"; replan
printf 'other bytes' > "$saved"; refused_apply "a plan file changed after its plan"; replan
python3 -I -c 'import json,sys; p=sys.argv[1]; d=json.load(open(p)); d["account"]="999988887777"; json.dump(d, open(p, "w"))' "$record"; refused_apply "a record of another account"; replan
python3 -I -c 'import json,sys; p=sys.argv[1]; d=json.load(open(p)); d["module_tree"]="0"*40; json.dump(d, open(p, "w"))' "$record"; refused_apply "a record of another module"; replan
for case in delete replace replace-create-first update-unlisted-attribute update-unlisted-address update-unknown-after undeclared undeclared-name no-changes-list; do
  plan_json "$case"
  refused_apply "a plan with the $case case"
done
plan_json arm
replan
: > "$fake/log"
"${wrapper[@]}" apply > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh refused arming an alarm, a pair updates-allowed.json lists" >&2; exit 1; }
grep -qxF "$prefix apply -input=false $saved" "$fake/log" || { cat "$fake/log"; echo "FAIL PD.7: production-tf.sh did not apply the listed arming update" >&2; exit 1; }
replan
rm -f "$record"
if as "$account" python3 -I "$copy/production-plan-check.py" record "$saved" "$record" "$account" > "$fake/out" 2>&1; then echo "FAIL PD.7: production-plan-check.py wrote a provenance record when called directly" >&2; exit 1; fi
[ ! -e "$record" ] || { echo "FAIL PD.7: production-plan-check.py left a provenance record behind" >&2; exit 1; }
refused_apply "a plan whose record the checker was asked to write"
plan_json good
replan
for input in production.tfvars.json production-operator-cidr production-ssh.pub; do
  cp -p "$config/$input" "$fake/held-input"
  case "$input" in
    production.tfvars.json) printf '{"budget_email":"budget@example.invalid","budget_usd":"81","exchange_ami":"ami-0123456789abcdef0","production_domain":"exchange.example.test","alert_subscription":null}\n' > "$config/$input" ;;
    production-operator-cidr) echo 203.0.113.8/32 > "$config/$input" ;;
    production-ssh.pub) echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAnotherAnotherAnotherAnotherAnotherAnotherA owner" > "$config/$input" ;;
  esac
  refused_apply "a plan made before $input changed"
  cp -p "$fake/held-input" "$config/$input"
  : > "$fake/log"
  "${wrapper[@]}" apply > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh refused the same plan once $input was back as planned" >&2; exit 1; }
done
for input in production.tfvars.json production-operator-cidr production-ssh.pub; do
  cp -p "$config/$input" "$fake/held-input"
  rm -f "$saved" "$record"
  : > "$fake/log"
  rc=0
  as "$account" env FAKE_EDIT="$config/$input" bash "$copy/production-tf.sh" plan > "$fake/out" 2>&1 || rc=$?
  cp -p "$fake/held-input" "$config/$input"
  grep -q '^terraform .* plan ' "$fake/log" || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh never reached the plan in the $input case" >&2; exit 1; }
  [ "$rc" != 0 ] && [ "$rc" != 2 ] || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh accepted a plan while $input changed during planning" >&2; exit 1; }
  grep -qF "$input" "$fake/out" || { cat "$fake/out"; echo "FAIL PD.7: production-tf.sh did not name $input when it refused" >&2; exit 1; }
  [ ! -e "$record" ] || { echo "FAIL PD.7: production-tf.sh wrote a provenance record while $input changed during planning" >&2; exit 1; }
  [ ! -e "$saved" ] || { echo "FAIL PD.7: production-tf.sh kept a plan made while $input changed during planning" >&2; exit 1; }
  [ ! -e "$saved.inputs" ] || { echo "FAIL PD.7: production-tf.sh left its input snapshot behind after a refused plan" >&2; exit 1; }
done
cp -a "$fake/repo" "$fake/repo2"
second=(as "$account" bash "$fake/repo2/deploy/aws/production-tf.sh")
: > "$fake/log"
if "${second[@]}" apply > "$fake/out" 2>&1; then echo "FAIL PD.7: another checkout at the same commit applied a plan this checkout made" >&2; exit 1; fi
if grep -q "^terraform .* apply " "$fake/log"; then cat "$fake/log"; echo "FAIL PD.7: another checkout reached terraform apply with this checkout's plan" >&2; exit 1; fi
"${second[@]}" plan > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.7: the second checkout could not plan" >&2; exit 1; }
"${second[@]}" apply > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL PD.7: the second checkout refused its own plan" >&2; exit 1; }
refused_apply "a plan the second checkout made"
rm -rf "$fake/repo2"
replan
printf '\n' >> "$fake/repo/deploy/aws/terraform/production/outputs.tf"
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -am "a later commit"
refused_apply "a plan made at an earlier commit"
echo "PASS PD.7 a_saved_plan_applies_only_from_its_own_commit_account_and_bytes_and_only_reviewed_changes: plan writes an owner-only record of the commit, the module tree, the checkout's real path, the account, the sha256 of each operator input and the plan's sha256; apply refuses with no record, changed plan bytes, another account, another module tree, a changed tfvars, operator address or SSH key file (and applies once each is back); plan runs Terraform from a private snapshot of the three inputs and refuses, keeping no plan and no record, when any of them changes while Terraform plans; another checkout at the same commit (which applies its own plan), or a later commit, and, after reading the plan with terraform show -json, any delete or replace, an update whose changed attributes are not all listed for its address in updates-allowed.json (arming an alarm is), any address this checkout's .tf files do not declare (whatever the plan's own configuration says), or a plan with no change list; production-plan-check.py never writes a record"

: > "$fake/log"
as "$account" bash "$copy/production-state-bucket.sh" > "$fake/out"
owner="--expected-bucket-owner $account"
for want in "aws s3api create-bucket --region us-east-1 --bucket fbx-production-tfstate-$account" \
  "aws s3api put-bucket-versioning --region us-east-1 --bucket fbx-production-tfstate-$account $owner --versioning-configuration Status=Enabled" \
  "aws s3api put-bucket-tagging --region us-east-1 --bucket fbx-production-tfstate-$account $owner --tagging TagSet=[{Key=fbx-env,Value=production}]" \
  "aws dynamodb update-continuous-backups --region us-east-1 --table-name fbx-production-tflock --point-in-time-recovery-specification PointInTimeRecoveryEnabled=true"; do
  grep -qxF "$want" "$fake/log" || { cat "$fake/log"; echo "FAIL PD.8: production-state-bucket.sh did not run $want" >&2; exit 1; }
done
grep "^aws s3api " "$fake/log" | grep -v "^aws s3api create-bucket " | grep -vF -- "$owner" && { echo "FAIL PD.8: an s3api call on the state bucket lacks $owner" >&2; exit 1; }
policy="$(grep '^aws s3api put-bucket-policy ' "$fake/log")" || { cat "$fake/log"; echo "FAIL PD.8: production-state-bucket.sh put no bucket policy" >&2; exit 1; }
for want in '"Sid":"DenyInsecureTransport"' '"aws:SecureTransport":"false"' '"Sid":"DenyOtherAccounts"' "\"aws:PrincipalAccount\":\"$account\"" '"aws:PrincipalAccount":"false"'; do
  grep -qF "$want" <<<"$policy" || { printf '%s\n' "$policy"; echo "FAIL PD.8: the state bucket policy lacks $want" >&2; exit 1; }
done
grep -q "^aws dynamodb create-table --region us-east-1 --table-name fbx-production-tflock .*--deletion-protection-enabled" "$fake/log" || { cat "$fake/log"; echo "FAIL PD.8: production-state-bucket.sh did not make fbx-production-tflock with deletion protection" >&2; exit 1; }
for planted in AWS_ENDPOINT_URL=http://127.0.0.1:1 AWS_ENDPOINT_URL_S3=http://127.0.0.1:1 AWS_S3_ENDPOINT=http://127.0.0.1:1 AWS_STS_ENDPOINT=http://127.0.0.1:1 \
  AWS_IAM_ENDPOINT=http://127.0.0.1:1 AWS_DYNAMODB_ENDPOINT=http://127.0.0.1:1 "config=[default]\nendpoint_url = http://127.0.0.1:1" "credentials=[profile x]\nservices = s\n\n[services s]\ns3 =\n  endpoint_url = http://127.0.0.1:1"; do
  name="${planted%%=*}"
  : > "$fake/log"
  case "$name" in
    config | credentials) printf '%b\n' "${planted#*=}" > "$fake/aws-$name"; run=(as "$account" env AWS_CONFIG_FILE="$fake/aws-config" AWS_SHARED_CREDENTIALS_FILE="$fake/aws-credentials"); want=endpoint ;;
    *) run=(as "$account" env "$planted"); want="$name" ;;
  esac
  if "${run[@]}" bash "$copy/production-state-bucket.sh" > "$fake/out" 2>&1; then echo "FAIL PD.8: production-state-bucket.sh ran with $name planted" >&2; exit 1; fi
  grep -qF "$want" "$fake/out" || { cat "$fake/out"; echo "FAIL PD.8: production-state-bucket.sh did not name $want when it refused" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL PD.8: production-state-bucket.sh called a tool with $name planted" >&2; exit 1; fi
  rm -f "$fake/aws-config" "$fake/aws-credentials"
done
echo "PASS PD.8 production_state_lives_in_the_production_account_behind_its_own_policy: production-state-bucket.sh makes fbx-production-tfstate-<account> versioned and tagged, names the expected owner on every bucket call, puts a policy denying plain HTTP and other accounts, and makes fbx-production-tflock with deletion protection and point-in-time recovery, in us-east-1; it refuses, before any call, the same endpoint environment variables and shared-config endpoint settings as the wrapper"

shellcheck "$aws/production-tf.sh" "$aws/production-state-bucket.sh" "$aws/production-endpoints.sh" "$root/check/production_deploy.sh"
echo "PASS: shellcheck production-tf.sh production-state-bucket.sh production-endpoints.sh production_deploy.sh"
python3 -I "$root/check/production_preflight_selftest.py"

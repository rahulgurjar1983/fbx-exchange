#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform ansible-playbook ansible shellcheck git ssh-keygen awk docker python3 openssl shred; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
aws="$root/deploy/aws"
module="$aws/terraform/pilot"
offline=(env -u TF_DATA_DIR -u AWS_PROFILE -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION
  AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true TF_IN_AUTOMATION=1)
part_infra() {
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

release="$aws/terraform/release"
"${offline[@]}" terraform -chdir="$release" init -backend=false -input=false -lockfile=readonly -no-color >/dev/null
"${offline[@]}" terraform -chdir="$release" validate -no-color
log="$("${offline[@]}" terraform -chdir="$release" test -no-color 2>&1)" || { printf '%s\n' "$log"; echo "FAIL: terraform test of the release module" >&2; exit 1; }
printf '%s\n' "$log"
declared="$(cat "$release"/tests/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$declared" -gt 0 ] && [ "$runs" = "$declared" ] || { echo "FAIL: terraform test of the release module passed $runs of $declared declared runs" >&2; exit 1; }
grep -qxF '    key            = "fbx-pilot/release.tfstate"' "$release/versions.tf" || { echo "FAIL: the release module does not keep its own state" >&2; exit 1; }
grep -qxF '  allowed_account_ids = ["688090942172"]' "$release/versions.tf" || { echo "FAIL: the release module does not allow the pilot account alone" >&2; exit 1; }
echo "PASS: terraform test of the release module, every one of $runs runs passed offline; its state is its own, in the pilot account alone"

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
grep -qF '"aws_route53_record.host" -> "aws_eip.exchange"' <<<"$graph" || { echo "FAIL: pilot.fbatchex.com does not take the exchange host's Elastic IP" >&2; exit 1; }
grep -qF '"aws_route53_record.dkim" -> "aws_ses_domain_dkim.pilot"' <<<"$graph" || { echo "FAIL: the DKIM records do not take the SES identity's tokens" >&2; exit 1; }
if grep -E '"aws_s3_bucket_replication_configuration\.[a-z_]+" -> "aws_s3_bucket\.test"' <<<"$graph"; then echo "FAIL: a replication rule reads the test bucket" >&2; exit 1; fi
echo "PASS: the host record takes the Elastic IP, the DKIM records the identity's tokens, and no replication rule reads the test bucket"
if grep -n 'resource "aws_iam_access_key"' "$module"/*.tf; then echo "FAIL: an IAM access key is made in Terraform, so its secret would be in state" >&2; exit 1; fi
[ -f "$aws/ses-smtp-key.sh" ] || { echo "FAIL: deploy/aws/ses-smtp-key.sh, which makes the SES SMTP key outside Terraform, does not exist" >&2; exit 1; }
echo "PASS: no IAM access key is made in Terraform; deploy/aws/ses-smtp-key.sh makes the SES SMTP key, proved by 5.0a-5.0d below"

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

providers="$(awk '/^provider "aws" \{/,/^\}/' "$module"/*.tf)"
[ "$(grep -c '^provider "aws" {' <<<"$providers")" = 2 ] || { echo "FAIL: the module does not have exactly its primary and backup aws providers" >&2; exit 1; }
[ "$(grep -cxF '  allowed_account_ids = ["688090942172"]' <<<"$providers")" = 2 ] || { printf '%s\n' "$providers"; echo "FAIL: an aws provider does not allow the pilot account 688090942172 alone" >&2; exit 1; }
[ "$(grep -cxF '      "fbx-part" = "records"' <<<"$providers")" = 2 ] || { printf '%s\n' "$providers"; echo "FAIL: an aws provider does not tag every resource fbx-part=records" >&2; exit 1; }
backend="$(awk '/^  backend "s3" \{/,/^  \}/' "$module/versions.tf" | tr -s ' ')"
for want in ' key = "fbx-pilot/records.tfstate"' ' region = "us-east-1"' ' dynamodb_table = "fbx-pilot-tflock"'; do
  grep -qxF "$want" <<<"$backend" || { printf '%s\n' "$backend"; echo "FAIL: the state backend lacks$want" >&2; exit 1; }
done
echo "PASS: both aws providers allow only 688090942172 and tag fbx-part=records; the state is fbx-pilot/records.tfstate under the pilot's lock table in us-east-1"

for playbook in pilot-site.yml pilot.yml verifier.yml; do
  ansible-playbook --syntax-check -i localhost, "$aws/ansible/$playbook" >/dev/null
done
echo "PASS: ansible-playbook --syntax-check pilot-site.yml pilot.yml verifier.yml"

bash "$root/check/push_images_selftest.sh"
bash "$root/check/pilot_running_release_selftest.sh"
python3 -I "$root/check/github_aws_login_selftest.py"
python3 -I "$root/check/release_runner_selftest.py"
python3 -I "$root/check/release_tf_selftest.py"
shellcheck "$aws/release-runner.sh" "$aws/github-aws-login.sh" "$aws/pilot-images.sh" "$aws/pilot-running-release.sh" "$aws/release-tf.sh"
python3 -I "$root/check/postgres_ca_selftest.py"
python3 -I "$root/check/postgres_ca.py"
python3 -I - "$root" <<'PY'
import pathlib
import re
import sys

root = pathlib.Path(sys.argv[1])
unset = []
folders = []
for name in ("Dockerfile", "deploy/minio/Dockerfile", "deploy/chrony/Dockerfile", "deploy/front/Dockerfile"):
    stages = set()
    for number, line in enumerate((root / name).read_text().splitlines(), 1):
        words = line.split()
        if not words:
            continue
        if words[0].upper() == "FROM" and len(words) >= 4 and words[-2].upper() == "AS":
            stages.add(words[-1])
        if words[0].upper() not in ("COPY", "ADD"):
            continue
        flags = dict(re.findall(r"--([a-z-]+)=(\S+)", line))
        source = flags.get("from")
        if source in stages or (source and "@sha256:" in source):
            continue
        if "chmod" not in flags:
            unset.append(f"{name}:{number}: {line.strip()}")
        elif flags["chmod"] not in ("755", "u=rwX,go=rX"):
            folders.append(f"{name}:{number}: {line.strip()}")
if unset:
    print("FAIL: these COPY lines take a file from a build context without --chmod, so its mode is the builder's umask:", *unset, sep="\n  ", file=sys.stderr)
if folders:
    print("FAIL: these COPY lines set a --chmod other than 755 or u=rwX,go=rX; BuildKit gives that mode to the folders it creates, so 644 makes them untraversable:", *folders, sep="\n  ", file=sys.stderr)
if unset or folders:
    sys.exit(1)
print("PASS: every COPY from a build context in the four pushed images' Dockerfiles sets its mode with --chmod 755 or u=rwX,go=rX, so the folders it creates stay traversable (a stage's or a pinned image's files keep theirs)")
PY

fake="$(mktemp -d)"
trap 'rm -rf "$plain" "$each" "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/config"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
printf 'terraform data=%s umask=%s %s\n' "${TF_DATA_DIR:-}" "$(umask)" "$*" >> "$FAKE_LOG"
case "$*" in
  *" output -raw primary_bucket") echo fbx-pilot-records-primary-688090942172-us-east-1-an ;;
  *" output -raw backup_bucket") echo fbx-pilot-records-backup-688090942172-us-west-2-an ;;
  *" output -raw primary_region") echo us-east-1 ;;
  *" output -raw backup_region") echo us-west-2 ;;
  *" output -raw verifier_host") echo false ;;
  *" output -raw registry") echo 688090942172.dkr.ecr.us-east-1.amazonaws.com ;;
  *" output -raw test_bucket") echo fbx-pilot-test-records-688090942172-us-east-1-an ;;
  *" output -raw database_backup_bucket") echo fbx-pilot-database-backup-688090942172-us-west-2-an ;;
esac
FAKE
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
  "ec2 describe-instances "*"--filters"*) echo i-0123456789abcdef0 ;;
  "ec2 describe-instances "*"PublicIpAddress"*) echo 192.0.2.10 ;;
  "ec2 describe-instances "*"PrivateIpAddress"*) echo "${FAKE_PRIVATE_IP:-172.31.33.120}" ;;
  "ecr get-login-password "*) echo token ;;
  "ecr describe-images "*"--repository-name ${FAKE_NO_IMAGE:-none} "*"--query"*) echo None ;;
  "ecr describe-images "*"--query"*) echo sha256:0000000000000000000000000000000000000000000000000000000000000000 ;;
  "ecr describe-images "*) echo "An error occurred (ImageNotFoundException) when calling the DescribeImages operation" >&2; exit 254 ;;
esac
FAKE
for tool in ansible-playbook docker ssh-keyscan; do
  cat > "$fake/bin/$tool" <<'FAKE'
#!/usr/bin/env bash
printf '%s %s\n' "$(basename "$0")" "$*" >> "$FAKE_LOG"
[ "$(basename "$0")" = ssh-keyscan ] && cat "$FAKE_HOST_KEY"
[ "$(basename "$0")" = docker ] && [ "$1" = login ] && cat >/dev/null
exit 0
FAKE
done
cat > "$fake/bin/ansible-playbook" <<'FAKE'
#!/usr/bin/env bash
fake="$(cd "$(dirname "$0")/.." && pwd)"
printf 'ansible-playbook %s\n' "$*" >> "$fake/log"
printf 'ansible-env %s\n' "$(compgen -e | grep -vx 'PWD\|SHLVL\|_\|OLDPWD' | sort | tr '\n' ' ')" >> "$fake/log"
printf 'ansible-config %s\n' "${ANSIBLE_CONFIG:-}" >> "$fake/log"
printf 'ansible-ssh-args %s\n' "${ANSIBLE_SSH_ARGS:-}" >> "$fake/log"
FAKE
chmod +x "$fake/bin/"*
echo 192.0.2.1/32 > "$fake/config/try-host-operator-cidr"
echo ssh-ed25519 > "$fake/config/try-host-ssh.pub"
echo 'alert_email = "alerts@example.invalid"' > "$fake/config/pilot.tfvars"
ssh-keygen -q -t ed25519 -N '' -f "$fake/hostkey"
printf '192.0.2.10 %s\n' "$(cut -d' ' -f1,2 "$fake/hostkey.pub")" > "$fake/host_key_line"
cp "$fake/host_key_line" "$fake/config/pilot-exchange-known_hosts"
retention_days=$(( $(sed -nE 's/^pub const RECORD_RETENTION: Duration = ms\(([0-9_]+)\);$/\1/p' "$root/crates/fbx-budget/src/lib.rs" | tr -d _) / 86400000 ))
[ "$retention_days" -gt 0 ] || { echo "FAIL: crates/fbx-budget/src/lib.rs holds no RECORD_RETENTION" >&2; exit 1; }
cert_days="$(sed -nE 's/^ *certification: \{ environment: certification, retention_days: ([0-9]+), .*/\1/p' "$aws/ansible/pilot-phase.yml")"
[[ "$cert_days" =~ ^[0-9]+$ ]] || { echo "FAIL: deploy/aws/ansible/pilot-phase.yml gives the certification phase no retention_days" >&2; exit 1; }
as() { env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_RETENTION_DAYS="$retention_days" FAKE_CERT_RETENTION_DAYS="$cert_days" FAKE_ACCOUNT="$1" FAKE_HOST_KEY="$fake/host_key_line" FBX_PILOT_CONFIG="$fake/config" "${@:2}"; }

mkdir -p "$fake/repo/deploy/aws/ansible"
cp "$aws/pilot-tf.sh" "$aws/pilot-play.sh" "$aws/push-images.sh" "$aws/host-key.sh" "$aws/pilot-iam-check.sh" "$aws/Caddyfile.pilot.j2" "$fake/repo/deploy/aws/"
mkdir -p "$fake/repo/crates/fbx-budget/src"
cp "$root/crates/fbx-budget/src/lib.rs" "$fake/repo/crates/fbx-budget/src/"
mkdir -p "$fake/repo/deploy/aws/terraform/pilot"
cp "$aws/terraform/pilot/stack.tf" "$fake/repo/deploy/aws/terraform/pilot/"
touch "$fake/repo/deploy/aws/ansible/pilot-site.yml" "$fake/repo/deploy/aws/ansible/pilot-custody-overlay.yml" "$fake/repo/deploy/compose.yaml"
if [ -f "$aws/ansible/ansible.cfg" ]; then cp "$aws/ansible/ansible.cfg" "$fake/repo/deploy/aws/ansible/"; fi
git -C "$fake/repo" init -q
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m copy
commit="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" remote add origin https://github.com/rahulgurjar1983/fbx-exchange.git
git -C "$fake/repo" update-ref refs/remotes/origin/main "$commit"
copy="$fake/repo/deploy/aws"

for run in "pilot-tf.sh plan" "pilot-play.sh $commit" "push-images.sh $commit pilot"; do
  : > "$fake/log"
  read -r -a words <<<"$run"
  if as 361248982964 bash "$copy/${words[0]}" "${words[@]:1}" 2>"$fake/err"; then echo "FAIL: $run ran with the management account's credentials" >&2; exit 1; fi
  grep -qF "not the pilot's 688090942172" "$fake/err" || { cat "$fake/err"; echo "FAIL: $run did not say why it refused another account" >&2; exit 1; }
  if grep -v '^aws sts get-caller-identity \|^docker compose version$' "$fake/log" | grep -q .; then cat "$fake/log"; echo "FAIL: $run acted before it refused another account" >&2; exit 1; fi
done
echo "PASS: pilot-tf.sh, pilot-play.sh and push-images.sh pilot refuse credentials of any account but 688090942172 before they call anything else"

: > "$fake/log"
wrapper=(as 688090942172 bash "$copy/pilot-tf.sh")
"${wrapper[@]}" plan
"${wrapper[@]}" apply
"${wrapper[@]}" show
"${wrapper[@]}" show -json
init="$(grep '^terraform ' "$fake/log" | grep ' init ')"
if [ "$(grep -c . <<<"$init")" != 4 ] || grep -qv "^terraform data=$fake/config/pilot-records-terraform umask=0077 -chdir=$copy/terraform/pilot init -input=false -reconfigure -backend-config=bucket=fbx-pilot-tfstate-688090942172\$" <<<"$init"; then
  cat "$fake/log"; echo "FAIL: pilot-tf.sh did not initialise the pilot account's state bucket, owner-only, with its data in the config directory" >&2; exit 1
fi
"${wrapper[@]}" destroy
for want in "plan -input=false -var-file=$fake/config/pilot.tfvars -out=$fake/config/pilot.plan" "apply -input=false $fake/config/pilot.plan" "show $fake/config/pilot.plan" "show -json $fake/config/pilot.plan" "destroy -input=false"; do
  grep -qxF "terraform data=$fake/config/pilot-records-terraform umask=0077 -chdir=$copy/terraform/pilot $want" "$fake/log" \
    || { cat "$fake/log"; echo "FAIL: pilot-tf.sh did not run terraform $want" >&2; exit 1; }
done
for extra in "apply -auto-approve" "apply -json" "apply other.plan" "show other.plan" "show -json other.plan" "plan -out=elsewhere" "plan -input=true" "plan -detailed-exitcode -input=true" "plan -input" "destroy -input=true" "destroy -input" "state list -input=true"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if "${wrapper[@]}" "${words[@]}" 2>/dev/null; then echo "FAIL: pilot-tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q "^terraform .* -chdir=$copy/terraform/pilot \(apply\|show\|plan\|destroy\|state\) " "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-tf.sh $extra reached terraform" >&2; exit 1; fi
done
real_tf="$(command -v terraform)"
mkdir -p "$fake/toy" "$fake/shim"
printf 'variable "exchange_ami" {\n  type = string\n}\n' > "$fake/toy/main.tf"
cat > "$fake/shim/terraform" <<SHIM
#!/usr/bin/env bash
case " \$* " in *" init "*) exit 0 ;; esac
args=()
for a in "\$@"; do case "\$a" in -chdir=*) args+=("-chdir=$fake/toy") ;; *) args+=("\$a") ;; esac; done
exec "$real_tf" "\${args[@]}"
SHIM
chmod +x "$fake/shim/terraform"
mkfifo -m 0600 "$fake/stdin"
exec 3<>"$fake/stdin"
set +e
env PATH="$fake/shim:$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT=688090942172 FBX_PILOT_CONFIG="$fake/config" timeout -k 5 60 bash "$copy/pilot-tf.sh" plan -detailed-exitcode <&3 > "$fake/out" 2>&1
rc=$?
set -e
exec 3>&-
for proc in /proc/[0-9]*; do
  if [ "$(cat "$proc/comm" 2>/dev/null)" = terraform ] && tr '\0' ' ' < "$proc/cmdline" 2>/dev/null | grep -qF -- "-chdir=$fake/toy "; then kill -9 "${proc#/proc/}" 2>/dev/null || true; fi
done
{ [ "$rc" != 0 ] && [ "$rc" != 124 ] && [ "$rc" != 137 ] && grep -q "No value for required variable" "$fake/out"; } \
  || { cat "$fake/out"; echo "FAIL I.1 a_missing_variable_fails_at_once: pilot-tf.sh plan -detailed-exitcode with exchange_ami unset and stdin open exited $rc, not at once with Terraform's 'No value for required variable' (124 or 137: it waited at the prompt, issue #203)" >&2; exit 1; }
echo "PASS I.1 a_missing_variable_fails_at_once: pilot-tf.sh plan -detailed-exitcode (W2's gate), through the real Terraform with exchange_ami unset and stdin an open pipe, exits $rc inside 60 s with 'No value for required variable'; plan, apply and destroy carry -input=false"
python3 -I "$root/check/runbook_tfvars.py"
printf '{"registry":{"value":"r.example"},"verifier_host":{"value":false}}\n' > "$fake/outputs.json"
: > "$fake/log"
from_file() { env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT=688090942172 FBX_PILOT_CONFIG="$fake/config" FBX_PILOT_OUTPUTS="$fake/outputs.json" bash "$copy/pilot-tf.sh" "$@"; }
[ "$(from_file output -raw registry)" = r.example ] && [ "$(from_file output -raw verifier_host)" = false ] && [ "$(from_file output -json registry)" = '"r.example"' ] \
  || { echo "FAIL: pilot-tf.sh did not read the outputs from FBX_PILOT_OUTPUTS" >&2; exit 1; }
if from_file output -raw missing > "$fake/out" 2>&1; then echo "FAIL: pilot-tf.sh gave an output its file does not hold" >&2; exit 1; fi
if [ -s "$fake/log" ]; then cat "$fake/log"; echo "FAIL: pilot-tf.sh reached Terraform or AWS though FBX_PILOT_OUTPUTS holds the outputs" >&2; exit 1; fi
echo "PASS: pilot-tf.sh output reads FBX_PILOT_OUTPUTS, when a rollout gives it, without Terraform or AWS, and refuses a name the file does not hold"
echo "PASS: pilot-tf.sh keeps the state in the pilot account's bucket, plans into its saved plan with the owner's tfvars, applies and shows only that plan, refuses any other plan file, and keeps Terraform's data owner-only in the config directory"

: > "$fake/log"
: > "$fake/log"
if as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid bash "$copy/pilot-play.sh" "$commit" > "$fake/out" 2>"$fake/err"; then echo "FAIL: pilot-play.sh ran with no FBX_PILOT_PHASE" >&2; exit 1; fi
grep -qF "FBX_PILOT_PHASE" "$fake/err" || { cat "$fake/err"; echo "FAIL: pilot-play.sh did not say FBX_PILOT_PHASE is missing" >&2; exit 1; }
if grep -q '^ansible-playbook ' "$fake/log"; then echo "FAIL: pilot-play.sh ran the play with no phase" >&2; exit 1; fi
: > "$fake/log"
as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" > "$fake/out"
registry=688090942172.dkr.ecr.us-east-1.amazonaws.com
ecr="$(grep '^aws ecr ' "$fake/log")"
if [ "$(grep -c . <<<"$ecr")" != 5 ] || grep -qv -- '--region us-east-1\( \|$\)' <<<"$ecr"; then cat "$fake/log"; echo "FAIL: pilot-play.sh did not read the five image digests from us-east-1" >&2; exit 1; fi
play="$(grep '^ansible-playbook ' "$fake/log")"
for want in "\"registry\":\"$registry\"" "\"fbx-exchange\":\"$registry/fbx-exchange@sha256:" "\"fbx-postgres\":\"$registry/fbx-postgres@sha256:" '"database_backup_bucket":"fbx-pilot-database-backup-688090942172-us-west-2-an"' "\"aws_account_id\":\"688090942172\"" '"primary_bucket":"fbx-pilot-records-primary-688090942172-us-east-1-an"'; do
  grep -qF "$want" <<<"$play" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass $want" >&2; exit 1; }
done
for want in '"phase":"certification"' '"test_bucket":"fbx-pilot-test-records-688090942172-us-east-1-an"' "\"invites_file\":\"$fake/config/pilot-invites\"" "\"smtp_file\":\"$fake/config/pilot-ses-smtp.yml\"" "\"terms_file\":\"$fake/config/pilot-launch-terms.json\""; do
  grep -qF "$want" <<<"$play" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass $want" >&2; exit 1; }
done
for allowed in invites_enforced=false totp_enabled=false seal_interval_ms=600000 session_lifespan=2m account_open_max=20 book_open_max=10000 book_open_max=1 compressed_snapshots=true compressed_snapshots=false pruned_snapshots=true pruned_snapshots=false stack_running=false; do
  : > "$fake/log"
  as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "$allowed" > "$fake/out" \
    || { cat "$fake/out"; echo "FAIL: pilot-play.sh refused the break variable $allowed" >&2; exit 1; }
  grep '^ansible-playbook ' "$fake/log" | grep -qF -- " -e $allowed" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass -e $allowed to the play" >&2; exit 1; }
done
for refused in phase=production smtp_file=/tmp/x invites_enforced account_open_max=0 account_open_max=201 account_open_max=20x book_open_max=0 book_open_max=10001 book_open_max=01 book_open_max=2x compressed_snapshots=yes compressed_snapshots=TRUE compressed_snapshots= pruned_snapshots=yes pruned_snapshots=TRUE pruned_snapshots= stack_running=maybe; do
  : > "$fake/log"
  if as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "$refused" > "$fake/out" 2>&1; then
    echo "FAIL: pilot-play.sh accepted $refused" >&2; exit 1
  fi
  if grep -q '^ansible-playbook ' "$fake/log"; then echo "FAIL: pilot-play.sh ran the play with $refused" >&2; exit 1; fi
done
echo "PASS: pilot-play.sh passes only the six break variables, invites_enforced, totp_enabled, seal_interval_ms, session_lifespan, account_open_max (1 to 200), book_open_max (1 to 10000), compressed_snapshots and pruned_snapshots (true or false), and stack_running=false for a recovery (runbook R3), and refuses any other before the play"
for allowed in format3_switch=true format3_switch=false; do
  : > "$fake/log"
  as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "$allowed" > "$fake/out" \
    || { cat "$fake/out"; echo "FAIL: pilot-play.sh refused the break variable $allowed" >&2; exit 1; }
  grep '^ansible-playbook ' "$fake/log" | grep -qF -- " -e $allowed" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass -e $allowed to the play" >&2; exit 1; }
done
for refused in format3_switch=yes format3_switch=TRUE format3_switch= format3_switch; do
  : > "$fake/log"
  if as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "$refused" > "$fake/out" 2>&1; then
    echo "FAIL: pilot-play.sh accepted $refused" >&2; exit 1
  fi
  if grep -q '^ansible-playbook ' "$fake/log"; then echo "FAIL: pilot-play.sh ran the play with $refused" >&2; exit 1; fi
done
echo "PASS: pilot-play.sh passes format3_switch only as true or false and refuses any other value before the play"
for allowed in format2_step=$(printf 'a1%.0s' $(seq 32)); do
  : > "$fake/log"
  as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "$allowed" > "$fake/out" \
    || { cat "$fake/out"; echo "FAIL: pilot-play.sh refused the break variable $allowed" >&2; exit 1; }
  grep '^ansible-playbook ' "$fake/log" | grep -qF -- " -e $allowed" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass -e $allowed to the play" >&2; exit 1; }
done
for refused in format2_step=yes format2_step=true format2_step=false format2_step=$(printf 'A1%.0s' $(seq 32)) format2_step=$(printf 'a1%.0s' $(seq 31)) format2_step= format2_step; do
  : > "$fake/log"
  if as 688090942172 env FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "$refused" > "$fake/out" 2>&1; then
    echo "FAIL: pilot-play.sh accepted $refused" >&2; exit 1
  fi
  if grep -q '^ansible-playbook ' "$fake/log"; then echo "FAIL: pilot-play.sh ran the play with $refused" >&2; exit 1; fi
done
echo "PASS: pilot-play.sh passes format2_step only as 64 lower-case hex and refuses any other value before the play"
echo "PASS: pilot-play.sh pins each image by digest from the pilot account's registry in us-east-1, which it reads from terraform output, with the phase, the test bucket and the build machine's invite, SMTP and launch-terms files"
for missing in fbx-exchange fbx-front; do
  : > "$fake/log"
  if as 688090942172 env FAKE_NO_IMAGE="$missing" FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" > "$fake/out" 2>&1; then
    cat "$fake/out"; echo "FAIL: pilot-play.sh ran with no $missing image for $commit in ECR (describe-images gave None)" >&2; exit 1
  fi
  grep -qF "$missing" "$fake/out" || { cat "$fake/out"; echo "FAIL: pilot-play.sh did not name $missing when it has no image" >&2; exit 1; }
  if grep -q '^ansible-playbook ' "$fake/log"; then echo "FAIL: pilot-play.sh ran the play with $missing@None" >&2; exit 1; fi
done
echo "PASS: pilot-play.sh refuses, naming the repository, when ECR gives no digest for an image of the commit"

terms="$(mktemp -d)"
trap 'rm -rf "$plain" "$each" "$fake" "$terms"' EXIT
mkdir -m 0700 "$terms/config"
for n in 1 2; do
  openssl genpkey -algorithm ed25519 -out "$terms/operator-$n.key" 2>/dev/null
  openssl pkey -in "$terms/operator-$n.key" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n' > "$terms/operator-$n.hex"
done
key1="$(cat "$terms/operator-1.hex")"
key2="$(cat "$terms/operator-2.hex")"
[[ "$key1" =~ ^[0-9a-f]{64}$ ]] && [[ "$key2" =~ ^[0-9a-f]{64}$ ]] && [ "$key1" != "$key2" ] || { echo "FAIL L.1: OpenSSL did not give two 64-hex Ed25519 public keys" >&2; exit 1; }
written="$terms/config/pilot-launch-terms.json"
writes() { env FBX_PILOT_CONFIG="$terms/config" bash "$aws/launch-terms.sh" "$@"; }
judge_terms() {
  python3 -I - "$written" "$key1" "$key2" <<'PY'
import json, sys
path, a, b = sys.argv[1:4]
want = {"faucet_assets": ["USDT"], "limits": {
    "BTC": {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"},
    "ETH": {"ceiling": "1000000000000000000000000000", "day": None, "exchange_day": None, "net": None},
    "TRX": {"ceiling": "1000000000000000000", "day": None, "exchange_day": None, "net": None},
    "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"}},
    "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000", "min_price": 1}},
    "operators": sorted([a, b]),
    "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]}
text = open(path).read()
got = json.loads(text)
if got != want or got["operators"] != sorted(got["operators"]) or not text.endswith("\n"):
    sys.exit(f"{path} holds {text!r}, not plan 1z section 5's file with the keys rising and the faucet paying USDT alone (plan 1zb section 16.2, gap 5)")
PY
}
for order in "$key1 $key2" "$key2 $key1"; do
  rm -f "$written"
  read -r -a keys <<<"$order"
  writes "${keys[@]}" > "$terms/out" 2>&1 || { cat "$terms/out"; echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: launch-terms.sh refused two good keys" >&2; exit 1; }
  judge_terms || { echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: keys given as $order" >&2; exit 1; }
  [ "$(stat -c %a "$written")" = 600 ] || { echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: $written is $(stat -c %a "$written"), not 0600" >&2; exit 1; }
done
writes "$key2" "$key1" > "$terms/out" 2>&1 || { cat "$terms/out"; echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: a rerun with the same keys was refused" >&2; exit 1; }
for loose in 644 640 660; do
  chmod "$loose" "$written"
  if writes "$key1" "$key2" > "$terms/out" 2>&1; then echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: a rerun kept an identical file that is mode $loose" >&2; exit 1; fi
  grep -q "not owner-only (0600)" "$terms/out" || { cat "$terms/out"; echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: the refusal of a mode $loose file does not say it is not owner-only (0600)" >&2; exit 1; }
  [ "$(stat -c %a "$written")" = "$loose" ] || { echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: the refused rerun changed the mode of $written" >&2; exit 1; }
done
chmod 600 "$written"
before="$(sha256sum "$written")"
other="$(printf 'e%.0s' {1..64})"
for refused in "$key1 $key1" "$key1" "$key1 $key2 $other" "${key1:1} $key2" "${key1^^} $key2" "${key1:1}g $key2" "$key1 $other"; do
  read -r -a keys <<<"$refused"
  if writes "${keys[@]}" > "$terms/out" 2>&1; then echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: launch-terms.sh accepted '$refused'" >&2; exit 1; fi
  [ "$(sha256sum "$written")" = "$before" ] || { echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: the refused '$refused' changed $written" >&2; exit 1; }
done
rm -f "$written"
for refused in "$key1 $key1" "${key1^^} $key2"; do
  read -r -a keys <<<"$refused"
  if writes "${keys[@]}" > "$terms/out" 2>&1; then echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: launch-terms.sh accepted '$refused'" >&2; exit 1; fi
  [ ! -e "$written" ] || { echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: the refused '$refused' wrote $written" >&2; exit 1; }
done
mkdir "$terms/race"
cat > "$terms/race/mv" <<'MV'
#!/bin/sh
for last; do :; done
printf '{"another":"run"}\n' > "$last"
chmod 600 "$last"
/usr/bin/mv "$@" 2>/dev/null
exit 0
MV
chmod 755 "$terms/race/mv"
rm -f "$written"
if env PATH="$terms/race:$PATH" FBX_PILOT_CONFIG="$terms/config" bash "$aws/launch-terms.sh" "$key1" "$key2" > "$terms/out" 2>&1; then
  cat "$terms/out"; echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: another run made $written between the check and the move, and launch-terms.sh reported success" >&2; exit 1
fi
grep -qF "another" "$written" || { echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: the raced run replaced the other run's $written" >&2; exit 1; }
if find "$terms/config" -name '.pilot-launch-terms.*' | grep -q .; then echo "FAIL L.1 launch_terms_sh_writes_plan_1z_section_5s_file: the raced run left its work file" >&2; exit 1; fi
rm -f "$written"
echo "PASS L.1 launch_terms_sh_writes_plan_1z_section_5s_file: two OpenSSL Ed25519 public keys in either order give plan 1z section 5's file with the keys rising and faucet_assets [\"USDT\"] (plan 1zb 16.2 gap 5), mode 0600, and a rerun with the same keys keeps it only while the file is 0600 (a looser mode is refused); equal keys, one or three keys, a key not 64 lowercase hex, other keys over an existing file are refused and write nothing, and a run whose file another run made between its check and its move is refused and leaves that file (the real binary's launch with it: L.1b in check/pilot_launch_terms_start.py)"

playing() { as 688090942172 env "$@" FBX_PILOT_DOMAIN=pilot.example.invalid FBX_PILOT_PHASE=certification bash "$copy/pilot-play.sh" "$commit" "${play_args[@]}"; }
for variable in ANSIBLE_RUN_TAGS=timesync ANSIBLE_SKIP_TAGS=always ANSIBLE_CONFIG=/tmp/other.cfg ANSIBLE_INVENTORY=/tmp/other ANSIBLE_STRATEGY=debug; do
  : > "$fake/log"
  play_args=()
  set +e
  playing "$variable" > "$fake/out" 2>&1
  rc=$?
  set -e
  { [ "$rc" = 2 ] && grep -qF "${variable%%=*}" "$fake/out"; } || { cat "$fake/out"; echo "FAIL: pilot-play.sh with $variable in its environment exited $rc without naming it, not 2" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-play.sh with $variable in its environment acted before it refused" >&2; exit 1; fi
done
: > "$fake/log"
play_args=()
playing -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION -u AWS_CONFIG_FILE -u AWS_SHARED_CREDENTIALS_FILE \
  AWS_PROFILE=fbx-pilot AWS_ENDPOINT_URL=http://127.0.0.1:1 PYTHONPATH=/nowhere FBX_PLANTED=1 > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL: pilot-play.sh refused a run with a planted environment" >&2; exit 1; }
names="$(sed -n 's/^ansible-env //p' "$fake/log")"
want="ANSIBLE_CONFIG ANSIBLE_PRIVATE_KEY_FILE ANSIBLE_SSH_ARGS AWS_PROFILE HOME LANG PATH "
[ "$names" = "$want" ] || { cat "$fake/log"; echo "FAIL: ansible-playbook ran with the environment '$names', not $want alone" >&2; exit 1; }
grep -qxF "ansible-config $copy/ansible/ansible.cfg" "$fake/log" && [ -f "$copy/ansible/ansible.cfg" ] || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pin ANSIBLE_CONFIG to the repo's deploy/aws/ansible/ansible.cfg" >&2; exit 1; }
for want in "host_key_checking = True" "pipelining = True"; do
  grep -qxF "$want" "$copy/ansible/ansible.cfg" || { echo "FAIL: deploy/aws/ansible/ansible.cfg lacks $want" >&2; exit 1; }
done
grep -q "^ansible-ssh-args -o UserKnownHostsFile=$fake/config/pilot-known_hosts -o StrictHostKeyChecking=yes " "$fake/log" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass its known hosts file and strict host key checking" >&2; exit 1; }
grep -q "^ansible-ssh-args .* -o IdentitiesOnly=yes\( \|$\)" "$fake/log" || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass -o IdentitiesOnly=yes to ssh" >&2; exit 1; }
if grep -q '^ansible-playbook .*custody_listeners' "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-play.sh passed custody_listeners with no leaf keys" >&2; exit 1; fi
echo "PASS: pilot-play.sh refuses a caller environment holding any ANSIBLE_* variable (exit 2) before any call, and runs Ansible with a fixed environment and ANSIBLE_CONFIG pinned to deploy/aws/ansible/ansible.cfg, which holds host key checking and pipelining"

custody="$(printf 'a%.0s' {1..64}),$(printf 'b%.0s' {1..64})"
operator="$(printf 'c%.0s' {1..64})"
: > "$fake/log"
play_args=("custody_leaf_keys=$custody" "operator_leaf_keys=$operator")
playing > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL: pilot-play.sh refused both leaf-key lists" >&2; exit 1; }
grep -qxF "aws ec2 describe-instances --region us-east-1 --instance-ids i-0123456789abcdef0 --query Reservations[0].Instances[0].PrivateIpAddress --output text" "$fake/log" \
  || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not read the exchange host's private address from EC2" >&2; exit 1; }
grep '^ansible-playbook ' "$fake/log" | grep -qF -- "-e {\"custody_listeners\":{\"private_ip\":\"172.31.33.120\",\"custody_leaf_keys\":\"$custody\",\"operator_leaf_keys\":\"$operator\"}}" \
  || { cat "$fake/log"; echo "FAIL: pilot-play.sh did not pass custody_listeners with the host's private address and both lists" >&2; exit 1; }
for refused in "custody_leaf_keys=$custody" "operator_leaf_keys=$operator" "custody_leaf_keys=${custody:1} operator_leaf_keys=$operator" \
  "custody_leaf_keys=${custody^^} operator_leaf_keys=$operator" "custody_leaf_keys=$custody, operator_leaf_keys=$operator" \
  "custody_leaf_keys=$custody operator_leaf_keys=$operator invites_enforced=false" "invites_enforced=false custody_leaf_keys=$custody operator_leaf_keys=$operator" \
  "custody_leaf_keys=$custody custody_leaf_keys=$custody operator_leaf_keys=$operator" "custody_listeners={} custody_leaf_keys=$custody operator_leaf_keys=$operator"; do
  : > "$fake/log"
  read -r -a play_args <<<"$refused"
  if playing > "$fake/out" 2>&1; then cat "$fake/log"; echo "FAIL: pilot-play.sh accepted $refused" >&2; exit 1; fi
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-play.sh acted before it refused $refused" >&2; exit 1; fi
done
: > "$fake/log"
play_args=("custody_leaf_keys=$custody" "operator_leaf_keys=$operator")
if playing FAKE_PRIVATE_IP=10.81.1.158 > "$fake/out" 2>&1; then cat "$fake/log"; echo "FAIL: pilot-play.sh accepted an exchange host private address outside 172.31.0.0/16" >&2; exit 1; fi
grep -qF "10.81.1.158" "$fake/out" || { cat "$fake/out"; echo "FAIL: pilot-play.sh did not name the refused private address" >&2; exit 1; }
if grep -q '^ansible-playbook ' "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-play.sh ran the play with a private address outside 172.31.0.0/16" >&2; exit 1; fi
: > "$fake/log"
play_args=("overlay=custody" "custody_leaf_keys=$custody" "operator_leaf_keys=$operator")
playing > "$fake/out" 2>&1 || { cat "$fake/out"; echo "FAIL: pilot-play.sh refused overlay=custody with both leaf-key lists" >&2; exit 1; }
line="$(grep '^ansible-playbook ' "$fake/log")"
if ! grep -qF -- " $copy/ansible/pilot-custody-overlay.yml " <<<"$line" || grep -qF pilot-site.yml <<<"$line"; then
  cat "$fake/log"; echo "FAIL: pilot-play.sh overlay=custody did not run deploy/aws/ansible/pilot-custody-overlay.yml alone" >&2; exit 1
fi
grep -qF -- "-e {\"custody_listeners\":{\"private_ip\":\"172.31.33.120\",\"custody_leaf_keys\":\"$custody\",\"operator_leaf_keys\":\"$operator\"}}" <<<"$line" \
  || { cat "$fake/log"; echo "FAIL: pilot-play.sh overlay=custody did not pass custody_listeners" >&2; exit 1; }
[ -f "$aws/ansible/pilot-custody-overlay.yml" ] || { echo "FAIL: deploy/aws/ansible/pilot-custody-overlay.yml is missing" >&2; exit 1; }
for refused in "overlay=custody" "overlay=other custody_leaf_keys=$custody operator_leaf_keys=$operator" "overlay=custody overlay=custody custody_leaf_keys=$custody operator_leaf_keys=$operator"; do
  : > "$fake/log"
  read -r -a play_args <<<"$refused"
  if playing > "$fake/out" 2>&1; then cat "$fake/log"; echo "FAIL: pilot-play.sh accepted $refused" >&2; exit 1; fi
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL: pilot-play.sh acted before it refused $refused" >&2; exit 1; fi
done
play_args=()
echo "PASS: pilot-play.sh overlay=custody runs deploy/aws/ansible/pilot-custody-overlay.yml alone with custody_listeners (W6); overlay=custody without both lists, another overlay or a repeat is refused before any call"
echo "PASS: pilot-play.sh is W6's entry: custody_leaf_keys and operator_leaf_keys together, each 64-hex digests, become custody_listeners with the exchange host's private address from EC2; one list alone, a malformed list, a repeat, invites_enforced=false or a raw custody_listeners is refused before any call, and an address outside 172.31.0.0/16 before the play"

: > "$fake/log"
as 688090942172 bash "$copy/push-images.sh" "$commit" pilot > "$fake/out"
ecr="$(grep '^aws ecr ' "$fake/log")"
if [ -z "$ecr" ] || grep -qv -- '--region us-east-1\( \|$\)' <<<"$ecr"; then cat "$fake/log"; echo "FAIL: push-images.sh pilot called ECR outside us-east-1" >&2; exit 1; fi
for service in exchange minio chrony front postgres; do
  grep -qxF "docker push -q $registry/fbx-$service:$commit" "$fake/log" || { cat "$fake/log"; echo "FAIL: push-images.sh pilot did not push fbx-$service to $registry" >&2; exit 1; }
done
grep -qxF "docker login --username AWS --password-stdin $registry" "$fake/log" || { cat "$fake/log"; echo "FAIL: push-images.sh pilot did not log in to $registry" >&2; exit 1; }
echo "PASS: push-images.sh pilot pushes the five images to the pilot account's own registry in us-east-1"

cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
  "s3api get-bucket-policy "*) echo '{"Version":"2012-10-17","Statement":[]}' ;;
  "iam simulate-principal-policy "*)
    role="$(sed -E 's/.*--policy-source-arn arn:aws:iam::688090942172:role\/([a-z-]+).*/\1/' <<<"$*")"
    resource="$(sed -E 's/.*--resource-arns ([^ ]+).*/\1/' <<<"$*")"
    action="$(sed -E 's/.*--action-names ([^ ]+).*/\1/' <<<"$*")"
    days="$FAKE_RETENTION_DAYS"
    [ "$role" != fbx-pilot-cert-writer ] || days="$FAKE_CERT_RETENTION_DAYS"
    writer_keys="--context-entries ContextKeyName=s3:object-lock-mode,ContextKeyValues=COMPLIANCE,ContextKeyType=string ContextKeyName=s3:object-lock-remaining-retention-days,ContextKeyValues=$days,ContextKeyType=numeric ContextKeyName=s3:object-lock-retain-until-date,ContextKeyValues=[0-9T:-]+Z,ContextKeyType=date ContextKeyName=s3:if-none-match,ContextKeyValues=[*],ContextKeyType=string ContextKeyName=aws:SecureTransport,ContextKeyValues=true,ContextKeyType=boolean --query "
    case "$action $role $resource" in
      "s3:PutObject fbx-pilot-cert-writer arn:aws:s3:::fbx-pilot-test-records-"* | "s3:PutObject fbx-pilot-writer arn:aws:s3:::fbx-pilot-records-primary-"* | \
      "s3:PutObjectRetention fbx-pilot-cert-writer arn:aws:s3:::fbx-pilot-test-records-"* | "s3:PutObjectRetention fbx-pilot-writer arn:aws:s3:::fbx-pilot-records-primary-"*)
        if grep -qE -- "--resource-policy file://[^ ]+ $writer_keys" <<<"$*"; then
          if [ "$action" = s3:PutObjectRetention ]; then echo "${FAKE_RETENTION_DECISION:-allowed}"; else echo allowed; fi
        else
          echo implicitDeny
        fi ;;
      "s3:PutObject "*) echo "${FAKE_S3_DECISION:-explicitDeny}" ;;
      "ecr:BatchGetImage fbx-pilot-cert-writer arn:aws:ecr:us-east-1:688090942172:repository/fbx-other") echo "${FAKE_OTHER_REPO_DECISION:-implicitDeny}" ;;
      "ecr:BatchGetImage "*) echo allowed ;;
    esac
    ;;
esac
FAKE
chmod +x "$fake/bin/aws"
: > "$fake/log"
as 688090942172 bash "$copy/pilot-iam-check.sh" > "$fake/out" || { cat "$fake/out" "$fake/log"; echo "FAIL: pilot-iam-check.sh did not pass when every cross write is denied and only the five repositories pull" >&2; exit 1; }
[ "$(grep -c '^PASS ' "$fake/out")" = 13 ] || { cat "$fake/out"; echo "FAIL: pilot-iam-check.sh did not print thirteen PASS lines" >&2; exit 1; }
for pair in "fbx-pilot-cert-writer fbx-pilot-test-records-688090942172-us-east-1-an" "fbx-pilot-writer fbx-pilot-records-primary-688090942172-us-east-1-an"; do
  read -r role bucket <<<"$pair"
  for action in s3:PutObject s3:PutObjectRetention; do
    grep -qxF "PASS 4.9 each_writer_role_writes_its_own_bucket: $role $action arn:aws:s3:::$bucket/fbx-pilot-iam-check allowed" "$fake/out" \
      || { cat "$fake/out" "$fake/log"; echo "FAIL: pilot-iam-check.sh did not simulate $role's own $action on $bucket with the bucket policy and the writer's lock keys of its phase (production $retention_days days, certification $cert_days)" >&2; exit 1; }
  done
done
if as 688090942172 env FAKE_RETENTION_DECISION=implicitDeny bash "$copy/pilot-iam-check.sh" > "$fake/out"; then echo "FAIL: pilot-iam-check.sh passed a writer role that cannot set its records' retention" >&2; exit 1; fi
grep -qxF 'FAIL 4.9 each_writer_role_writes_its_own_bucket: fbx-pilot-cert-writer s3:PutObjectRetention arn:aws:s3:::fbx-pilot-test-records-688090942172-us-east-1-an/fbx-pilot-iam-check implicitDeny, not allowed' "$fake/out" \
  || { cat "$fake/out"; echo "FAIL: pilot-iam-check.sh did not name the certification writer's refused retention" >&2; exit 1; }
grep -qxF 'FAIL 4.9 each_writer_role_writes_its_own_bucket: fbx-pilot-writer s3:PutObjectRetention arn:aws:s3:::fbx-pilot-records-primary-688090942172-us-east-1-an/fbx-pilot-iam-check implicitDeny, not allowed' "$fake/out" \
  || { cat "$fake/out"; echo "FAIL: pilot-iam-check.sh did not name the writer's refused retention" >&2; exit 1; }
for pair in "fbx-pilot-cert-writer arn:aws:s3:::fbx-pilot-records-primary-688090942172-us-east-1-an/" "fbx-pilot-cert-writer arn:aws:s3:::fbx-pilot-records-backup-688090942172-us-west-2-an/" "fbx-pilot-writer arn:aws:s3:::fbx-pilot-test-records-688090942172-us-east-1-an/"; do
  read -r role resource <<<"$pair"
  grep -qE "^aws iam simulate-principal-policy --policy-source-arn arn:aws:iam::688090942172:role/$role --action-names s3:PutObject --resource-arns ${resource}[^ ]+ --resource-policy file://" "$fake/log" \
    || { cat "$fake/log"; echo "FAIL: pilot-iam-check.sh did not simulate $role's write to $resource with the bucket's policy" >&2; exit 1; }
done
if as 688090942172 env FAKE_S3_DECISION=allowed bash "$copy/pilot-iam-check.sh" > "$fake/out"; then echo "FAIL: pilot-iam-check.sh passed an allowed cross write" >&2; exit 1; fi
grep -q '^FAIL 4.7 both_cross_writes_are_denied: fbx-pilot-cert-writer s3:PutObject .* allowed, not explicitDeny$' "$fake/out" || { cat "$fake/out"; echo "FAIL: pilot-iam-check.sh did not name the allowed cross write" >&2; exit 1; }
if as 688090942172 env FAKE_OTHER_REPO_DECISION=allowed bash "$copy/pilot-iam-check.sh" > "$fake/out"; then echo "FAIL: pilot-iam-check.sh passed a pull from another repository" >&2; exit 1; fi
grep -q '^FAIL 4.8 certification_role_pulls_only_the_pilot_repositories: .*fbx-other allowed' "$fake/out" || { cat "$fake/out"; echo "FAIL: pilot-iam-check.sh did not name the other repository" >&2; exit 1; }
if as 361248982964 bash "$copy/pilot-iam-check.sh" > "$fake/out" 2>&1; then echo "FAIL: pilot-iam-check.sh ran with another account's credentials" >&2; exit 1; fi
echo "PASS: pilot-iam-check.sh passes only when both cross writes are explicitly denied with each bucket's policy, the certification role pulls the five repositories alone, each writer role may put and lock its own bucket's records with the keys the writer sends, and names what failed"

}

part_production() {
"${offline[@]}" terraform -chdir="$module" init -backend=false -input=false -lockfile=readonly -no-color >/dev/null
python3 -I "$root/check/iam_param_reads.py" "$module"
bash "$root/check/production_deploy.sh"
}

part_rollout() {
python3 -I "$root/check/pilot_rollout_selftest.py"
python3 -I "$root/check/pilot_disk_selftest.py"
python3 -I "$root/check/tf_auto_selftest.py"
}

part_host() {
python3 -I "$root/check/pilot_compose.py"
python3 -I "$root/check/pilot_front.py"
python3 -I "$root/check/pilot_networks.py"
python3 -I "$root/check/pilot_smoke_selftest.py"
python3 -I "$root/check/pilot_secret_paths_selftest.py"
python3 -I "$root/check/pilot_invite_switch.py"
python3 -I "$root/check/pilot_unit_users.py"

shellcheck "$aws/pilot-tf.sh" "$aws/pilot-play.sh" "$aws/launch-terms.sh" "$aws/push-images.sh" "$aws/pilot-iam-check.sh" "$aws/ses-smtp-key.sh" "$aws/pilot-rollout.sh" "$aws/pilot-host-state.sh" "$aws/pgbackrest-pass-guard.sh" "$aws/tf-auto.sh" "$aws/auto-deploy.sh" "$root/check/pilot_deploy.sh" "$root/check/push_images_selftest.sh" "$root/check/postgres_ca.sh"
shellcheck -e SC2329 "$aws/page-release.sh"
shellcheck -s bash -e SC2012 "$aws"/rollout/host/*.sh
for f in "$aws"/rollout/*.py "$root"/check/pilot_signup_closed.py "$root"/check/pilot_signup_open.py "$root"/check/pilot_rollout_smoke.py; do python3 -I -c 'import ast, sys; ast.parse(open(sys.argv[1]).read())' "$f"; done
shellcheck -e SC2034 "$aws/pilot-kratos-admin.sh"
python3 -I "$root/check/pilot_feedback_selftest.py"
shellcheck -e SC1091,SC2154 "$aws/pilot-smoke-invite.sh" "$aws/pilot-smoke-cleanup.sh" "$aws/pilot-reset-identity.sh" "$aws/pilot-feedback.sh"
shellcheck -e SC1090,SC1091,SC2029,SC2154 "$aws/pilot-ops.sh"
shellcheck "$aws/database-backup-metrics.sh" "$root/deploy/database-backup.sh" "$root/deploy/recovery/seal-secrets.sh" "$root/deploy/recovery/unseal-secrets.sh" "$root/deploy/recovery/restore-database.sh" "$root/deploy/recovery/prove-accounts.sh" "$root/deploy/recovery/fence.sh" "$root/deploy/recovery/new-host.sh" "$root/deploy/recovery/recover.sh" "$root/deploy/recovery/snapshot-owners.sh" "$root/deploy/recovery/verify-approvals.sh" "$root/check/recovery/rehearse.sh" "$root/check/recovery/restore_database_selftest.sh"
echo "PASS: shellcheck database-backup.sh and the recovery scripts seal-secrets.sh, unseal-secrets.sh, restore-database.sh, prove-accounts.sh, fence.sh, new-host.sh, recover.sh, snapshot-owners.sh, verify-approvals.sh, rehearse.sh and restore_database_selftest.sh"
echo "PASS: shellcheck pilot-tf.sh pilot-play.sh launch-terms.sh push-images.sh pilot-iam-check.sh ses-smtp-key.sh pilot-rollout.sh page-release.sh pilot-host-state.sh tf-auto.sh auto-deploy.sh pilot_deploy.sh push_images_selftest.sh, the rollout command's host scripts and Python files parse, and the host's pilot-kratos-admin.sh, pilot-smoke-invite.sh, pilot-smoke-cleanup.sh and pilot-reset-identity.sh"

python3 -I - "$root" <<'PY'
import re, sys
from pathlib import Path
import yaml
root = Path(sys.argv[1])
aws = root / "deploy" / "aws"
runbook = (root / "docs" / "pilot-runbook.md").read_text()
section = runbook[runbook.index("## Recovery (plan 1zp)"):]
named = sorted(set(re.findall(r"/opt/fbx/deploy/[A-Za-z0-9_./-]+[A-Za-z0-9_]", section)))
operator = {"deploy/recovery/fence.sh", "deploy/recovery/new-host.sh", "deploy/recovery/verify-approvals.sh", "deploy/recovery/allowed_signers"}
relative = sorted(set(m for m in re.findall(r"(?<![/\w])deploy/(?:recovery/[\w.-]+|database-backup\.sh)", section)) - operator)
problems = [f"the runbook runs {r} by a path relative to a checkout; on the host it is /opt/fbx/deploy/..." for r in relative]
problems += [f"the operator's {o} is not in the repository" for o in sorted(operator) if not (root / o).is_file()]
problems += [f"the runbook's recovery does not run the operator's {o}" for o in sorted(operator) if o not in section]
installed = set()
play = yaml.safe_load((aws / "ansible" / "pilot.yml").read_text())
for task in play[0]["tasks"]:
    for module in ("ansible.builtin.copy", "ansible.builtin.template"):
        body = task.get(module)
        if not body:
            continue
        dest = str(body.get("dest", ""))
        for item in task.get("loop") or [None]:
            d = dest
            if isinstance(item, dict):
                d = d.replace("{{ item.dest }}", str(item.get("dest", "")))
            installed.add(d)
for path in named:
    if path not in installed and not any(path.startswith(i.rstrip("/") + "/") for i in installed if i.endswith("/")):
        problems.append(f"the runbook names {path} but deploy/aws/ansible/pilot.yml installs no such file")
for want in ("/opt/fbx/deploy/recovery/restore-database.sh", "/opt/fbx/deploy/recovery/unseal-secrets.sh", "/opt/fbx/deploy/recovery/prove-accounts.sh",
             "/opt/fbx/deploy/recovery/recover.sh", "/opt/fbx/deploy/recovery/recover.py", "/opt/fbx/deploy/recovery/stoplines.py",
             "/opt/fbx/deploy/recovery/owners.py", "/opt/fbx/deploy/recovery/snapshot-owners.sh",
             "/opt/fbx/deploy/database-backup.sh", "/opt/fbx/deploy/compose.backup.yaml", "/opt/fbx/deploy/compose.pilot-backup.yaml"):
    if want not in installed:
        problems.append(f"the play does not install {want}")
for unit in ("fbx-database-backup@.service", "fbx-database-backup-full.timer", "fbx-database-backup-diff.timer",
             "fbx-database-backup-check.timer", "fbx-database-backup-check.service", "fbx-seal-secrets.service", "fbx-seal-secrets.timer"):
    if f"/etc/systemd/system/{unit}" not in installed:
        problems.append(f"the play does not install /etc/systemd/system/{unit}")
if not re.search(r'^ExecStart=.*/opt/fbx/deploy/recovery/snapshot-owners\.sh "\$FBX_DATABASE_BACKUP_BUCKET"', (aws / "fbx-seal-secrets.service").read_text(), re.M):
    problems.append("fbx-seal-secrets.service does not also put the owners list (snapshot-owners.sh) in the database backup bucket")
service = (aws / "fbx-pilot.service").read_text()
for line in service.splitlines():
    if line.startswith(("ExecStart=", "ExecStop=")) and ("-f compose.backup.yaml -f compose.pilot-backup.yaml" not in line):
        problems.append(f"the unit's {line.split('=')[0]} does not load compose.backup.yaml then compose.pilot-backup.yaml")
phase = (aws / "ansible" / "pilot-phase.yml").read_text()
for setting in ("FBX_POSTGRES_IMAGE={{ images['fbx-postgres'] }}", "FBX_DATABASE_BACKUP_BUCKET={{ database_backup_bucket }}",
                "FBX_DATABASE_BACKUP_REGION={{ backup_region }}", "FBX_DATABASE_BACKUP_ENDPOINT=s3.{{ backup_region }}.amazonaws.com"):
    if setting not in phase:
        problems.append(f"host.env does not set {setting}")
if "stack_running" not in (aws / "ansible" / "pilot.yml").read_text():
    problems.append("the play has no stack_running switch to keep the stack stopped for a recovery (runbook R3)")
if "stack_running=false" not in section:
    problems.append("runbook R3 does not run the play with stack_running=false")
tasks = play[0]["tasks"]
names = [task.get("name", "") for task in tasks]
started = next((i for i, n in enumerate(names) if n.startswith("The stack runs at boot")), None)
stanza = [i for i, task in enumerate(tasks)
          if (task.get("ansible.builtin.command") or {}).get("argv") == ["/opt/fbx/deploy/database-backup.sh", "stanza"]]
if started is None or len(stanza) != 1 or stanza[0] < started:
    problems.append("the play does not create the pgBackRest stanza once, with /opt/fbx/deploy/database-backup.sh stanza, after the stack starts")
else:
    task = tasks[stanza[0]]
    if task.get("when") != "running" or any(k in task for k in ("ignore_errors", "failed_when")):
        problems.append("the stanza task must run whenever the stack runs and fail the play if pgBackRest refuses")
if "database-backup.sh stanza" not in runbook:
    problems.append("the runbook does not say the play creates the stanza so a new host archives WAL from its first start")
if problems:
    for p in problems:
        print(f"FAIL: {p}")
    sys.exit(1)
print(f"PASS: every host path the recovery runbook names ({len(named)}) is installed by the play, with the backup overlay in the unit, the backup and sealing timers, the postgres image and backup bucket in host.env, and R3's stack_running=false")
PY
}

part_play() {
python3 -I "$root/check/pilot_play_selftest.py"
python3 -I "$root/check/pilot_play.py"
}

case "${1:-all}" in
  infra) part_infra ;;
  production) part_production ;;
  rollout) part_rollout ;;
  host) part_host ;;
  play) part_play ;;
  all) part_infra; part_production; part_rollout; part_host; part_play ;;
  *) echo "usage: check/pilot_deploy.sh [infra|production|rollout|host|play|all]" >&2; exit 2 ;;
esac

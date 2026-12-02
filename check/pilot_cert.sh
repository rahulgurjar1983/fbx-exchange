#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform ansible-playbook shellcheck python3 git ssh-keygen curl dpkg-deb sha256sum docker openssl cargo; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
cert="$root/deploy/pilot-cert"
module="$cert/terraform"
for path in "$module" "$cert/tf.sh" "$root/check/pilot_cert_plan.py" "$cert/play.sh" "$cert/ansible/node.yml"; do
  [ -e "$path" ] || { echo "FAIL: ${path#"$root"/} is missing" >&2; exit 1; }
done
offline=(env -u TF_DATA_DIR -u AWS_PROFILE -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION
  AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true TF_IN_AUTOMATION=1)

terraform fmt -check -recursive "$cert"
echo "PASS: terraform fmt -check -recursive deploy/pilot-cert"

"${offline[@]}" terraform -chdir="$module" init -backend=false -input=false -lockfile=readonly -no-color >/dev/null
"${offline[@]}" terraform -chdir="$module" validate -no-color
log="$("${offline[@]}" terraform -chdir="$module" test -no-color 2>&1)" || { printf '%s\n' "$log"; echo "FAIL: terraform test" >&2; exit 1; }
grep '\.\.\. \(pass\|fail\|skip\)$' <<<"$log"
declared="$(cat "$module"/tests/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$declared" -gt 0 ] && [ "$runs" = "$declared" ] || { echo "FAIL: terraform test passed $runs of $declared declared runs" >&2; exit 1; }
echo "PASS: terraform test, every one of $runs runs passed offline on mock providers (T.1-T.5)"

if [ "$(cat "$module"/*.tf | grep -c '^provider "aws"')" != 1 ] || grep -q '^\s*alias\s*=' "$module"/*.tf; then
  echo "FAIL: the module has another aws provider configuration than the one with allowed_account_ids and default_tags" >&2; exit 1
fi
backend="$(awk '/^  backend "s3" \{/,/^  \}/' "$module/versions.tf" | tr -s ' ')"
for want in ' key = "fbx-pilot/cert-custody.tfstate"' ' region = "us-east-1"' ' dynamodb_table = "fbx-pilot-tflock"'; do
  grep -qxF "$want" <<<"$backend" || { printf '%s\n' "$backend"; echo "FAIL: the state backend lacks$want" >&2; exit 1; }
done
grep -qxF '  allowed_account_ids = ["688090942172"]' "$module/versions.tf" || { echo "FAIL: the aws provider does not allow the pilot account 688090942172 alone" >&2; exit 1; }
echo "PASS: one aws provider, allowing only 688090942172; the state is fbx-pilot/cert-custody.tfstate under the pilot's lock table, apart from the node's and the records' states"

plain="$(mktemp -d)"
trap 'rm -rf "$plain"' EXIT
mkdir "$plain/.terraform"
cp "$module"/*.tf "$module/.terraform.lock.hcl" "$plain/"
ln -s "$module/.terraform/providers" "$plain/.terraform/providers"
printf 'terraform {\n  backend "local" {}\n}\n' > "$plain/backend_override.tf"
"${offline[@]}" terraform -chdir="$plain" init -input=false -lockfile=readonly -no-color >/dev/null
"${offline[@]}" terraform -chdir="$plain" graph > "$plain/graph.dot"
python3 -I - "$plain/graph.dot" <<'PY'
import re
import sys

text = open(sys.argv[1]).read()
nodes = set(re.findall(r'^\s*"([^"]+)" \[label=', text, re.M))
edges = set(re.findall(r'^\s*"([^"]+)" -> "([^"]+)";', text, re.M))
def reach(start):
    seen, todo = set(), [start]
    while todo:
        here = todo.pop()
        for a, b in edges:
            if a == here and b not in seen:
                seen.add(b)
                todo.append(b)
    return seen


kinds = {}
for n in nodes:
    if not n.startswith("data."):
        kinds.setdefault(n.split(".")[0], set()).add(n)
fails = []
for kind in ("aws_security_group_rule", "aws_vpc_security_group_egress_rule", "aws_eip", "aws_eip_association", "aws_network_interface", "aws_network_interface_attachment",
             "aws_lb", "aws_vpc_endpoint", "aws_vpc_peering_connection", "aws_nat_gateway", "aws_route", "aws_route_table", "aws_subnet", "aws_vpc"):
    if kind in kinds:
        fails.append(f"the configuration has {sorted(kinds[kind])}, which plan 1zb section 3 does not allow")
if kinds.get("aws_vpc_security_group_ingress_rule") != {"aws_vpc_security_group_ingress_rule.exchange_custody"}:
    fails.append(f"the ingress rules are {sorted(kinds.get('aws_vpc_security_group_ingress_rule', []))}, not the exchange's 9443 rule alone")
rule = "aws_vpc_security_group_ingress_rule.exchange_custody"
if {b for a, b in edges if a == rule} != {"aws_security_group.cert_custody", "data.aws_security_group.exchange"}:
    fails.append(f"{rule} depends on {sorted(b for a, b in edges if a == rule)}, not the exchange's group and the certification custody group alone")
if kinds.get("aws_instance") != {"aws_instance.cert_custody"}:
    fails.append(f"the instances are {sorted(kinds.get('aws_instance', []))}, not the certification custody instance alone")
for edge in [("aws_volume_attachment.data", "aws_ebs_volume.data"), ("aws_volume_attachment.data", "aws_instance.cert_custody"), ("aws_instance.cert_custody", "data.aws_subnet.exchange"),
             ("aws_cloudwatch_metric_alarm.disk", "aws_instance.cert_custody")]:
    if edge[1] not in reach(edge[0]):
        fails.append(f"{edge[0]} does not depend on {edge[1]}")
alarms = sorted(kinds.get("aws_cloudwatch_metric_alarm", []))
if len(alarms) != 7:
    fails.append(f"the alarms are {alarms}, not plan 1zb section 5's seven")
for alarm in alarms:
    if "data.aws_sns_topic.alarms" not in reach(alarm):
        fails.append(f"{alarm} does not page through fbx-pilot-node-alarms")
for f in fails:
    print(f"FAIL: {f}")
sys.exit(1 if fails else 0)
PY
echo "PASS: the configuration graph: one instance in the exchange's subnet; no VPC, subnet, route, NAT, address, endpoint or peering of its own; one ingress rule, the exchange's 9443 from the certification custody group; the data volume and the disk alarm hang on the instance; all seven alarms page through fbx-pilot-node-alarms"

unset_plan="$("${offline[@]}" timeout -k 5 300 terraform -chdir="$plain" plan -input=false -no-color -var "ssh_public_key=ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test" 2>&1)" \
  && { printf '%s\n' "$unset_plan"; echo "FAIL C.1 custody_alarms_need_an_explicit_custody_service: a plan without custody_service exited 0" >&2; exit 1; }
grep -q 'input variable "custody_service" is not set, and has no' <<<"$unset_plan" \
  || { printf '%s\n' "$unset_plan" | tail -n 20; echo "FAIL C.1 custody_alarms_need_an_explicit_custody_service: a plan without custody_service did not stop on Terraform's 'No value for required variable' for it, so a rollout that forgets it gets no custody alarms" >&2; exit 1; }
echo "PASS C.1 custody_alarms_need_an_explicit_custody_service: the real Terraform refuses a plan of the module that does not set custody_service"

python3 -I "$root/check/pilot_cert_plan_selftest.py"

fake="$(mktemp -d)"
trap 'rm -rf "$plain" "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/config"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
fake="$(cd "$(dirname "$0")/.." && pwd)"
printf 'terraform data=%s umask=%s %s\n' "${TF_DATA_DIR:-}" "$(umask)" "$*" >> "$fake/log"
printf 'terraform-env %s\n' "$(compgen -e | grep -vx 'PWD\|SHLVL\|_\|OLDPWD' | sort | tr '\n' ' ')" >> "$fake/log"
all="$*"
case "$all" in
  *" plan "*-out=*) echo "a saved plan" > "${all##*-out=}" ;;
  *" show -json "*)
    file="${all##* }"
    printf 'terraform-show %s\n' "$file" >> "$fake/log"
    if [ -s "$fake/tamper" ]; then echo tampered >> "$file"; fi
    if [ -s "$fake/swap" ]; then echo swapped > "$(cat "$fake/swap")"; fi
    if [ -s "$fake/show" ]; then cat "$(cat "$fake/show")"; fi
    ;;
  *" apply "*)
    file="${all##* }"
    printf 'terraform-apply %s mode=%s bytes=%s\n' "$file" "$(stat -c %a "$(dirname "$file")")" "$(cat "$file")" >> "$fake/log"
    ;;
esac
FAKE
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
esac
FAKE
chmod +x "$fake/bin/"*
: > "$fake/config/pilot-cert.tfvars"
echo "ssh-ed25519 AAAA test" > "$fake/config/pilot-cert-ssh.pub"
fixture="$root/check/fixtures/pilot_cert_plan.json"
python3 -I - "$root/check" "$fixture" "$fake" <<'PY'
import copy
import json
import sys

sys.path.insert(0, sys.argv[1])
import pilot_cert_plan_selftest as s

recorded = json.load(open(sys.argv[2]))
destroy = copy.deepcopy(recorded)
s.as_destroy(destroy)
json.dump(destroy, open(f"{sys.argv[3]}/destroy.json", "w"))
bad = copy.deepcopy(recorded)
s.after("aws_volume_attachment.data", instance_id="i-011bee10bcf21df2a")(bad)
json.dump(bad, open(f"{sys.argv[3]}/bad.json", "w"))
PY
as() { env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT="$1" FBX_PILOT_CONFIG="$fake/config" "${@:2}"; }
showing() { printf '%s' "$1" > "$fake/show"; printf '%s' "${2:-}" > "$fake/tamper"; printf '%s' "${3:-}" > "$fake/swap"; }
saved="$fake/config/pilot-cert.plan"
dsaved="$fake/config/pilot-cert-destroy.plan"
ran() { grep -qxF "terraform data=$fake/config/pilot-cert-terraform umask=0077 -chdir=$module $1" "$fake/log"; }
: > "$fake/log"
if as 123456789012 bash "$cert/tf.sh" plan 2>"$fake/err"; then echo "FAIL: tf.sh ran with another account's credentials" >&2; exit 1; fi
grep -q "not the pilot's 688090942172" "$fake/err" || { cat "$fake/err"; echo "FAIL: tf.sh did not say why it refused another account" >&2; exit 1; }
if grep -v '^aws sts get-caller-identity ' "$fake/log" | grep -q .; then cat "$fake/log"; echo "FAIL: tf.sh acted before it refused another account" >&2; exit 1; fi
: > "$fake/log"
as 688090942172 bash "$cert/tf.sh" plan
as 688090942172 bash "$cert/tf.sh" plan -detailed-exitcode
as 688090942172 bash "$cert/tf.sh" plan -destroy
showing "$fixture"
as 688090942172 bash "$cert/tf.sh" apply > "$fake/out"
showing "$fake/destroy.json"
as 688090942172 bash "$cert/tf.sh" apply -destroy >> "$fake/out"
showing ""
as 688090942172 bash "$cert/tf.sh" show -json
as 688090942172 bash "$cert/tf.sh" output -raw data_volume_id
as 688090942172 bash "$cert/tf.sh" state list
as 688090942172 bash "$cert/tf.sh" state show aws_instance.cert_custody
as 688090942172 bash "$cert/tf.sh" init
init="$(grep '^terraform ' "$fake/log" | grep ' init ')"
if [ "$(grep -c . <<<"$init")" -lt 10 ] || grep -qv "data=$fake/config/pilot-cert-terraform umask=0077 -chdir=$module init -input=false -reconfigure -backend-config=bucket=fbx-pilot-tfstate-688090942172\$" <<<"$init"; then
  cat "$fake/log"; echo "FAIL: tf.sh did not initialise the pilot state bucket, owner-only, with its data in the config directory" >&2; exit 1
fi
for want in "plan -input=false -var-file=$fake/config/pilot-cert.tfvars -out=$saved" "plan -input=false -detailed-exitcode -var-file=$fake/config/pilot-cert.tfvars -out=$saved" \
  "plan -destroy -input=false -var-file=$fake/config/pilot-cert.tfvars -out=$dsaved" "show -json $saved" \
  "output -raw data_volume_id" "state list" "state show aws_instance.cert_custody"; do
  ran "$want" || { cat "$fake/log"; echo "FAIL: tf.sh did not run terraform $want" >&2; exit 1; }
done
{ grep -q '^PASS: the first apply plan' "$fake/out" && grep -q '^PASS: the destroy plan' "$fake/out"; } \
  || { cat "$fake/out"; echo "FAIL: tf.sh apply did not pass the saved plan, and apply -destroy the saved destroy plan, through check/pilot_cert_plan.py" >&2; exit 1; }
for case in "bad|apply|a plan naming the mainnet instance" "fixture|apply -destroy|a create plan applied as a destroy" "tamper|apply|a saved plan changed while it was checked"; do
  IFS='|' read -r kind command what <<<"$case"
  : > "$fake/log"
  show="$fake/bad.json"; tamper=""
  [ "$kind" = fixture ] && show="$fixture"
  [ "$kind" = tamper ] && { show="$fixture"; tamper=1; }
  read -r -a words <<<"$command"
  showing "$show" "$tamper"
  if as 688090942172 bash "$cert/tf.sh" "${words[@]}" > "$fake/out" 2>&1; then cat "$fake/out"; echo "FAIL: tf.sh $command applied $what" >&2; exit 1; fi
  if grep -q "^terraform .* apply \|^terraform-apply " "$fake/log"; then cat "$fake/log"; echo "FAIL: tf.sh $command reached terraform apply with $what" >&2; exit 1; fi
done
showing ""
as 688090942172 bash "$cert/tf.sh" plan
as 688090942172 bash "$cert/tf.sh" plan -destroy
for case in "apply|$saved|$fixture|PASS: the first apply plan" "apply -destroy|$dsaved|$fake/destroy.json|PASS: the destroy plan"; do
  IFS='|' read -r command file show passed <<<"$case"
  read -r -a words <<<"$command"
  : > "$fake/log"
  showing "$show" "" "$file"
  as 688090942172 bash "$cert/tf.sh" "${words[@]}" > "$fake/out" 2>&1 || { cat "$fake/out" "$fake/log"; echo "FAIL: tf.sh $command refused a saved plan swapped after its private copy was made" >&2; exit 1; }
  grep -q "^$passed" "$fake/out" || { cat "$fake/out"; echo "FAIL: tf.sh $command did not pass its copy through check/pilot_cert_plan.py" >&2; exit 1; }
  shown="$(sed -n 's/^terraform-show //p' "$fake/log")"
  applied="$(sed -n 's/^terraform-apply //p' "$fake/log")"
  copy="${applied%% mode=*}"
  { [ "$(grep -c . <<<"$shown")" = 1 ] && [ "$(grep -c . <<<"$applied")" = 1 ]; } || { cat "$fake/log"; echo "FAIL: tf.sh $command did not show once and apply once" >&2; exit 1; }
  [ "$shown" = "$copy" ] || { cat "$fake/log"; echo "FAIL: tf.sh $command checked $shown but applied $copy" >&2; exit 1; }
  ran "apply -input=false $copy" || { cat "$fake/log"; echo "FAIL I.1: tf.sh $command did not run terraform apply -input=false on its copy" >&2; exit 1; }
  [ "$copy" != "$file" ] && [ "$(dirname "$copy")" != "$(dirname "$file")" ] || { cat "$fake/log"; echo "FAIL: tf.sh $command checked and applied $file itself, not a private copy" >&2; exit 1; }
  [ "$applied" = "$copy mode=700 bytes=a saved plan" ] || { cat "$fake/log"; echo "FAIL: tf.sh $command applied '$applied', not the saved plan's bytes from a 0700 directory" >&2; exit 1; }
  [ ! -e "$copy" ] || { echo "FAIL: tf.sh $command left its private copy $copy" >&2; exit 1; }
done
showing ""
for planted in "TF_CLI_ARGS=-target=aws_instance.cert_custody" "TF_CLI_ARGS_plan=-target=aws_instance.cert_custody" "TF_CLI_ARGS_apply=-auto-approve" "TF_CLI_ARGS_init=-upgrade"; do
  : > "$fake/log"
  set +e
  as 688090942172 env "$planted" bash "$cert/tf.sh" plan > "$fake/out" 2>&1
  rc=$?
  set -e
  { [ "$rc" = 2 ] && grep -qF "${planted%%=*}" "$fake/out"; } || { cat "$fake/out"; echo "FAIL: tf.sh with $planted in its environment exited $rc without naming it, not 2" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL: tf.sh with $planted in its environment acted before it refused" >&2; exit 1; fi
done
: > "$fake/log"
as 688090942172 env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION -u AWS_CONFIG_FILE -u AWS_SHARED_CREDENTIALS_FILE \
  AWS_PROFILE=fbx-pilot TF_VAR_wallet_birth_height=1 TF_WORKSPACE=other TF_CLI_CONFIG_FILE=/dev/null TF_LOG=trace AWS_ENDPOINT_URL=http://127.0.0.1:1 FBX_PLANTED=1 bash "$cert/tf.sh" plan
names="$(sed -n 's/^terraform-env //p' "$fake/log" | sort -u)"
[ "$names" = "AWS_PROFILE HOME PATH TF_DATA_DIR TF_VAR_ssh_public_key " ] || { cat "$fake/log"; echo "FAIL: terraform ran with the environment '$names', not AWS_PROFILE HOME PATH TF_DATA_DIR TF_VAR_ssh_public_key alone" >&2; exit 1; }
for extra in "apply -auto-approve" "apply other.plan" "apply -destroy other.plan" "show other.plan" "plan -out=elsewhere" "plan -target=aws_instance.cert_custody" "plan -destroy -detailed-exitcode -refresh=false" \
  "destroy" "import aws_instance.cert_custody i-011bee10bcf21df2a" "state mv aws_instance.cert_custody aws_instance.other" "state rm aws_ebs_volume.data" "state push x" "state pull" \
  "plan -input=true" "plan -detailed-exitcode -input=true" "apply -input=true" "plan -destroy -input=true" "taint aws_instance.cert_custody" "untaint aws_instance.cert_custody" "refresh" "console" "workspace new other" "force-unlock 1" "output -raw a b" "state show" "init -upgrade" "version" ""; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if as 688090942172 bash "$cert/tf.sh" "${words[@]}" 2>/dev/null; then echo "FAIL: tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q "^terraform .* -chdir=$module [a-z]" "$fake/log" && grep "^terraform .* -chdir=$module [a-z]" "$fake/log" | grep -qv " init -input=false -reconfigure "; then cat "$fake/log"; echo "FAIL: tf.sh $extra reached terraform" >&2; exit 1; fi
done
real_tf="$(command -v terraform)"
mkdir -p "$fake/toy" "$fake/shim"
printf 'variable "missing" {\n  type = string\n}\n' > "$fake/toy/main.tf"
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
env PATH="$fake/shim:$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT=688090942172 FBX_PILOT_CONFIG="$fake/config" timeout -k 5 60 bash "$cert/tf.sh" plan <&3 > "$fake/out" 2>&1
rc=$?
set -e
exec 3>&-
for proc in /proc/[0-9]*; do
  if [ "$(cat "$proc/comm" 2>/dev/null)" = terraform ] && tr '\0' ' ' < "$proc/cmdline" 2>/dev/null | grep -qF -- "-chdir=$fake/toy "; then kill -9 "${proc#/proc/}" 2>/dev/null || true; fi
done
{ [ "$rc" != 0 ] && [ "$rc" != 124 ] && [ "$rc" != 137 ] && grep -q "No value for required variable" "$fake/out"; } \
  || { cat "$fake/out"; echo "FAIL I.1 a_missing_variable_fails_at_once: tf.sh plan with a variable unset and stdin open exited $rc, not at once with Terraform's 'No value for required variable' (124 or 137: it waited at the prompt)" >&2; exit 1; }
echo "PASS I.1 a_missing_variable_fails_at_once: tf.sh plan, through the real Terraform on a module with a variable unset and stdin an open pipe, exits $rc inside 60 s with 'No value for required variable'; every plan and apply it runs carries -input=false"
echo "PASS: deploy/pilot-cert/tf.sh refuses another account before anything else; runs only init, plan to its saved file (or -destroy to its saved destroy file), apply of that file, show, output, state list and state show; refuses any TF_CLI_ARGS or TF_CLI_ARGS_* in its environment (exit 2) before anything runs and runs Terraform with a fixed environment; applies a private 0700 copy of the saved file only after check/pilot_cert_plan.py passes that same copy and its SHA-256 is unchanged, so a saved file swapped after the copy changes nothing; refuses import, state mv, state rm and every other command; keeps Terraform's data owner-only"

ansible-playbook --syntax-check -i localhost, "$cert/ansible/node.yml" >/dev/null
echo "PASS: ansible-playbook --syntax-check deploy/pilot-cert/ansible/node.yml"

smp_url=https://s3.amazonaws.com/session-manager-downloads/plugin/1.2.896.0/ubuntu_64bit/session-manager-plugin.deb
smp_sha=53f51fcc67314a4bf85888a38a3967cd41f8d0f28a60a9469a63acf935ba713e
downloads="${FBX_CI_TOOLS:-$HOME/.cache/fbx-ci}/downloads"
mkdir -p "$downloads"
smp_deb="$downloads/session-manager-plugin-1.2.896.0.deb"
if [ ! -f "$smp_deb" ]; then
  smp_part="$(mktemp "$smp_deb.XXXXXX.part")"
  curl -sSfL --retry 10 --retry-all-errors -o "$smp_part" "$smp_url" || { rm -f "$smp_part"; echo "FAIL: could not download $smp_url" >&2; exit 1; }
  mv "$smp_part" "$smp_deb"
fi
echo "$smp_sha  $smp_deb" | sha256sum -c --quiet - || { rm -f "$smp_deb"; echo "FAIL: $smp_url does not have the pinned SHA-256" >&2; exit 1; }
dpkg-deb -x "$smp_deb" "$fake/smp"
ln -s "$fake/smp/usr/local/sessionmanagerplugin/bin/session-manager-plugin" "$fake/bin/session-manager-plugin"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
fake="$(cd "$(dirname "$0")/.." && pwd)"
printf 'terraform %s\n' "$*" >> "$fake/log"
case "$*" in
  *" output -raw region") echo us-east-1 ;;
  *" output -raw cert_custody_instance_id") cat "$fake/instance" ;;
  *" output -raw data_volume_id") echo vol-0aaaaaaaaaaaaaaaa ;;
  *" output -raw custody_repository_url") echo 688090942172.dkr.ecr.us-east-1.amazonaws.com/fbx-custody ;;
esac
FAKE
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo 688090942172 ;;
  "ec2 describe-instances "*) echo "$FAKE_DESCRIBE" ;;
  "ec2 get-console-output "*) exit 1 ;;
  *) exit 2 ;;
esac
FAKE
cat > "$fake/bin/ssh" <<'FAKE'
#!/usr/bin/env bash
printf 'ssh %s\n' "$*" >> "$FAKE_LOG"
for arg in "$@"; do
  case "$arg" in UserKnownHostsFile=*) printf '%s %s\n' "$FAKE_INSTANCE" "$(cut -d' ' -f1,2 "$FAKE_HOST_PUB")" > "${arg#UserKnownHostsFile=}" ;; esac
done
FAKE
cat > "$fake/bin/ansible-playbook" <<'FAKE'
#!/usr/bin/env bash
fake="$(cd "$(dirname "$0")/.." && pwd)"
printf 'ansible-playbook %s\n' "$*" >> "$fake/log"
printf 'ansible-env %s\n' "$(compgen -e | grep -vx 'PWD\|SHLVL\|_\|OLDPWD' | sort | tr '\n' ' ')" >> "$fake/log"
printf 'ansible-config %s\n' "${ANSIBLE_CONFIG:-}" >> "$fake/log"
FAKE
chmod +x "$fake/bin/"*
ssh-keygen -q -t ed25519 -N '' -f "$fake/hostkey"
mkdir -p "$fake/repo/deploy/pilot-cert/ansible" "$fake/repo/deploy/aws"
cp "$cert/play.sh" "$cert/tf.sh" "$fake/repo/deploy/pilot-cert/"
cp "$cert/ansible/ansible.cfg" "$fake/repo/deploy/pilot-cert/ansible/"
cp "$root/deploy/aws/host-key.sh" "$fake/repo/deploy/aws/"
touch "$fake/repo/deploy/pilot-cert/ansible/node.yml" "$fake/repo/deploy/pilot-cert/ansible/custody.yml"
launch=1d2c3b4a1d2c3b4a1d2c3b4a1d2c3b4a1d2c3b4a1d2c3b4a1d2c3b4a1d2c3b4a
mkdir -p "$fake/repo/deploy/pilot-cert/evidence"
printf '{"spki_sha256": ["%s"], "launch": ["%s"], "descriptor_checksums": []}\n' "$(printf 'e%.0s' {1..64})" "$launch" > "$fake/repo/deploy/pilot-cert/evidence/cert-artifacts.json"
mkdir -p "$fake/config/pilot-cert-backup"
printf 'age-encryption.org/v1\nthe check'"'"'s backup\n' > "$fake/config/pilot-cert-backup/descriptors.age"
printf '{"wallet": "fbx-pilot-testnet4", "chain": "testnet4", "house_address": "tb1qcheck"}\n' > "$fake/repo/deploy/pilot-cert/evidence/testnet4-wallet.json"
backup_sha="$(sha256sum "$fake/config/pilot-cert-backup/descriptors.age" | cut -d' ' -f1)"
evidence_sha="$(sha256sum "$fake/repo/deploy/pilot-cert/evidence/testnet4-wallet.json" | cut -d' ' -f1)"
restored() { printf '{"stage": "%s", "wallet": "%s", "chain": "testnet4", "backup_sha256": "%s", "evidence_sha256": "%s"}\n' "$@" > "$fake/repo/deploy/pilot-cert/evidence/testnet4-restore.json"; }
restored restore-verified fbx-pilot-testnet4 "$backup_sha" "$evidence_sha"
git -C "$fake/repo" init -q
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m copy
commit="$(git -C "$fake/repo" rev-parse HEAD)"
good="i-0123456789abcdef0 fbx-pilot-cert-custody subnet-037f5520da25bd279 running"
planted=()
playing() { printf '%s\n' "$1" > "$fake/instance"; env "${planted[@]}" PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_INSTANCE="$1" FAKE_DESCRIBE="$2" FAKE_HOST_PUB="$fake/hostkey.pub" FBX_PILOT_CONFIG="$fake/config" FBX_TRY_KEY_WAIT=5 FBX_TRY_KEY_EVERY=1 bash "$fake/repo/deploy/pilot-cert/play.sh" "$commit" "${@:3}"; }
for case in "i-011bee10bcf21df2a|i-011bee10bcf21df2a fbx-pilot-custody subnet-0977919a4dcb0a936 running|is the mainnet node's instance" \
  "i-0123456789abcdef0|i-0123456789abcdef0 fbx-pilot-exchange subnet-037f5520da25bd279 running|is tagged Name=fbx-pilot-exchange, not fbx-pilot-cert-custody" \
  "i-0123456789abcdef0|i-0123456789abcdef0 fbx-pilot-cert-custody subnet-0977919a4dcb0a936 running|is in subnet-0977919a4dcb0a936, not the exchange host's subnet-037f5520da25bd279" \
  "i-0123456789abcdef0|i-0123456789abcdef0 None subnet-037f5520da25bd279 running|is tagged Name=None"; do
  IFS='|' read -r instance described said <<<"$case"
  : > "$fake/log"
  if playing "$instance" "$described" > "$fake/out" 2>&1; then cat "$fake/out"; echo "FAIL N.4: play.sh went on for $described" >&2; exit 1; fi
  grep -qF "refused: $instance $said" "$fake/out" || { cat "$fake/out"; echo "FAIL N.4: play.sh did not say $instance $said" >&2; exit 1; }
  if grep -q '^ssh \|^ansible-playbook \|^aws ssm \|^aws ec2 get-console-output ' "$fake/log"; then cat "$fake/log"; echo "FAIL N.4: play.sh opened a session for $described" >&2; exit 1; fi
  if [ "$instance" = i-011bee10bcf21df2a ] && grep -q '^aws ec2 ' "$fake/log"; then cat "$fake/log"; echo "FAIL N.4: play.sh called EC2 about the mainnet instance" >&2; exit 1; fi
done
: > "$fake/log"
printf '%s %s\n' i-0123456789abcdef0 "$(cut -d' ' -f1,2 "$fake/hostkey.pub")" > "$fake/config/pilot-cert-known_hosts"
playing i-0123456789abcdef0 "$good" > "$fake/out" 2>&1 || { cat "$fake/out" "$fake/log"; echo "FAIL N.4: play.sh refused the certification custody instance" >&2; exit 1; }
grep -qxF "aws ec2 describe-instances --region us-east-1 --instance-ids i-0123456789abcdef0 --query Reservations[0].Instances[0].[InstanceId, Tags[?Key=='Name'] | [0].Value, SubnetId, State.Name] --output text" "$fake/log" \
  || { cat "$fake/log"; echo "FAIL N.4: play.sh did not read the instance's tag and subnet from EC2 before the session" >&2; exit 1; }
grep -qF 'ProxyCommand=aws ssm start-session --region us-east-1 --target %h --document-name AWS-StartSSHSession' "$fake/log" || { cat "$fake/log"; echo "FAIL N.4: play.sh did not reach the instance through Session Manager" >&2; exit 1; }
grep -qF '/deploy/pilot-cert/ansible/node.yml -e {"data_volume_id":"vol-0aaaaaaaaaaaaaaaa","cert_instance_id":"i-0123456789abcdef0"}' "$fake/log" \
  || { cat "$fake/log"; echo "FAIL N.4: play.sh did not pass the module's volume and instance to the play" >&2; exit 1; }
grep -qxF "ansible-config $fake/repo/deploy/pilot-cert/ansible/ansible.cfg" "$fake/log" || { cat "$fake/log"; echo "FAIL N.4: play.sh did not pin ANSIBLE_CONFIG to the repo's deploy/pilot-cert/ansible/ansible.cfg" >&2; exit 1; }
: > "$fake/log"
planted=(-u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION -u AWS_CONFIG_FILE -u AWS_SHARED_CREDENTIALS_FILE
  AWS_PROFILE=fbx-pilot AWS_ENDPOINT_URL=http://127.0.0.1:1 PYTHONPATH=/nowhere FBX_PLANTED=1)
playing i-0123456789abcdef0 "$good" > "$fake/out" 2>&1 || { cat "$fake/out" "$fake/log"; echo "FAIL N.4: play.sh refused the certification custody instance with a planted environment" >&2; exit 1; }
planted=()
names="$(sed -n 's/^ansible-env //p' "$fake/log")"
want="ANSIBLE_CONFIG ANSIBLE_PRIVATE_KEY_FILE ANSIBLE_SSH_ARGS AWS_PROFILE HOME LANG PATH "
[ "$names" = "$want" ] || { cat "$fake/log"; echo "FAIL N.4: ansible-playbook ran with the environment '$names', not $want alone" >&2; exit 1; }
for variable in ANSIBLE_RUN_TAGS=timesync ANSIBLE_SKIP_TAGS=always ANSIBLE_CONFIG=/tmp/other.cfg ANSIBLE_INVENTORY=/tmp/other ANSIBLE_STRATEGY=debug; do
  : > "$fake/log"
  planted=("$variable")
  set +e
  playing i-0123456789abcdef0 "$good" > "$fake/out" 2>&1
  rc=$?
  set -e
  planted=()
  { [ "$rc" = 2 ] && grep -qF "${variable%%=*}" "$fake/out"; } || { cat "$fake/out"; echo "FAIL N.4: play.sh with $variable in its environment exited $rc without naming it, not 2" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL N.4: play.sh with $variable in its environment acted before it refused" >&2; exit 1; fi
done
: > "$fake/log"
playing i-0123456789abcdef0 "$good" --check > "$fake/out" 2>&1 || { cat "$fake/out" "$fake/log"; echo "FAIL N.4: play.sh refused --check" >&2; exit 1; }
grep -q '^ansible-playbook .*"cert_instance_id":"i-0123456789abcdef0"} --check$' "$fake/log" || { cat "$fake/log"; echo "FAIL N.4: play.sh did not pass --check to the play" >&2; exit 1; }
for extra in "-e ansible_host=10.81.1.158" "--limit other" "--check --diff" "-e {\"cert_instance_id\":\"i-0fedcba9876543210\"}" "-i other" "--check -e x=1" "-v"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  set +e
  playing i-0123456789abcdef0 "$good" "${words[@]}" > "$fake/out" 2>&1
  rc=$?
  set -e
  { [ "$rc" = 2 ] && grep -qF "usage: deploy/pilot-cert/play.sh <commit> [--check]" "$fake/out"; } || { cat "$fake/out"; echo "FAIL N.4: play.sh $extra exited $rc without its usage, not 2" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL N.4: play.sh $extra acted before it refused the argument" >&2; exit 1; fi
done
echo "PASS N.4 the_play_refuses_the_mainnet_instance_id: play.sh refuses i-011bee10bcf21df2a by literal before any EC2 call, and an instance tagged otherwise, untagged or in another subnet before any session; the certification custody instance reaches the play with this module's volume and instance; play.sh takes no argument but --check (anything else: usage, exit 2, before any call); a caller environment holding any ANSIBLE_* variable is refused (exit 2) before any call; Ansible runs with a fixed environment and ANSIBLE_CONFIG pinned to the repo's ansible.cfg"

digest="sha256:$(printf 'a%.0s' {1..64})"
image="688090942172.dkr.ecr.us-east-1.amazonaws.com/fbx-custody@$digest"
for flags in "" "--check"; do
  : > "$fake/log"
  read -r -a words <<<"$flags"
  playing i-0123456789abcdef0 "$good" custody "$digest" "${words[@]}" > "$fake/out" 2>&1 || { cat "$fake/out" "$fake/log"; echo "FAIL W10: play.sh custody $digest $flags refused the certification custody instance" >&2; exit 1; }
  want="/deploy/pilot-cert/ansible/custody.yml -e {\"cert_instance_id\":\"i-0123456789abcdef0\",\"custody_image\":\"$image\",\"custody_journal\":\"$launch\",\"custody_restore\":{\"backup_sha256\":\"$backup_sha\",\"evidence_sha256\":\"$evidence_sha\"}}"
  line="$(grep '^ansible-playbook ' "$fake/log" || true)"
  [ "$(grep -c . <<<"$line")" = 1 ] && [[ "$line" == *"$want${flags:+ $flags}" ]] \
    || { cat "$fake/log"; echo "FAIL W10: play.sh custody $flags did not run custody.yml with the instance, the image by digest under the module's repository and the inventory's launch hash" >&2; exit 1; }
  if grep -q '/deploy/pilot-cert/ansible/node.yml' "$fake/log"; then cat "$fake/log"; echo "FAIL W10: play.sh custody ran the node play" >&2; exit 1; fi
done
for extra in "custody" "custody sha256:abc" "custody $(printf 'a%.0s' {1..64})" "custody sha256:$(printf 'A%.0s' {1..64})" "custody $digest --diff" "custody $digest -e x=1" "node $digest"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  set +e
  playing i-0123456789abcdef0 "$good" "${words[@]}" > "$fake/out" 2>&1
  rc=$?
  set -e
  { [ "$rc" = 2 ] && grep -qF "usage: deploy/pilot-cert/play.sh <commit> [--check]" "$fake/out"; } || { cat "$fake/out"; echo "FAIL W10: play.sh $extra exited $rc without its usage, not 2" >&2; exit 1; }
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL W10: play.sh $extra acted before it refused the argument" >&2; exit 1; fi
done
recommit() { git -C "$fake/repo" add -A && git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m "$1" && commit="$(git -C "$fake/repo" rev-parse HEAD)"; }
refused_restore() {
  : > "$fake/log"
  if playing i-0123456789abcdef0 "$good" custody "$digest" > "$fake/out" 2>&1; then cat "$fake/out"; echo "FAIL W10: play.sh custody went on with $1" >&2; exit 1; fi
  grep -qF "$2" "$fake/out" || { cat "$fake/out"; echo "FAIL W10: play.sh custody with $1 did not say $2" >&2; exit 1; }
  if grep -q '^ssh \|^ansible-playbook \|^aws ssm \|^aws ec2 ' "$fake/log"; then cat "$fake/log"; echo "FAIL W10: play.sh custody with $1 called the instance or EC2" >&2; exit 1; fi
}
rm "$fake/repo/deploy/pilot-cert/evidence/testnet4-restore.json"
recommit "before the drill"
refused_restore "no restore evidence (before the drill)" "deploy/pilot-cert/evidence/testnet4-restore.json"
restored restore-verified fbx-pilot-testnet4 "$(printf 'b%.0s' {1..64})" "$evidence_sha"
recommit "another backup"
refused_restore "restore evidence for another backup" "is not the SHA-256 of $fake/config/pilot-cert-backup/descriptors.age"
restored restore-verified fbx-pilot-testnet4 "$backup_sha" "$(printf 'c%.0s' {1..64})"
recommit "another wallet evidence"
refused_restore "restore evidence for another wallet evidence" "is not the SHA-256 of deploy/pilot-cert/evidence/testnet4-wallet.json"
restored recorded fbx-pilot-testnet4 "$backup_sha" "$evidence_sha"
recommit "not verified"
refused_restore "restore evidence of another stage" "deploy/pilot-cert/evidence/testnet4-restore.json"
restored restore-verified fbx-other "$backup_sha" "$evidence_sha"
recommit "another wallet"
refused_restore "restore evidence of another wallet" "deploy/pilot-cert/evidence/testnet4-restore.json"
restored restore-verified fbx-pilot-testnet4 "$backup_sha" "$evidence_sha"
recommit "verified"
mv "$fake/config/pilot-cert-backup/descriptors.age" "$fake/config/pilot-cert-backup/descriptors.age.kept"
refused_restore "no fetched backup" "$fake/config/pilot-cert-backup/descriptors.age"
mv "$fake/config/pilot-cert-backup/descriptors.age.kept" "$fake/config/pilot-cert-backup/descriptors.age"
: > "$fake/log"
playing i-0123456789abcdef0 "$good" custody "$digest" > "$fake/out" 2>&1 || { cat "$fake/out" "$fake/log"; echo "FAIL W10: play.sh custody refused after a verified drill" >&2; exit 1; }
echo "PASS W10 waits for stage 5: play.sh custody refuses before any EC2 call or session with no restore evidence, restore evidence of another stage or wallet, or whose backup or wallet evidence SHA-256 differs from the fetched backup and deploy/pilot-cert/evidence/testnet4-wallet.json, or with no fetched backup; it goes on after a verified drill and passes both hashes to the play"
for evidence in '{"launch": ["1d2c", "x"]}' '{"launch": []}' 'not json'; do
  printf '%s\n' "$evidence" > "$fake/repo/deploy/pilot-cert/evidence/cert-artifacts.json"
  git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -a -m evidence
  commit="$(git -C "$fake/repo" rev-parse HEAD)"
  : > "$fake/log"
  if playing i-0123456789abcdef0 "$good" custody "$digest" > "$fake/out" 2>&1; then cat "$fake/out"; echo "FAIL W10: play.sh custody went on with the inventory $evidence" >&2; exit 1; fi
  grep -qF 'deploy/pilot-cert/evidence/cert-artifacts.json' "$fake/out" || { cat "$fake/out"; echo "FAIL W10: play.sh custody did not name the inventory it refused" >&2; exit 1; }
  if grep -q '^ssh \|^ansible-playbook ' "$fake/log"; then cat "$fake/log"; echo "FAIL W10: play.sh custody opened a session with the inventory $evidence" >&2; exit 1; fi
done
echo "PASS W10 play.sh custody: play.sh <commit> custody sha256:<digest> [--check] runs custody.yml alone with the module's instance, the image by digest under the module's ECR repository and the one launch hash of deploy/pilot-cert/evidence/cert-artifacts.json and the restore evidence's two hashes; a malformed digest or another argument is its usage (exit 2) before any call; an inventory without exactly one well-formed launch hash is refused before any session"

python3 -I "$root/check/pilot_cert_play.py"
python3 -I "$root/check/pilot_cert_rollout_selftest.py"
python3 -I "$root/check/pilot_custody_compose.py"
python3 -I "$root/check/cert_artifacts_absent_selftest.py"
python3 -I "$root/check/pilot_custody_tls.py"
python3 -I "$root/check/pilot_custody_smoke_selftest.py"
python3 -I "$root/check/mainnet_node_readonly_selftest.py"
python3 -I "$root/check/sg_descriptions_selftest.py"
python3 -I "$root/check/iam_param_reads_selftest.py"
bash "$root/check/push_custody_image_selftest.sh"
python3 -I "$root/check/s1_gate_selftest.py"
python3 -I "$root/check/plan_w1_kinds.py"

shellcheck "$cert/tf.sh" "$cert/push-custody-image.sh" "$root/check/push_custody_image_selftest.sh" "$cert/play.sh" "$cert/cert-ca.sh" "$cert/rollout.sh" "$cert/ansible/custody-passphrase" "$root/check/pilot_cert.sh" "$root/check/pilot_cert_service.sh" "$root/check/pilot_cert/fence-init"
echo "PASS: shellcheck deploy/pilot-cert/tf.sh deploy/pilot-cert/push-custody-image.sh check/push_custody_image_selftest.sh deploy/pilot-cert/play.sh deploy/pilot-cert/cert-ca.sh deploy/pilot-cert/rollout.sh deploy/pilot-cert/ansible/custody-passphrase check/pilot_cert.sh check/pilot_cert_service.sh check/pilot_cert/fence-init"

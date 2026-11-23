#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform shellcheck python3; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
cert="$root/deploy/pilot-cert"
module="$cert/terraform"
for path in "$module" "$cert/tf.sh" "$root/check/pilot_cert_plan.py"; do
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

python3 -I "$root/check/pilot_cert_plan_selftest.py"

fake="$(mktemp -d)"
trap 'rm -rf "$plain" "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/config"
cat > "$fake/bin/terraform" <<'FAKE'
#!/usr/bin/env bash
printf 'terraform data=%s umask=%s %s\n' "${TF_DATA_DIR:-}" "$(umask)" "$*" >> "$FAKE_LOG"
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
as() { env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT="$1" FBX_PILOT_CONFIG="$fake/config" "${@:2}"; }
: > "$fake/log"
if as 123456789012 bash "$cert/tf.sh" plan 2>"$fake/err"; then echo "FAIL: tf.sh ran with another account's credentials" >&2; exit 1; fi
grep -q "not the pilot's 688090942172" "$fake/err" || { cat "$fake/err"; echo "FAIL: tf.sh did not say why it refused another account" >&2; exit 1; }
if grep -v '^aws sts get-caller-identity ' "$fake/log" | grep -q .; then cat "$fake/log"; echo "FAIL: tf.sh acted before it refused another account" >&2; exit 1; fi
: > "$fake/log"
as 688090942172 bash "$cert/tf.sh" plan
as 688090942172 bash "$cert/tf.sh" apply
as 688090942172 bash "$cert/tf.sh" show -json
init="$(grep '^terraform ' "$fake/log" | grep ' init ')"
if [ "$(grep -c . <<<"$init")" != 3 ] || grep -qv "data=$fake/config/pilot-cert-terraform umask=0077 -chdir=$module init -input=false -reconfigure -backend-config=bucket=fbx-pilot-tfstate-688090942172\$" <<<"$init"; then
  cat "$fake/log"; echo "FAIL: tf.sh did not initialise the pilot state bucket, owner-only, with its data in the config directory" >&2; exit 1
fi
for want in "plan -var-file=$fake/config/pilot-cert.tfvars -out=$fake/config/pilot-cert.plan" "apply $fake/config/pilot-cert.plan" "show -json $fake/config/pilot-cert.plan"; do
  grep -qxF "terraform data=$fake/config/pilot-cert-terraform umask=0077 -chdir=$module $want" "$fake/log" \
    || { cat "$fake/log"; echo "FAIL: tf.sh did not run terraform $want" >&2; exit 1; }
done
for extra in "apply -auto-approve" "apply other.plan" "show other.plan" "plan -out=elsewhere" "destroy"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if as 688090942172 bash "$cert/tf.sh" "${words[@]}" 2>/dev/null; then echo "FAIL: tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q "^terraform .* -chdir=$module \(apply\|show\|plan\|destroy\)" "$fake/log"; then cat "$fake/log"; echo "FAIL: tf.sh $extra reached terraform" >&2; exit 1; fi
done
echo "PASS: deploy/pilot-cert/tf.sh refuses another account before anything else, plans into its saved plan with the owner's tfvars, applies and shows only that plan, refuses destroy and any other plan file, and keeps Terraform's data owner-only"

shellcheck "$cert/tf.sh" "$root/check/pilot_cert.sh"
echo "PASS: shellcheck deploy/pilot-cert/tf.sh check/pilot_cert.sh"

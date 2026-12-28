#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in terraform ansible ansible-playbook shellcheck python3 gpg gpgconf curl dpkg-deb sha256sum; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
pilot="$root/deploy/pilot"
module="$pilot/terraform"
for path in "$module" "$pilot/tf.sh" "$pilot/state-bucket.sh" "$pilot/play.sh" "$pilot/ansible/node.yml"; do
  [ -e "$path" ] || { echo "FAIL: ${path#"$root"/} is missing" >&2; exit 1; }
done
offline=(env -u TF_DATA_DIR -u AWS_PROFILE -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_REGION -u AWS_DEFAULT_REGION
  AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true TF_IN_AUTOMATION=1)

terraform fmt -check -recursive "$pilot"
echo "PASS: terraform fmt -check -recursive deploy/pilot"

"${offline[@]}" terraform -chdir="$module" init -backend=false -input=false -lockfile=readonly -no-color >/dev/null
"${offline[@]}" terraform -chdir="$module" validate -no-color
log="$("${offline[@]}" terraform -chdir="$module" test -no-color 2>&1)" || { printf '%s\n' "$log"; echo "FAIL: terraform test" >&2; exit 1; }
grep '\.\.\. \(pass\|fail\|skip\)$' <<<"$log"
declared="$(cat "$module"/tests/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$declared" -gt 0 ] && [ "$runs" = "$declared" ] || { echo "FAIL: terraform test passed $runs of $declared declared runs" >&2; exit 1; }
echo "PASS: terraform test, every one of $runs runs passed offline on mock providers"

python3 -I "$root/check/iam_param_reads.py" "$module"

rendered="$(mktemp -d)"
trap 'rm -rf "$rendered"' EXIT
ANSIBLE_LOCALHOST_WARNING=False ANSIBLE_INVENTORY_UNPARSED_WARNING=False ansible localhost -i localhost, -c local -m ansible.builtin.template \
  -a "src=$pilot/ansible/cloudwatch-agent.json.j2 dest=$rendered/cloudwatch-agent.json" -e "@$pilot/ansible/pins.json" \
  -e "ansible_python_interpreter=$(command -v python3)" >/dev/null
grep -q 'src: cloudwatch-agent.json.j2' "$pilot/ansible/node.yml" || { echo "FAIL: node.yml does not write cloudwatch-agent.json.j2" >&2; exit 1; }
log="$("${offline[@]}" terraform -chdir="$module" test -test-directory=agent -var "agent_config=\"$rendered/cloudwatch-agent.json\"" -no-color 2>&1)" || { printf '%s\n' "$log"; echo "FAIL: terraform test agent" >&2; exit 1; }
grep '\.\.\. \(pass\|fail\|skip\)$' <<<"$log"
declared="$(cat "$module"/agent/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$declared" -gt 0 ] && [ "$runs" = "$declared" ] || { echo "FAIL: terraform test agent passed $runs of $declared declared runs" >&2; exit 1; }
echo "PASS: terraform test agent, the disk alarm's namespace, metric and dimensions and the measurement log group are the ones the CloudWatch agent configuration rendered by Ansible publishes"

if log="$("${offline[@]}" terraform -chdir="$module" test -test-directory=guards -no-color 2>&1)"; then
  printf '%s\n' "$log"; echo "FAIL: terraform test guards tore down the node volume; prevent_destroy did not hold" >&2; exit 1
fi
declared="$(cat "$module"/guards/*.tftest.hcl | grep -c '^run "' || true)"
runs="$(grep -c '^  run "[a-z0-9_]*"\.\.\. pass$' <<<"$log" || true)"
[ "$runs" = "$declared" ] || { printf '%s\n' "$log"; echo "FAIL: terraform test guards passed $runs of $declared declared runs" >&2; exit 1; }
held="$(tr '\n' ' ' <<<"$log" | tr -s ' ' | grep -oE 'Resource [a-z0-9_.]+ has lifecycle.prevent_destroy set' | cut -d' ' -f2 | sort -u)"
[ "$held" = aws_ebs_volume.node ] || { printf '%s\n' "$log"; echo "FAIL: prevent_destroy held for: $held, not the node volume alone" >&2; exit 1; }
echo "PASS: terraform test guards, an AMI change keeps the custody instance and prevent_destroy keeps the node volume"

if [ "$(cat "$module"/*.tf | grep -c '^provider "aws"')" != 1 ] || grep -q '^\s*alias\s*=' "$module"/*.tf; then
  echo "FAIL: the module has another aws provider configuration than the one with allowed_account_ids and default_tags" >&2; exit 1
fi
plain="$(mktemp -d)"
trap 'rm -rf "$rendered" "$plain"' EXIT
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
users = {n: {a for a, b in edges if b == n} for n in nodes}
kinds = {}
for n in nodes:
    if not n.startswith("data."):
        kinds.setdefault(n.split(".")[0], set()).add(n)
fails = []
for kind in ("aws_vpc_security_group_ingress_rule", "aws_security_group_rule", "aws_eip_association", "aws_network_interface", "aws_network_interface_attachment", "aws_lb", "aws_vpc_endpoint", "aws_vpc_peering_connection"):
    if kind in kinds:
        fails.append(f"the configuration has {sorted(kinds[kind])}, which section 4 does not allow on the node's network")
if kinds.get("aws_instance") != {"aws_instance.custody"}:
    fails.append(f"the instances are {sorted(kinds.get('aws_instance', []))}, not the custody instance alone")
if kinds.get("aws_eip") != {"aws_eip.nat"} or users["aws_eip.nat"] != {"aws_nat_gateway.pilot"}:
    fails.append(f"a public address other than the NAT gateway's exists or is used: {sorted(kinds.get('aws_eip', []))}, used by {sorted(users.get('aws_eip.nat', []))}")
if not users["aws_internet_gateway.pilot"] <= {"aws_route_table.public", "aws_nat_gateway.pilot"}:
    fails.append(f"the internet gateway is used by {sorted(users['aws_internet_gateway.pilot'])}, not only the public route table and the NAT gateway")
if users["aws_subnet.public"] != {"aws_nat_gateway.pilot", "aws_route_table_association.public"}:
    fails.append(f"the public subnet holds {sorted(users['aws_subnet.public'])}, not only the NAT gateway")
if users["aws_route_table.private"] != {"aws_route_table_association.private"} or ("aws_route_table.private", "aws_nat_gateway.pilot") not in edges:
    fails.append("the private route table is not the private subnet's, through the NAT gateway")
for edge in [("aws_volume_attachment.node", "aws_ebs_volume.node"), ("aws_volume_attachment.node", "aws_instance.custody"), ("aws_cloudwatch_metric_alarm.node_disk", "aws_instance.custody")]:
    if edge not in edges:
        fails.append(f"{edge[0]} does not depend on {edge[1]}")
for alarm in sorted(kinds.get("aws_cloudwatch_metric_alarm", [])):
    if (alarm, "aws_sns_topic.alarms") not in edges:
        fails.append(f"{alarm} does not page through the alarm topic")
for f in fails:
    print(f"FAIL: {f}")
sys.exit(1 if fails else 0)
PY
echo "PASS: the configuration graph: one provider configuration; no ingress rule, endpoint, peering or extra interface; one instance; the one public address is the NAT gateway's; the internet gateway serves only the public route table; the node volume and disk alarm hang on the custody instance; every alarm pages through the topic"

ansible-playbook --syntax-check -i localhost, "$pilot/ansible/node.yml" >/dev/null
echo "PASS: ansible-playbook --syntax-check deploy/pilot/ansible/node.yml"

python3 -I "$root/check/bitcoin_install_selftest.py"
red=0
python3 -I "$root/check/bitcoin_conf_selftest.py" || red=1
python3 -I "$root/check/bitcoin_resend_selftest.py" || red=1
[ "$red" = 0 ] || exit 1
python3 -I "$root/check/pilot_node_plan_selftest.py"

fake="$(mktemp -d)"
trap 'rm -rf "$rendered" "$plain" "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/config"
for tool in terraform ansible-playbook ssh; do
  cat > "$fake/bin/$tool" <<'FAKE'
#!/usr/bin/env bash
printf '%s data=%s umask=%s %s\n' "$(basename "$0")" "${TF_DATA_DIR:-}" "$(umask)" "$*" >> "$FAKE_LOG"
FAKE
done
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
esac
FAKE
smp_url=https://s3.amazonaws.com/session-manager-downloads/plugin/1.2.896.0/ubuntu_64bit/session-manager-plugin.deb
smp_sha=53f51fcc67314a4bf85888a38a3967cd41f8d0f28a60a9469a63acf935ba713e
smp_bin_sha=6f6971b0ea322215cb8b316cd290c09a13c916114149a6b4c65358c232be6130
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
chmod +x "$fake/bin/"*
echo "alert_email = \"alerts@example.invalid\"" > "$fake/config/pilot-node.tfvars"
echo "ssh-ed25519 AAAA test" > "$fake/config/pilot-node-ssh.pub"
as() { env PATH="$fake/bin:$PATH" FAKE_LOG="$fake/log" FAKE_ACCOUNT="$1" FBX_PILOT_CONFIG="$fake/config" "${@:2}"; }
for script in tf.sh state-bucket.sh play.sh; do
  : > "$fake/log"
  args=(plan)
  [ "$script" = play.sh ] && args=("$(git -C "$root" rev-parse HEAD)")
  if as 123456789012 bash "$pilot/$script" "${args[@]}" 2>"$fake/err"; then echo "FAIL: $script ran with another account's credentials" >&2; exit 1; fi
  grep -q "not the pilot's 688090942172" "$fake/err" || { cat "$fake/err"; echo "FAIL: $script did not say why it refused another account" >&2; exit 1; }
  if grep -v '^aws sts get-caller-identity ' "$fake/log" | grep -q .; then cat "$fake/log"; echo "FAIL: $script acted before it refused another account" >&2; exit 1; fi
done
echo "PASS: tf.sh, state-bucket.sh and play.sh refuse credentials of any account but 688090942172 before they call anything else"

mkdir -p "$fake/old" "$fake/none" "$fake/other"
printf '#!/usr/bin/env bash\n[ "$*" = --version ] && echo 1.2.835.0\n' > "$fake/old/session-manager-plugin"
printf '#!/usr/bin/env bash\n[ "$*" = --version ] && echo 1.2.896.0\n' > "$fake/other/session-manager-plugin"
cp "$fake/bin/aws" "$fake/bin/terraform" "$fake/bin/ansible-playbook" "$fake/bin/ssh" "$fake/none/"
cp "$fake/none/"* "$fake/old/"
cp "$fake/none/"* "$fake/other/"
chmod +x "$fake/old/"* "$fake/none/"* "$fake/other/"*
for case in old none other; do
  : > "$fake/log"
  if env PATH="$fake/$case:/usr/bin:/bin" FAKE_LOG="$fake/log" FAKE_ACCOUNT=688090942172 FBX_PILOT_CONFIG="$fake/config" bash "$pilot/play.sh" "$(git -C "$root" rev-parse HEAD)" 2>"$fake/err"; then
    echo "FAIL: play.sh ran without session-manager-plugin 1.2.896.0 ($case)" >&2; exit 1
  fi
  for needle in "session-manager-plugin 1.2.896.0 is required" "$smp_bin_sha" "$smp_url" "$smp_sha"; do
    grep -qF "$needle" "$fake/err" || { cat "$fake/err"; echo "FAIL: play.sh did not name the pinned session-manager-plugin install ($case): $needle" >&2; exit 1; }
  done
  if grep -q . "$fake/log"; then cat "$fake/log"; echo "FAIL: play.sh acted before it refused a missing or other session-manager-plugin ($case)" >&2; exit 1; fi
done
echo "PASS: play.sh accepts the binary from AWS's pinned .deb and refuses a missing plugin, another version, or another binary that reports 1.2.896.0, before it calls anything, naming the binary's and the .deb's pinned SHA-256"

: > "$fake/log"
as 688090942172 bash "$pilot/tf.sh" plan
as 688090942172 bash "$pilot/tf.sh" apply
as 688090942172 bash "$pilot/tf.sh" show -json
init="$(grep '^terraform ' "$fake/log" | grep ' init ')"
if [ "$(grep -c . <<<"$init")" != 3 ] || grep -qv "data=$fake/config/pilot-node-terraform umask=0077 -chdir=$module init -input=false -reconfigure -backend-config=bucket=fbx-pilot-tfstate-688090942172\$" <<<"$init"; then
  cat "$fake/log"; echo "FAIL: tf.sh did not initialise the pilot state bucket, owner-only, with its data in the config directory" >&2; exit 1
fi
for want in "plan -input=false -var-file=$fake/config/pilot-node.tfvars -out=$fake/config/pilot-node.plan" "apply -input=false $fake/config/pilot-node.plan" "show -json $fake/config/pilot-node.plan"; do
  grep -qxF "terraform data=$fake/config/pilot-node-terraform umask=0077 -chdir=$module $want" "$fake/log" \
    || { cat "$fake/log"; echo "FAIL: tf.sh did not run terraform $want" >&2; exit 1; }
done
for extra in "apply -auto-approve" "apply other.plan" "show other.plan" "plan -out=elsewhere" "destroy" "plan -input=true" "plan -detailed-exitcode -input=true" "plan -input" "state list -input=true"; do
  : > "$fake/log"
  read -r -a words <<<"$extra"
  if as 688090942172 bash "$pilot/tf.sh" "${words[@]}" 2>/dev/null; then echo "FAIL: tf.sh $extra exited 0" >&2; exit 1; fi
  if grep -q "^terraform .* -chdir=$module \(apply\|show\|plan\|destroy\)" "$fake/log"; then cat "$fake/log"; echo "FAIL: tf.sh $extra reached terraform" >&2; exit 1; fi
done
echo "PASS: tf.sh plans into its saved plan with the owner's tfvars, applies and shows only that plan, refuses destroy and any other plan file, and keeps Terraform's data owner-only"

shellcheck "$pilot/tf.sh" "$pilot/state-bucket.sh" "$pilot/play.sh" "$root/check/pilot_node.sh"
echo "PASS: shellcheck tf.sh state-bucket.sh play.sh pilot_node.sh"

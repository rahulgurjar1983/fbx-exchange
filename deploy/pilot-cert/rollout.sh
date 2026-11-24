#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws base64 cut date grep mktemp openssl python3 sha256sum ssh stat; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/pilot-cert/rollout.sh <rollout id> W4 <commit> | W5 | W6 <commit> | W7 | W8 | W9 | W10 <commit> sha256:<digest> | rollback"
id="${1:?$usage}"
step="${2:?$usage}"
shift 2
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes, at most 40" >&2; exit 2; }
case "$step" in
  W4 | W6) [ "$#" = 1 ] && [[ "$1" =~ ^[0-9a-f]{40}$ ]] || { echo "$usage" >&2; exit 2; } ;;
  W10) [ "$#" = 2 ] && [[ "$1" =~ ^[0-9a-f]{40}$ ]] && [[ "$2" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "$usage" >&2; exit 2; } ;;
  W5 | W7 | W8 | W9 | rollback) [ "$#" = 0 ] || { echo "$usage" >&2; exit 2; } ;;
  W0 | W1 | W2 | W3 | W11) echo "$step is not this script's: it covers W4-W10 and their rollback R10-R4; plan 1zb section 7 runs $step by hand until slice 7" >&2; exit 2 ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
pilot_account=688090942172
mainnet_instance=i-011bee10bcf21df2a
server_ip=172.31.33.120
domain=pilot.fbatchex.com
parameter=/fbx-pilot/cert/testnet4-wallet-passphrase
host_aws=/usr/local/lib/fbx/aws-cli/bin/aws
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
mkdir -p "$config"
record="$config/pilot-cert-rollout-$id.jsonl"
touch "$record"
chmod 600 "$record"
[ "$(stat -c %a "$record")" = 600 ] || { echo "$record is not 0600" >&2; exit 1; }

tls=/etc/fbx-custody/tls
xtls=/opt/fbx/state/secrets/tls
manifest() {
  case "$1" in
    W4)
      printf 'cert\tunit\t%s\n' fbx-node-measure-testnet4.timer bitcoind-testnet4.service 'srv-bitcoin\x2dtestnet4.mount' chrony.service amazon-cloudwatch-agent.service
      printf 'cert\tfile\t%s\n' /etc/chrony/chrony.conf /etc/ssh/sshd_config.d/10-fbx.conf '/etc/systemd/system/srv-bitcoin\x2dtestnet4.mount' \
        /etc/systemd/system/bitcoind-testnet4.service /etc/systemd/system/fbx-node-measure-testnet4.service /etc/systemd/system/fbx-node-measure-testnet4.timer \
        /opt/fbx/verify.py /opt/fbx/bitcoin_install.py /usr/local/lib/fbx/node_measure.py /usr/local/lib/fbx/testnet4-wallet.sh \
        /opt/aws/amazon-cloudwatch-agent/etc/fbx-node.json
      ;;
    W5)
      printf 'cert\tsecret\t%s\n' "$tls/client.key"
      printf 'cert\tfile\t%s\n' "$tls/client.pem" "$tls/server-ca.pem"
      printf 'exchange\tsecret\t%s\n' "$xtls/internal.key"
      printf 'exchange\tfile\t%s\n' "$xtls/internal.pem" "$xtls/custody-ca.pem" "$xtls/operator-ca.pem"
      ;;
    W6)
      printf 'exchange\tunit\t%s\n' fbx-pilot.service
      printf 'exchange\tsecret\t%s\n' "$xtls/internal.key"
      printf 'exchange\tfile\t%s\n' /opt/fbx/custody.env /etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf /opt/fbx/deploy/compose.pilot-custody.yaml \
        "$xtls/internal.pem" "$xtls/custody-ca.pem" "$xtls/operator-ca.pem"
      ;;
    W10)
      printf 'cert\tunit\t%s\n' fbx-custody-health.timer fbx-custody-passphrase.timer fbx-custody.service
      printf 'cert\tsecret\t%s\n' "$tls/client.key"
      printf 'cert\tfile\t%s\n' "$tls/client.pem" "$tls/server-ca.pem" /etc/fbx-custody/service.env /etc/systemd/system/fbx-custody.service \
        /etc/systemd/system/fbx-custody-health.service /etc/systemd/system/fbx-custody-health.timer \
        /etc/systemd/system/fbx-custody-passphrase.service /etc/systemd/system/fbx-custody-passphrase.timer \
        /usr/local/lib/fbx/custody-passphrase /usr/local/lib/fbx/custody-health /opt/aws/amazon-cloudwatch-agent/etc/fbx-custody.json
      ;;
  esac
}

note() { printf '{"rollout":"%s","step":"%s","event":"%s","time":"%s"%s}\n' "$id" "$1" "$2" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${3:-}" >> "$record"; }
began() { grep -qF "\"step\":\"$1\",\"event\":\"begin\"" "$record"; }
query() {
  python3 -I - "$record" "$@" <<'PY'
import json, sys
path, step, event, key = sys.argv[1:5]
host = sys.argv[5] if len(sys.argv) > 5 else None
found = None
for line in open(path):
    v = json.loads(line)
    if v.get("step") == step and v.get("event") == event and (host is None or v.get("host") == host):
        found = v
if found is None:
    sys.exit(3)
value = found.get(key)
print(value if isinstance(value, str) else json.dumps(value, sort_keys=True))
PY
}
values() {
  python3 -I - "$record" "$@" <<'PY'
import json, sys
path, step, event, key = sys.argv[1:5]
for line in open(path):
    v = json.loads(line)
    if v.get("step") == step and v.get("event") == event and key in v:
        print(v[key])
PY
}
pass() { echo "PASS $step: $*"; }
refuse() { echo "FAIL $step: $*" >&2; return 1; }
tfout() { bash "$here/tf.sh" output -raw "$1"; }
cert_target=""
exchange_target=""
on() {
  local host="$1" region instance
  shift
  case "$host" in
    cert)
      if [ -z "$cert_target" ]; then
        instance="$(tfout cert_custody_instance_id)"
        [ "$instance" != "$mainnet_instance" ] || { echo "refused: $instance is the mainnet node's instance, which no step of plan 1zb targets" >&2; return 1; }
        [[ "$instance" =~ ^i-[0-9a-f]{17}$ ]] || { echo "refused: the module's output cert_custody_instance_id is '$instance', not an instance id" >&2; return 1; }
        region="$(tfout region)"
        cert_target="$instance $region"
      fi
      read -r instance region <<<"$cert_target"
      ssh -o UserKnownHostsFile="$config/pilot-cert-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -i "$config/pilot-cert-ssh" \
        -o ProxyCommand="aws ssm start-session --region $region --target %h --document-name AWS-StartSSHSession --parameters portNumber=%p" "ubuntu@$instance" "$@"
      ;;
    exchange)
      [ -n "$exchange_target" ] || exchange_target="$(bash "$root/deploy/aws/pilot-tf.sh" output -raw exchange_public_ip)"
      [[ "$exchange_target" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "refused: the exchange's address '$exchange_target' is not an IPv4 address" >&2; return 1; }
      ssh -o UserKnownHostsFile="$config/pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -i "$config/try-host-ssh" "admin@$exchange_target" "$@"
      ;;
    *) echo "no host $host" >&2; return 1 ;;
  esac
}
host_py() {
  local host="$1" request="$2"
  { cat "$here/rollout-host.py"; printf '\nmain(json.loads(%s))\n' "$(python3 -I -c 'import sys; print(repr(sys.argv[1]))' "$request")"; } | on "$host" sudo -n python3 -I -
}
snapshot() {
  local s="$1" host objects out
  for host in $(manifest "$s" | cut -f1 | sort -u); do
    if query "$s" prior objects "$host" >/dev/null 2>&1; then continue; fi
    objects="$(manifest "$s" | python3 -I -c 'import json, sys
h = sys.argv[1]
print(json.dumps([[k, p] for line in sys.stdin for hh, k, p in [line.rstrip("\n").split("\t")] if hh == h]))' "$host")"
    out="$(host_py "$host" "{\"mode\":\"snapshot\",\"rollout\":\"$id\",\"step\":\"$s\",\"objects\":$objects}")" || refuse "could not read the prior state on the $host host; nothing written"
    out="$(python3 -I -c 'import json, sys
v = json.loads(sys.argv[1])
want = json.loads(sys.argv[2])
if not isinstance(v, list) or [[o.get("kind"), o.get("path")] for o in v] != want:
    sys.exit("the host answered for other objects than the step names")
print(json.dumps(v, sort_keys=True, separators=(",", ":")))' "$out" "$objects")" || refuse "the $host host's prior state is not the step's objects"
    note "$s" prior ",\"host\":\"$host\",\"objects\":$out"
  done
  note "$s" intent ",\"makes\":$(manifest "$s" | python3 -I -c 'import json, sys; print(json.dumps([l.rstrip("\n").split("\t") for l in sys.stdin]))')"
}
host_rollback() {
  local s="$1" host="$2" prior out rc=0
  if ! prior="$(query "$s" prior objects "$host" 2>/dev/null)"; then echo "  $s: no prior state journaled on the $host host; it wrote nothing there"; return 0; fi
  if ! grep -qF "\"step\":\"$s\",\"event\":\"end\"" "$record"; then echo "  $s began and has no end line: a crash mid-write; every object it may touch is journaled, so each goes back to its prior state"; fi
  out="$(host_py "$host" "{\"mode\":\"rollback\",\"prior\":$prior}")" || rc=$?
  python3 -I -c 'import json, sys
v = json.loads(sys.argv[1] or "{}")
for d in v.get("done", []):
    print("  " + d)
for u in v.get("unclear", []):
    print("  stopped for the operator: " + u, file=sys.stderr)' "$out" || true
  [ "$rc" = 0 ] || refuse "the $host host is not back to its state before $s"
}

spki_of_csr() { openssl req -in "$1" -noout -pubkey | openssl pkey -pubin -outform DER | sha256sum | cut -d' ' -f1; }
host_key() {
  local host="$1" key="$2" cn="$3" owner="$4" known
  known="$(values W5 key key_sha256 | paste -sd' ' -)"
  on "$host" sudo -n bash -s <<HOST
set -euo pipefail
umask 077
key='$key'
install -d -m 0755 "\$(dirname "\$key")"
if [ ! -f "\$key" ] || ! grep -qwF -- "\$(sha256sum "\$key" | cut -d' ' -f1)" <<<'${known:-none}'; then
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "\$key.new" 2>/dev/null
  chown $owner "\$key.new"
  chmod 0400 "\$key.new"
  mv -f "\$key.new" "\$key"
fi
echo "key_sha256 \$(sha256sum "\$key" | cut -d' ' -f1)"
openssl req -new -key "\$key" -subj '/CN=$cn'
HOST
}
leaf() {
  local host="$1" role="$2" key="$3" cn="$4" owner="$5" out="$6" work answer digest issued spki
  work="$(mktemp -d)"
  answer="$(host_key "$host" "$key" "$cn" "$owner")" || { rm -rf "$work"; refuse "could not make the $role key on the $host host"; }
  digest="$(sed -n 's/^key_sha256 \([0-9a-f]\{64\}\)$/\1/p' <<<"$answer")"
  [ -n "$digest" ] || { rm -rf "$work"; refuse "the $host host gave no key digest"; }
  note W5 key ",\"host\":\"$host\",\"path\":\"$key\",\"key_sha256\":\"$digest\""
  sed -n '/^-----BEGIN CERTIFICATE REQUEST-----$/,/^-----END CERTIFICATE REQUEST-----$/p' <<<"$answer" > "$work/csr"
  spki="$(spki_of_csr "$work/csr")"
  issued="$config/pilot-cert-ca/issued/$role-$spki.pem"
  if [ -f "$issued" ]; then cp "$issued" "$work/leaf.pem"; else bash "$here/cert-ca.sh" sign "$role" "$work/csr" "$work/leaf.pem" >/dev/null; fi
  on "$host" sudo -n install -m 0444 -o root -g root /dev/stdin "$out" < "$work/leaf.pem"
  note W5 leaf ",\"host\":\"$host\",\"role\":\"$role\",\"spki_sha256\":\"$spki\""
  rm -rf "$work"
}
ca_to() {
  local host="$1" role="$2" out="$3" work
  work="$(mktemp -d)"
  bash "$here/cert-ca.sh" ca "$role" "$work/ca.pem" >/dev/null
  on "$host" sudo -n install -m 0444 -o root -g root /dev/stdin "$out" < "$work/ca.pem"
  rm -rf "$work"
}

w4() {
  local commit="$1" disks states
  disks="$(on cert sudo -n ls -l /dev/disk/by-id)" || refuse "could not read /dev/disk/by-id on the instance"
  note W4 disks ",\"by_id\":\"$(printf '%s' "$disks" | base64 -w0)\""
  bash "$here/play.sh" "$commit"
  states="$(on cert sudo -n systemctl is-active bitcoind-testnet4.service fbx-node-measure-testnet4.timer | paste -sd' ' -)" || true
  [ "$states" = "active active" ] || refuse "after the node play bitcoind-testnet4 and its timer are '$states', not active"
  pass "the node play ran; the node and its timer are active; /dev/disk/by-id journaled"
}
w5() {
  local operator_key="$config/pilot-cert-operator.key" operator_pem="$config/pilot-cert-operator.pem" work spki mode owner h k
  if [ ! -d "$config/pilot-cert-ca" ]; then
    bash "$here/cert-ca.sh" init >/dev/null
    note W5 ca ",\"made\":true"
  fi
  leaf cert custody "$tls/client.key" fbx-pilot-cert-custody root:root "$tls/client.pem"
  ca_to cert server "$tls/server-ca.pem"
  owner="$(on exchange sudo -n stat -c %U:%G /opt/fbx/state/secrets)" || refuse "the exchange host has no /opt/fbx/state/secrets (plan 1x's play makes it)"
  leaf exchange server "$xtls/internal.key" fbx-pilot-cert-server "$owner" "$xtls/internal.pem"
  ca_to exchange custody "$xtls/custody-ca.pem"
  ca_to exchange operator "$xtls/operator-ca.pem"
  if [ -e "$operator_key" ] || [ -e "$operator_pem" ]; then
    grep -qF "\"step\":\"W5\",\"event\":\"operator\"" "$record" || refuse "$operator_key or $operator_pem exists and this rollout did not make it; move it away or use its own rollout"
  fi
  if [ ! -s "$operator_pem" ]; then
    work="$(mktemp -d)"
    note W5 operator ",\"key\":\"$operator_key\",\"pem\":\"$operator_pem\""
    rm -f "$operator_key"
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$operator_key" 2>/dev/null
    chmod 0400 "$operator_key"
    openssl req -new -key "$operator_key" -subj /CN=fbx-pilot-cert-operator -out "$work/csr"
    bash "$here/cert-ca.sh" sign operator "$work/csr" "$operator_pem" >/dev/null
    rm -rf "$work"
  fi
  spki="$(openssl x509 -in "$operator_pem" -noout -pubkey | openssl pkey -pubin -outform DER | sha256sum | cut -d' ' -f1)"
  grep -qF "\"role\":\"operator\",\"spki_sha256\":\"$spki\"" "$record" || note W5 leaf ",\"host\":\"local\",\"role\":\"operator\",\"spki_sha256\":\"$spki\""
  for mode in "cert $tls/client.key" "exchange $xtls/internal.key"; do
    read -r h k <<<"$mode"
    [ "$(on "$h" sudo -n stat -c %a "$k")" = 400 ] || refuse "$k on the $h host is not 0400"
  done
  pass "three leaves signed by their own CAs; each key 0400 on its host; SPKI digests journaled"
}
w6() {
  local commit="$1" custody operator work code launch
  custody="$(query W5 leaf spki_sha256 cert)" || refuse "W5 journaled no custody leaf"
  operator="$(query W5 leaf spki_sha256 local)" || refuse "W5 journaled no operator leaf"
  FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE=certification bash "$root/deploy/aws/pilot-play.sh" "$commit" "custody_leaf_keys=$custody" "operator_leaf_keys=$operator"
  work="$(mktemp -d)"
  code="$(on cert sudo -n curl -sS -o /dev/stdout -w '\n%{http_code}' --cert "$tls/client.pem" --key "$tls/client.key" --cacert "$tls/server-ca.pem" \
    "https://$server_ip:9443/internal/v1/journal")" || { rm -rf "$work"; refuse "the custody listener did not answer the custody leaf"; }
  [ "$(tail -n 1 <<<"$code")" = 200 ] || { rm -rf "$work"; refuse "GET /internal/v1/journal with the custody leaf gave $(tail -n 1 <<<"$code"), not 200"; }
  launch="$(sed '$d' <<<"$code" | python3 -I -c 'import json, re, sys
v = json.load(sys.stdin).get("launch")
if not isinstance(v, str) or not re.fullmatch("[0-9a-f]{64}", v):
    sys.exit(1)
print(v)')" || { rm -rf "$work"; refuse "the journal answer holds no launch hash"; }
  bash "$here/cert-ca.sh" inventory "$work/inventory.json" >/dev/null
  mkdir -p "$here/evidence"
  python3 -I -c 'import json, sys
v = json.load(open(sys.argv[1]))
v["launch"] = [sys.argv[2]]
v.setdefault("descriptor_checksums", [])
json.dump(v, open(sys.argv[3], "w"), indent=2, sort_keys=True)
open(sys.argv[3], "a").write("\n")' "$work/inventory.json" "$launch" "$here/evidence/cert-artifacts.json"
  rm -rf "$work"
  note W6 inventory ",\"launch\":\"$launch\""
  pass "the custody leaf reaches GET /internal/v1/journal (200); evidence/cert-artifacts.json holds the SPKI digests and the launch hash"
}
w7() {
  local recipient backup="$config/pilot-cert-backup/descriptors.age" region host_sha
  recipient="$(cat "$config/pilot-cert-age.pub")" || refuse "the age recipient $config/pilot-cert-age.pub is missing (age-keygen -y of the operator's identity)"
  region="$(tfout region)"
  on cert sudo -n /usr/local/lib/fbx/testnet4-wallet.sh create "$host_aws" "$region" "$parameter" "$recipient"
  mkdir -p "$here/evidence" "$config/pilot-cert-backup"
  on cert sudo -n cat /srv/bitcoin-testnet4/fbx-wallet-evidence.json > "$here/evidence/testnet4-wallet.json"
  on cert sudo -n cat /srv/bitcoin-testnet4/backup/descriptors.age > "$backup.part"
  host_sha="$(on cert sudo -n sha256sum /srv/bitcoin-testnet4/backup/descriptors.age | cut -d' ' -f1)"
  [ "$(sha256sum "$backup.part" | cut -d' ' -f1)" = "$host_sha" ] || refuse "the fetched backup's SHA-256 is not the instance's"
  mv -f "$backup.part" "$backup"
  python3 -I -c 'import json, sys
e = json.load(open(sys.argv[1]))
v = json.load(open(sys.argv[2]))
v["descriptor_checksums"] = e["descriptor_checksums"]
json.dump(v, open(sys.argv[2], "w"), indent=2, sort_keys=True)
open(sys.argv[2], "a").write("\n")' "$here/evidence/testnet4-wallet.json" "$here/evidence/cert-artifacts.json"
  note W7 fetched ",\"backup_sha256\":\"$host_sha\",\"evidence_sha256\":\"$(sha256sum "$here/evidence/testnet4-wallet.json" | cut -d' ' -f1)\""
  pass "stages 0-4 done; the evidence and the backup fetched; the wallet's checksums in the inventory"
}
w8() {
  bash "$here/testnet4-wallet.sh" restore "$config/pilot-cert-backup/descriptors.age" "$config/pilot-cert-age.key" "$here/evidence/testnet4-wallet.json" "$here/evidence/testnet4-restore.json"
  pass "the restore drill wrote evidence/testnet4-restore.json"
}
w9() {
  local height
  height="$(python3 -I -c 'import json, sys; print(int(json.load(open(sys.argv[1]))["birth_height"]))' "$here/evidence/testnet4-wallet.json")" || refuse "evidence/testnet4-wallet.json holds no birth height"
  grep -qx "wallet_birth_height = $height" "$config/pilot-cert.tfvars" || refuse "$config/pilot-cert.tfvars does not set wallet_birth_height = $height; write it, then rerun"
  bash "$here/tf.sh" plan
  bash "$here/tf.sh" apply
  pass "the prune alarm applied with the birth height $height"
}
w10() {
  local commit="$1" digest="$2" states
  bash "$here/play.sh" "$commit" custody "$digest"
  states="$(on cert sudo -n systemctl is-active fbx-custody.service fbx-custody-health.timer fbx-custody-passphrase.timer | paste -sd' ' -)" || true
  [ "$states" = "active active active" ] || refuse "after the custody play fbx-custody and its timers are '$states', not active"
  pass "the custody play ran; fbx-custody and its two timers are active"
}

run() {
  local fn="$1" rc=0 extra=""
  shift
  case "$step" in
    W4 | W6) extra=",\"commit\":\"$1\"" ;;
    W10) extra=",\"commit\":\"$1\",\"digest\":\"$2\"" ;;
  esac
  note "$step" begin "$extra"
  set +e
  (
    set -e
    if [ -n "$(manifest "$step")" ]; then snapshot "$step"; fi
    "$fn" "$@"
  )
  rc=$?
  set -e
  note "$step" end ",\"exit\":$rc"
  exit "$rc"
}

r10() { host_rollback W10 cert; pass "fbx-custody, its timers and files are as journaled before W10"; }
r7() {
  if ! began W7 && ! began W8; then pass "W7 and W8 never began; no wallet"; return; fi
  echo "  kept: the wallet fbx-pilot-testnet4, its data volume, /srv/bitcoin-testnet4/backup, $config/pilot-cert-backup and deploy/pilot-cert/evidence/testnet4-*.json; never deleted by a script"
  pass "the wallet and its backups are kept and reported"
}
r6() {
  host_rollback W6 exchange
  if [ -e "$here/evidence/cert-artifacts.json" ]; then echo "  kept: deploy/pilot-cert/evidence/cert-artifacts.json (the inventory C.8 reads)"; fi
  pass "the exchange's custody overlay and its files are as journaled before W6"
}
r5() {
  local key pem rc=0
  host_rollback W5 cert || rc=1
  host_rollback W5 exchange || rc=1
  if grep -qF '"step":"W5","event":"operator"' "$record"; then
    key="$(query W5 operator key)"
    pem="$(query W5 operator pem)"
    rm -f "$key" "$pem"
    echo "  removed $key and $pem, the operator leaf W5 made"
  fi
  if grep -qF '"step":"W5","event":"ca"' "$record"; then echo "  kept: $config/pilot-cert-ca, the CAs W5 made (plan: the CA directory stays on the build machine)"; fi
  [ "$rc" = 0 ] || return 1
  pass "every key and certificate file W5 made is gone and every one it changed is restored"
}
r4() {
  host_rollback W4 cert
  if began W4; then echo "  kept: the data volume's content, Bitcoin Core in /usr/local/bin, the AWS CLI in /usr/local/lib/fbx/aws-cli, the CloudWatch agent and age packages, the node's user and directories"; fi
  pass "the node's units and files are as journaled before W4"
}
rollback() {
  local r rc failed=0
  for r in R10 R7 R6 R5 R4; do
    step="$r"
    set +e
    ( set -e; "${r,,}" )
    rc=$?
    set -e
    note "$r" rollback ",\"exit\":$rc"
    [ "$rc" = 0 ] || failed=1
  done
  echo "R3, R2 and R1 (the image tag, the parameter, Terraform) are not this script's; plan 1zb section 7 runs them by hand until slice 7"
  exit "$failed"
}

case "$step" in
  W4) run w4 "$@" ;;
  W5) run w5 ;;
  W6) run w6 "$@" ;;
  W7) run w7 ;;
  W8) run w8 ;;
  W9) run w9 ;;
  W10) run w10 "$@" ;;
  rollback) rollback ;;
esac

#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash python3 openssl sha256sum ssh date grep sed cut; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/recovery/new-host.sh <recovery id> <deployed commit> certification|production [<custody client cert> <operator 1 cert> <operator 2 cert>]"
id="${1:?$usage}"
commit="${2:?$usage}"
phase="${3:?$usage}"
shift 3
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the recovery id is lower-case letters, digits and dashes, at most 40" >&2; exit 2; }
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || { echo "the deployed commit is 40 hex characters" >&2; exit 2; }
case "$phase" in certification) want_profile=fbx-pilot-cert-writer ;; production) want_profile=fbx-pilot-writer ;; *) echo "$usage" >&2; exit 2 ;; esac
[ "$#" = 0 ] || [ "$#" = 3 ] || { echo "$usage" >&2; exit 2; }
pilot_account=688090942172
region=us-east-1
domain=pilot.fbatchex.com
here="$(cd "$(dirname "$0")" && pwd -P)"
aws_dir="$here/../aws"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
record="$config/recovery-$id.jsonl"
evidence="$config/recovery-$id"
began=0
note() { printf '{"recovery":"%s","step":"R2","event":"%s","time":"%s"%s}\n' "$id" "$1" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${2:-}" >> "$record"; }
has() { grep -qF "\"step\":\"R2\",\"event\":\"$1\"" "$record"; }
field() { grep -F "\"step\":\"$1\",\"event\":\"$2\"" "$record" | tail -1 | sed -nE "s/.*\"$3\":\"([^\"]*)\".*/\1/p"; }
refuse() {
  echo "FAIL R2: $*" >&2
  if [ "$began" = 1 ]; then note stop ",\"why\":$(python3 -I -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$*")"; fi
  exit 1
}
tf() { bash "$aws_dir/pilot-tf.sh" "$@"; }
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || refuse "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot"
if [ ! -f "$record" ] || ! grep -qF '"step":"R1","event":"pass"' "$record"; then refuse "recovery $id has no passed R1: fence the old host first (deploy/recovery/fence.sh)"; fi
! has pass || refuse "recovery $id made its new host at $(field R2 pass time) ($(field R2 pass new_instance))"
old="$(field R1 pass old_instance)"
image="$(field R1 pass image_id)"
profile="$(field R1 pass profile)"
volume="$(field R1 pass volume)"
disaster="$(field R1 pass disaster)"
[ "$profile" = "$want_profile" ] || refuse "the old host ran with the instance profile $profile, not $phase's $want_profile"
custody_keys=""
operator_keys=""
if [ "$#" = 3 ]; then
  spki() { openssl x509 -in "$1" -pubkey -noout | openssl pkey -pubin -outform DER | sha256sum | cut -d' ' -f1; }
  custody_keys="$(spki "$1")" || refuse "the custody client certificate $1 cannot be read"
  op1="$(spki "$2")" || refuse "the operator certificate $2 cannot be read"
  op2="$(spki "$3")" || refuse "the operator certificate $3 cannot be read"
  [ "$op1" != "$op2" ] || refuse "both operator certificates hold one key ($op1): the operator listener takes two operators"
  [ "$custody_keys" != "$op1" ] && [ "$custody_keys" != "$op2" ] || refuse "the custody client certificate holds an operator's key"
  operator_keys="$op1,$op2"
elif [ "$phase" = production ]; then
  refuse "a production journal has rails: give the custody client certificate and both operator certificates for the custody overlay"
fi
mkdir -p "$evidence"
began=1
note begin ",\"commit\":\"$commit\",\"phase\":\"$phase\",\"custody_leaf_keys\":\"$custody_keys\",\"operator_leaf_keys\":\"$operator_keys\""
if [ "$disaster" = D2 ] && ! has snapshot; then
  snapshot="$(aws ec2 create-snapshot --region "$region" --volume-id "$volume" --description "recovery evidence $old" --query SnapshotId --output text)" \
    || refuse "the evidence snapshot of $volume failed"
  aws ec2 wait snapshot-completed --region "$region" --snapshot-ids "$snapshot" || refuse "the evidence snapshot $snapshot did not complete"
  note snapshot ",\"volume\":\"$volume\",\"snapshot\":\"$snapshot\""
fi
if ! has applied; then
  if ! has removed; then
    tf state show -no-color aws_instance.exchange > "$evidence/R2-state.txt" \
      || refuse "Terraform's state holds no aws_instance.exchange and this recovery did not remove it"
    in_state="$(sed -nE 's/^ *id *= *"([^"]+)"$/\1/p' "$evidence/R2-state.txt")"
    [ "$in_state" = "$old" ] || refuse "Terraform's aws_instance.exchange is '$in_state', not the fenced $old; nothing was changed"
    tf state rm aws_instance.exchange > "$evidence/R2-state-rm.txt" || refuse "terraform state rm aws_instance.exchange failed"
    note removed ",\"old_instance\":\"$old\""
  fi
  tf plan -var "exchange_ami=$image" > "$evidence/R2-plan.txt" || refuse "terraform plan failed: $(tail -5 "$evidence/R2-plan.txt")"
  tf show -json > "$evidence/R2-plan.json" || refuse "terraform show -json failed"
  verdict="$(python3 -I - "$evidence/R2-plan.json" "$image" "$profile" <<'PY'
import json, sys
plan = json.load(open(sys.argv[1]))
image, profile = sys.argv[2], sys.argv[3]
want = {"aws_instance.exchange": ["create"], "aws_eip.exchange": ["update"]}
changes = {c["address"]: c for c in plan.get("resource_changes", []) if c["change"]["actions"] not in (["no-op"], ["read"])}
problems = [f"{a} {c['change']['actions']}" for a, c in sorted(changes.items()) if want.get(a) != c["change"]["actions"]]
problems += [f"{a} is not planned" for a in sorted(want) if a not in changes]
instance = changes.get("aws_instance.exchange", {}).get("change", {})
after = instance.get("after") or {}
if instance and (after.get("ami") != image or after.get("iam_instance_profile") != profile or (after.get("tags") or {}).get("Name") != "fbx-pilot-exchange"):
    problems.append(f"the new instance is not the old one's AMI {image}, profile {profile} and name: {after}")
eip = changes.get("aws_eip.exchange", {}).get("change", {})
if eip:
    before, after, unknown = eip.get("before") or {}, eip.get("after") or {}, eip.get("after_unknown") or {}
    for key in ("public_ip", "allocation_id"):
        if not before.get(key) or before.get(key) != after.get(key) or unknown.get(key):
            problems.append(f"aws_eip.exchange's {key} would change: {before.get(key)} to {'(known after apply)' if unknown.get(key) else after.get(key)}")
print("ok" if not problems else "; ".join(problems))
PY
)" || refuse "the plan could not be read"
  [ "$verdict" = ok ] || refuse "the plan is not exactly aws_instance.exchange created and aws_eip.exchange updated with its address kept: $verdict. Nothing was applied; the old instance is out of the state (terraform import aws_instance.exchange $old puts it back)"
  note planned ",\"plan_sha256\":\"$(sha256sum "$evidence/R2-plan.json" | cut -d' ' -f1)\""
  tf apply > "$evidence/R2-apply.txt" || refuse "terraform apply failed: $(tail -5 "$evidence/R2-apply.txt")"
  new="$(tf output -raw exchange_instance_id)"
  [[ "$new" =~ ^i-[0-9a-f]{8,17}$ ]] && [ "$new" != "$old" ] || refuse "the apply left exchange_instance_id '$new', not a new instance"
  note applied ",\"new_instance\":\"$new\""
fi
new="$(field R2 applied new_instance)"
ip="$(tf output -raw exchange_public_ip)"
bash "$aws_dir/host-key.sh" "$ip" "$new" "$config/pilot-exchange-known_hosts" "$region" || refuse "host-key.sh could not pin the new host's key"
FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE="$phase" bash "$aws_dir/pilot-play.sh" "$commit" stack_running=false > "$evidence/R2-play.txt" 2>&1 \
  || refuse "the play failed: $(tail -5 "$evidence/R2-play.txt")"
if [ -n "$operator_keys" ]; then
  FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE="$phase" bash "$aws_dir/pilot-play.sh" "$commit" stack_running=false overlay=custody \
    custody_leaf_keys="$custody_keys" operator_leaf_keys="$operator_keys" > "$evidence/R2-play-custody.txt" 2>&1 \
    || refuse "the custody overlay play failed: $(tail -5 "$evidence/R2-play-custody.txt")"
fi
ssh -o UserKnownHostsFile="$config/pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -o IdentitiesOnly=yes \
  -o ConnectTimeout=30 -i "$config/try-host-ssh" "admin@$ip" sudo -n bash -s > "$evidence/R2-host.txt" <<'HOST' || refuse "the new host's checks did not run: $(tail -5 "$evidence/R2-host.txt")"
set -eu
if [ -e /opt/fbx/state/secrets ]; then
  aside=/opt/fbx/state/secrets.fresh
  [ ! -e "$aside" ] || aside="/opt/fbx/state/secrets.fresh.$(date -u +%Y%m%dT%H%M%SZ)"
  if [ -e "$aside" ]; then echo "$aside exists; nothing was moved" >&2; exit 1; fi
  echo "secrets $(ls -A /opt/fbx/state/secrets | tr '\n' ' ')"
  mv /opt/fbx/state/secrets "$aside"
  echo "moved /opt/fbx/state/secrets $aside"
fi
echo "unit $(systemctl is-enabled fbx-pilot || true)"
echo "volume $(docker volume ls -q --filter name=fbx_postgres | tr '\n' ' ')"
echo "dropin $(grep -c compose.pilot-custody.yaml /etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf 2>/dev/null || true)"
grep -E '^FBX_(CUSTODY|OPERATOR)_LEAF_KEYS=' /opt/fbx/custody.env 2>/dev/null || true
HOST
problems="$(python3 -I - "$evidence/R2-host.txt" "$custody_keys" "$operator_keys" <<'PY'
import sys
lines = open(sys.argv[1]).read().splitlines()
said = {l.split(" ", 1)[0]: (l.split(" ", 1) + [""])[1].strip() for l in lines if " " in l or l in ("volume", "dropin")}
leaf = dict(l.split("=", 1) for l in lines if l.startswith("FBX_"))
problems = []
if said.get("unit") != "disabled":
    problems.append(f"the unit is {said.get('unit')!r}, not disabled")
if said.get("volume"):
    problems.append(f"the volume {said['volume']} exists")
if sys.argv[3]:
    if said.get("dropin") != "2":
        problems.append(f"the custody drop-in names compose.pilot-custody.yaml {said.get('dropin')!r} times, not 2")
    if leaf.get("FBX_CUSTODY_LEAF_KEYS") != sys.argv[2] or leaf.get("FBX_OPERATOR_LEAF_KEYS") != sys.argv[3]:
        problems.append(f"custody.env holds {leaf}, not the lists given")
print("; ".join(problems))
PY
)"
[ -z "$problems" ] || refuse "the new host is not ready for R3: $problems"
note pass ",\"old_instance\":\"$old\",\"new_instance\":\"$new\",\"ip\":\"$ip\""
echo "PASS R2: $new replaces $old (kept stopped and fenced, outside Terraform) at $ip; the stack is stopped and the fresh secrets are in /opt/fbx/state/secrets.fresh"
echo "next R3 on the new host with $(field R1 pass seal)"

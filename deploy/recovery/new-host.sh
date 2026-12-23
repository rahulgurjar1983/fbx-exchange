#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash python3 openssl sha256sum ssh git tar date grep sed cut mv; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/recovery/new-host.sh <recovery id> <deployed commit> certification|production [--ami <ami>] [--no-owners-list <signature> <signature>] [<custody client cert> <operator 1 cert> <operator 2 cert>] | <recovery id> waive-owners --steps <the host's steps.jsonl> <signature> <signature>"
id="${1:?$usage}"
commit="${2:?$usage}"
mode="new-host"
if [ "$commit" = waive-owners ]; then
  mode=waive-owners
  [ "$#" = 6 ] && [ "$3" = --steps ] || { echo "$usage" >&2; exit 2; }
  waive_steps="$4"
  waive_sigs=("$5" "$6")
  set -- "$id" waive-owners production
fi
phase="${3:?$usage}"
shift 3
ami_given=""
waiver_sigs=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --ami) ami_given="${2:?$usage}"; shift 2 ;;
    --no-owners-list) waiver_sigs=("${2:?$usage}" "${3:?$usage}"); shift 3 ;;
    --*) echo "$usage" >&2; exit 2 ;;
    *) break ;;
  esac
done
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the recovery id is lower-case letters, digits and dashes, at most 40" >&2; exit 2; }
[ "$mode" = waive-owners ] || [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || { echo "the deployed commit is 40 hex characters" >&2; exit 2; }
[ -z "$ami_given" ] || [[ "$ami_given" =~ ^ami-[0-9a-f]{8,17}$ ]] || { echo "--ami takes an AMI id" >&2; exit 2; }
case "$phase" in certification) want_profile=fbx-pilot-cert-writer ;; production) want_profile=fbx-pilot-writer ;; *) echo "$usage" >&2; exit 2 ;; esac
[ "$#" = 0 ] || [ "$#" = 3 ] || { echo "$usage" >&2; exit 2; }
pilot_account=688090942172
region=us-east-1
domain=pilot.fbatchex.com
here="$(cd "$(dirname "$0")" && pwd -P)"
repo="$(cd "$here/../.." && pwd -P)"
aws_dir="$here/../aws"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
record="$config/recovery-$id.jsonl"
evidence="$config/recovery-$id"
known="$config/pilot-exchange-known_hosts"
bucket="fbx-pilot-database-backup-$pilot_account-us-west-2-an"
began=0
json() { python3 -I -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$1"; }
mirror() {
  local stage rc=0
  stage="$(mktemp -d)"
  python3 -I - "$evidence" "$stage" <<'PY'
import shutil, sys
from pathlib import Path
src, dst = Path(sys.argv[1]), Path(sys.argv[2])
for f in src.rglob("*"):
    if f.is_file() and not f.name.startswith(("R2-plan", "R2-apply")):
        (dst / f.relative_to(src)).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(f, dst / f.relative_to(src))
PY
  aws s3 cp --recursive --only-show-errors --checksum-algorithm SHA256 --region us-west-2 "$stage" "s3://$bucket/recoveries/$id/recovery-$id" > "$config/.recovery-$id.copy.err" 2>&1 \
    && aws s3 cp --only-show-errors --checksum-algorithm SHA256 --region us-west-2 "$record" "s3://$bucket/recoveries/$id/recovery-$id.jsonl" >> "$config/.recovery-$id.copy.err" 2>&1 || rc=$?
  rm -rf "$stage"
  return "$rc"
}
note() {
  printf '{"recovery":"%s","step":"R2","event":"%s","time":"%s"%s}\n' "$id" "$1" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${2:-}" >> "$record"
  if [ "$1" != stop ] && ! mirror; then refuse "the record could not be copied to s3://$bucket/recoveries/$id/ after '$1': $(tail -1 "$config/.recovery-$id.copy.err"); copy it, then run this again"; fi
  [ "$1" != stop ] || mirror || echo "the record could not be copied after the stop: $(tail -1 "$config/.recovery-$id.copy.err")" >&2
}
copy_confirmed() {
  local got
  mirror || refuse "the record could not be copied to s3://$bucket/recoveries/$id/: $(tail -1 "$config/.recovery-$id.copy.err"); R2 starts only with the record's copy in place"
  got="$(mktemp -d)"
  aws s3 cp --recursive --only-show-errors --region us-west-2 "s3://$bucket/recoveries/$id" "$got" > "$config/.recovery-$id.copy.err" 2>&1 \
    || { rm -rf "$got"; refuse "the record's copy at s3://$bucket/recoveries/$id/ could not be read back: $(tail -1 "$config/.recovery-$id.copy.err")"; }
  python3 -I - "$record" "$evidence" "$got" "$id" <<'PY' || { rm -rf "$got"; refuse "the record's copy at s3://$bucket/recoveries/$id/ is not equal to this record by digest; R2 starts only with an equal copy"; }
import hashlib, sys
from pathlib import Path
record, evidence, got, rid = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4]
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest() if p.is_file() else None
pairs = [(record, got / f"recovery-{rid}.jsonl")] + [(p, got / f"recovery-{rid}" / p.relative_to(evidence)) for p in evidence.rglob("*")
                                                    if p.is_file() and not p.name.startswith(("R2-plan", "R2-apply"))]
sys.exit(0 if all(digest(a) == digest(b) for a, b in pairs) else 1)
PY
  rm -rf "$got"
}
has() { grep -qF "\"step\":\"R2\",\"event\":\"$1\"" "$record"; }
field() { python3 -I -c 'import json, sys; r = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]; m = [l for l in r if l.get("step") == sys.argv[2] and l.get("event") == sys.argv[3]]; print(m[-1].get(sys.argv[4], "") if m else "")' "$record" "$1" "$2" "$3"; }
refuse() {
  echo "FAIL R2: $*" >&2
  if [ "$began" = 1 ]; then note stop ",\"why\":$(json "$*")"; fi
  exit 1
}
tf() { bash "$aws_dir/pilot-tf.sh" "$@"; }
checkout() {
  [ "$(git -C "$repo" rev-parse HEAD)" = "$(git -C "$repo" rev-parse --verify "$commit^{commit}" 2>/dev/null)" ] || refuse "the checkout is at $(git -C "$repo" rev-parse HEAD), not $commit: Terraform and the plays must be that commit's"
  [ -z "$(git -C "$repo" status --porcelain)" ] || refuse "the checkout has changes; Terraform and the plays must be $commit's, clean"
  git -C "$repo" merge-base --is-ancestor "$commit" origin/main 2>/dev/null || refuse "$commit is not on origin/main: a recovery deploys a reviewed, merged commit"
}
server_fence() {
  mkdir -p "$evidence"
  local r rc
  for r in fbx-pilot-cert-writer fbx-pilot-writer; do
    rc=0
    aws iam get-role-policy --role-name "$r" --policy-name recovery-fence --output json > "$evidence/R2-$r-fence.json" 2> "$evidence/R2-$r-fence.err" || rc=$?
    if [ "$rc" != 0 ]; then
      grep -qF NoSuchEntity "$evidence/R2-$r-fence.err" || refuse "the fence policy of $r could not be read: $(cat "$evidence/R2-$r-fence.err")"
      echo '{"PolicyDocument":{"Statement":[]}}' > "$evidence/R2-$r-fence.json"
    fi
  done
  python3 -I - "$id" "$evidence/R2-fbx-pilot-cert-writer-fence.json" "$evidence/R2-fbx-pilot-writer-fence.json" <<'PY'
import json, sys
mark = "R" + sys.argv[1].encode().hex()
states = []
for f in sys.argv[2:]:
    sids = {s.get("Sid") for s in json.load(open(f))["PolicyDocument"].get("Statement", [])}
    if mark + "SessionsCompromised" in sids:
        states.append("compromised")
    elif mark + "Sessions" in sids and mark + "Instance" in sids:
        states.append("fenced")
    elif sids & {mark + "Sessions", mark + "SessionsCompromised", mark + "Instance"}:
        states.append("partial")
    else:
        states.append("absent")
print("compromised" if "compromised" in states else states[0] if len(set(states)) == 1 else "partial")
PY
}
ssh_host() {
  ssh -o UserKnownHostsFile="$known" -o StrictHostKeyChecking=yes -o BatchMode=yes -o IdentitiesOnly=yes \
    -o ConnectTimeout=30 -i "$config/try-host-ssh" "admin@$(tf output -raw exchange_public_ip)" "$@"
}
host_record_copy() {
  tar -C "$evidence/host" -cf - . | ssh_host sudo -n sh -c "'umask 077 && mkdir -p /opt/fbx/recovery/$id && tar -C /opt/fbx/recovery/$id -xf - && find /opt/fbx/recovery/$id -type f \\( -name r2.json -o -path \"*/owners/*\" \\) -exec sha256sum {} +'" \
    > "$evidence/R2-host-record.txt" || refuse "the record could not be copied to the new host"
  python3 -I - "$evidence/host" "$evidence/R2-host-record.txt" "$id" <<'PY' || refuse "the record on the new host is not the one sent: $(cat "$evidence/R2-host-record.txt")"
import hashlib, sys
from pathlib import Path
local, remote, rid = Path(sys.argv[1]), open(sys.argv[2]).read().splitlines(), sys.argv[3]
want = {f"/opt/fbx/recovery/{rid}/{p.relative_to(local)}": hashlib.sha256(p.read_bytes()).hexdigest() for p in local.rglob("*") if p.is_file()}
got = {l.split(None, 1)[1].strip(): l.split(None, 1)[0] for l in remote if l.strip()}
sys.exit(0 if all(got.get(k) == v for k, v in want.items()) else 1)
PY
}
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || refuse "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot"
if [ ! -f "$record" ] || ! grep -qF '"step":"R1","event":"pass"' "$record"; then
  [ "$(server_fence)" = absent ] || refuse "recovery-fence holds recovery $id's statements and this machine has no record of its R1: this recovery was started elsewhere. Its record is copied at s3://$bucket/recoveries/$id/: fetch it with 'aws s3 cp --recursive --region us-west-2 s3://$bucket/recoveries/$id/ $config/' and run this again (the copy holds no plan files; R2 makes a fresh plan), or stop (a record lost with no copy: runbook R1)"
  refuse "recovery $id has no passed R1: fence the old host first (deploy/recovery/fence.sh)"
fi
copy_confirmed
if [ "$mode" = waive-owners ]; then
  has pass || refuse "waive-owners follows a passed R2; recovery $id has none"
  bash "$here/verify-approvals.sh" "$id" no-owners-list --steps "$waive_steps" "${waive_sigs[@]}" > "$evidence/R2-waive-owners.txt" 2>&1 \
    || refuse "the no-owners-list approvals do not verify: $(tail -2 "$evidence/R2-waive-owners.txt")"
  waiver_statement="$(sed -nE 's/^PASS: (fbx-recovery-approval-1 .*)$/\1/p' "$evidence/R2-waive-owners.txt")"
  waiver_principals="$(sed -nE 's/^PASS: approved by ([^ ]+) \(.*\) and ([^ ]+) \(.*\)$/\1 \2/p' "$evidence/R2-waive-owners.txt")"
  [ -n "$waiver_statement" ] && [ -n "$waiver_principals" ] || refuse "verify-approvals.sh did not name the statement and its approvers"
  python3 -I - "$evidence/host/r2.json" "$waiver_statement" "$waiver_principals" <<'PY' || refuse "the host record could not be updated"
import json, sys
path, statement, principals = sys.argv[1:4]
record = json.load(open(path))
record["owners_waiver"] = {"statement": statement, "principals": principals.split()}
open(path, "w").write(json.dumps(record, sort_keys=True, indent=1) + "\n")
PY
  cp "${waive_sigs[0]}" "$evidence/R2-waive-1.sig"
  cp "${waive_sigs[1]}" "$evidence/R2-waive-2.sig"
  host_record_copy
  note waived ",\"statement\":$(json "$waiver_statement")"
  echo "PASS: the owners waiver is in /opt/fbx/recovery/$id/r2.json; run recover.sh $id retry R8.prove_owners '<what was done>'"
  exit 0
fi
! has pass || refuse "recovery $id made its new host at $(field R2 pass time) ($(field R2 pass new_instance))"
fence_state="$(server_fence)"
case "$fence_state" in
  fenced) ;;
  compromised) refuse "recovery-fence records a suspected compromise for recovery $id: the restore path brings back the old secrets, and the rotation procedure is not written (plan 1zp 19.3 B); stop and tell the owner" ;;
  *) refuse "recovery-fence does not hold recovery $id's whole fence on both writer roles ($fence_state). R1 refuses after its pass, so do not run it again: wait a minute and run R2 again (IAM is eventually consistent); if this persists, the policy was changed by hand: reconcile it with the owner as for a lost record (runbook R1)" ;;
esac
old="$(field R1 pass old_instance)"
old_host="$(field R1 pass old_host)"
image="$(field R1 pass image_id)"
profile="$(field R1 pass profile)"
volume="$(field R1 pass volume)"
disaster="$(field R1 pass disaster)"
seal="$(field R1 pass seal)"
lists="$(field R1 pass owners_lists)"
old_state="$(field R1 pass state)"
[ -f "$evidence/R1-owners.json" ] && [ "$(sha256sum "$evidence/R1-owners.json" | cut -d' ' -f1)" = "$(field R1 pass owners_evidence)" ] \
  || refuse "the owners manifest R1-owners.json is not the one R1 recorded (its sha256 differs from R1's record)"
[ "$(python3 -I -c 'import json, sys; print(len(json.load(open(sys.argv[1]))["lists"]))' "$evidence/R1-owners.json")" = "$lists" ] \
  || refuse "the owners manifest does not hold the $lists lists R1 recorded"
[ "$(field R1 pass compromise)" != yes ] || refuse "R1 recorded a suspected compromise: the restore path brings back the old secrets, and the rotation procedure is not written (plan 1zp 19.3 B); stop and tell the owner"
[ -n "$seal" ] && [ "$seal" != none ] || refuse "R1 found no sealed secrets of $old_host: there is nothing to restore the secrets from; stop and tell the owner"
[ -z "$profile" ] || [ "$profile" = "$want_profile" ] || refuse "the old host ran with the instance profile $profile, not $phase's $want_profile"
if [ -n "$ami_given" ]; then
  [ -z "$image" ] || refuse "R1 recorded the old host's AMI $image; R2 uses it, so --ami is refused"
  image="$ami_given"
fi
[ -n "$image" ] || refuse "R1 could not read the old host's AMI (the instance is gone): give the AMI it ran with --ami <ami>"
checkout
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
waiver_statement=""
waiver_principals=""
if [ "$lists" = 0 ]; then
  [ "${#waiver_sigs[@]}" = 2 ] || refuse "R1 found no owners list of $old_host, so R8 would have nothing to compare the owners with. The owner's path: both approvers sign the statement 'bash deploy/recovery/verify-approvals.sh $id no-owners-list --print' prints, then run this again with --no-owners-list <signature> <signature>"
  bash "$here/verify-approvals.sh" "$id" no-owners-list "${waiver_sigs[@]}" > "$evidence/R2-no-owners-list.txt" 2>&1 || refuse "the no-owners-list approvals do not verify: $(tail -2 "$evidence/R2-no-owners-list.txt")"
  waiver_statement="$(sed -nE 's/^PASS: (fbx-recovery-approval-1 .*)$/\1/p' "$evidence/R2-no-owners-list.txt")"
  waiver_principals="$(sed -nE 's/^PASS: approved by ([^ ]+) \(.*\) and ([^ ]+) \(.*\)$/\1 \2/p' "$evidence/R2-no-owners-list.txt")"
  [ -n "$waiver_statement" ] && [ -n "$waiver_principals" ] || refuse "verify-approvals.sh did not name the statement and its approvers"
  cp "${waiver_sigs[0]}" "$evidence/R2-no-owners-list-1.sig"
  cp "${waiver_sigs[1]}" "$evidence/R2-no-owners-list-2.sig"
elif [ "${#waiver_sigs[@]}" != 0 ]; then
  refuse "R1 kept $lists owners lists of $old_host; --no-owners-list is only for a recovery that found none"
fi
if [ "$disaster" = D2 ] && ! has snapshot; then
  snapshot="$(field R2 snapshotting snapshot)"
  if [ -z "$snapshot" ]; then
    snapshot="$(aws ec2 create-snapshot --region "$region" --volume-id "$volume" --description "recovery $id evidence $old" --query SnapshotId --output text)" \
      || refuse "the evidence snapshot of $volume failed"
    note snapshotting ",\"volume\":\"$volume\",\"snapshot\":\"$snapshot\""
  fi
  aws ec2 wait snapshot-completed --region "$region" --snapshot-ids "$snapshot" || refuse "the evidence snapshot $snapshot did not complete; run this again to wait for the same snapshot"
  note snapshot ",\"volume\":\"$volume\",\"snapshot\":\"$snapshot\""
fi
state_read() {
  local rc=0
  tf state show -no-color aws_instance.exchange > "$1" 2> "$1.err" || rc=$?
  if [ "$rc" = 0 ]; then echo present; elif grep -qF "No instance found for the given address" "$1.err"; then echo absent; else echo error; fi
}
address_on() {
  local ip
  ip="$(tf output -raw exchange_public_ip)"
  aws ec2 describe-addresses --region "$region" --public-ips "$ip" --output json > "$evidence/R2-address.json" || refuse "the Elastic IP $ip could not be described"
  [ "$(python3 -I -c 'import json, sys; a = json.load(open(sys.argv[1]))["Addresses"]; print(a[0].get("InstanceId", "") if len(a) == 1 else "")' "$evidence/R2-address.json")" = "$1" ]
}
if ! has applied && has applying; then
  case "$(state_read "$evidence/R2-state-after.txt")" in
    present)
      made="$(sed -nE 's/^ *id *= *"([^"]+)"$/\1/p' "$evidence/R2-state-after.txt")"
      [ -n "$made" ] && [ "$made" != "$old" ] || refuse "an apply began and the state's aws_instance.exchange is '$made'; reconcile it by hand with the owner"
      aws ec2 describe-instances --region "$region" --instance-ids "$made" --output json > "$evidence/R2-made.json" || refuse "the instance $made in the state cannot be described"
      python3 -I -c 'import json, sys; i = json.load(open(sys.argv[1]))["Reservations"][0]["Instances"][0]; t = {x["Key"]: x["Value"] for x in i.get("Tags", [])}; sys.exit(not (t.get("Name") == "fbx-pilot-exchange" and i["State"]["Name"] in ("pending", "running")))' "$evidence/R2-made.json" \
        || refuse "the instance $made in the state is not a running fbx-pilot-exchange; reconcile it by hand with the owner"
      address_on "$made" || refuse "the apply made $made but the Elastic IP is not on it (the apply did not finish): reconcile it by hand with the owner before running this again"
      note applied ",\"new_instance\":\"$made\",\"reconciled\":\"yes\""
      ;;
    absent)
      mark="$(field R2 applying aws_time)"
      aws ec2 describe-instances --region "$region" --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=pending,running --output json > "$evidence/R2-running.json" \
        || refuse "the running exchange instances could not be listed"
      stray="$(python3 -I -c 'import json, sys; from datetime import datetime; m = datetime.fromisoformat(sys.argv[2].replace("Z", "+00:00")); print(" ".join(i["InstanceId"] for r in json.load(open(sys.argv[1]))["Reservations"] for i in r["Instances"] if i["InstanceId"] != sys.argv[3] and datetime.fromisoformat(i["LaunchTime"].replace("Z", "+00:00")) >= m))' "$evidence/R2-running.json" "$mark" "$old")"
      [ -z "$stray" ] || refuse "an apply began at $mark (AWS's clock) and Terraform's state holds no instance, but an instance named fbx-pilot-exchange ($stray) was launched since: first establish whose it is (this apply's, or another's) with the owner and reconcile it, before running this again"
      ;;
    *) refuse "Terraform's state could not be read ($(tail -2 "$evidence/R2-state-after.txt.err")): a failed read is not proof the apply made nothing" ;;
  esac
fi
if ! has applied; then
  aws ec2 describe-images --region "$region" --image-ids "$image" --output json > "$evidence/R2-image.json" || refuse "the AMI $image the old host ran is not available: give a successor only with the owner's decision"
  python3 -I -c 'import json, sys; i = json.load(open(sys.argv[1]))["Images"]; sys.exit(not (len(i) == 1 and i[0]["State"] == "available"))' "$evidence/R2-image.json" || refuse "the AMI $image is not available"
  if ! has removed; then
    seen="$(state_read "$evidence/R2-state-check.txt")"
    [ "$seen" != error ] || refuse "Terraform's state could not be read ($(tail -2 "$evidence/R2-state-check.txt.err")): a failed read is not proof the entry is gone"
    if has removing && [ "$seen" = absent ]; then
      note removed ",\"old_instance\":\"$old\",\"reconciled\":\"yes\""
    else
      [ "$seen" = present ] || refuse "Terraform's state holds no aws_instance.exchange and this recovery did not remove it"
      cp "$evidence/R2-state-check.txt" "$evidence/R2-state.txt"
      in_state="$(sed -nE 's/^ *id *= *"([^"]+)"$/\1/p' "$evidence/R2-state.txt")"
      [ "$in_state" = "$old" ] || refuse "Terraform's aws_instance.exchange is '$in_state', not the fenced $old; nothing was changed"
      note removing ",\"old_instance\":\"$old\""
      tf state rm aws_instance.exchange > "$evidence/R2-state-rm.txt" || refuse "terraform state rm aws_instance.exchange failed; run this again: it checks whether the entry is gone"
      note removed ",\"old_instance\":\"$old\""
    fi
  fi
  if [ "$old_state" != terminated ] && [ "$old_state" != shutting-down ] && [ "$old_state" != gone ]; then
    rc=0
    aws ec2 describe-instances --region "$region" --instance-ids "$old" --output json > "$evidence/R2-old.json" 2> "$evidence/R2-old.err" || rc=$?
    if [ "$rc" != 0 ]; then
      grep -qF InvalidInstanceID.NotFound "$evidence/R2-old.err" || refuse "the old instance $old could not be described: $(cat "$evidence/R2-old.err")"
      old_state=gone
    else
      old_state="$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["Reservations"][0]["Instances"][0]["State"]["Name"])' "$evidence/R2-old.json")"
    fi
    note old_state ",\"old_instance\":\"$old\",\"state\":\"$old_state\""
  fi
  tf plan -var "exchange_ami=$image" > "$evidence/R2-plan.txt" || refuse "terraform plan failed: $(tail -5 "$evidence/R2-plan.txt")"
  copy="$evidence/R2-plan.tfplan"
  rm -f "$copy"
  cp "$config/pilot.plan" "$copy"
  chmod 600 "$copy"
  checked="$(sha256sum "$copy" | cut -d' ' -f1)"
  tf show -json "$copy" > "$evidence/R2-plan.json" || refuse "terraform show -json failed"
  verdict="$(python3 -I - "$evidence/R2-plan.json" "$image" "$want_profile" "$old" "$old_state" 2>&1 <<'PY'
import json, sys
plan = json.load(open(sys.argv[1]))
image, profile, old, old_state = sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5]
problems = []
if (plan.get("variables", {}).get("exchange_ami") or {}).get("value") != image:
    problems.append(f"exchange_ami is {(plan.get('variables', {}).get('exchange_ami') or {}).get('value')}, not the old host's {image}")
want = {"aws_instance.exchange": ["create"], "aws_eip.exchange": ["update"]}
seen = {}
for c in plan.get("resource_changes", []):
    key = (c["address"], c.get("deposed"))
    if key in seen:
        problems.append(f"{c['address']} appears twice")
    seen[key] = c
    ch = c["change"]
    if c.get("deposed"):
        problems.append(f"{c['address']} has a deposed object {c['deposed']} ({ch['actions']})")
    if c.get("action_reason") or ch.get("replace_paths"):
        problems.append(f"{c['address']} carries {c.get('action_reason') or ''} {ch.get('replace_paths') or ''}")
    if c.get("previous_address") or ch.get("importing"):
        problems.append(f"{c['address']} moves or imports an object ({c.get('previous_address') or ''} {ch.get('importing') or ''})")
    if c["address"] in want:
        if ch["actions"] != want[c["address"]]:
            problems.append(f"{c['address']} {ch['actions']}, not {want[c['address']]}")
    elif ch["actions"] != ["no-op"]:
        problems.append(f"{c['address']} {ch['actions']}")
for a in want:
    if (a, None) not in seen:
        problems.append(f"{a} is not planned")
inst = (seen.get(("aws_instance.exchange", None)) or {}).get("change", {})
after = inst.get("after") or {}
if inst and (after.get("ami") != image or after.get("iam_instance_profile") != profile or after.get("tags") != {"Name": "fbx-pilot-exchange"}):
    problems.append(f"the new instance is not the old one's AMI {image}, profile {profile} and name: {after}")
eip = (seen.get(("aws_eip.exchange", None)) or {}).get("change", {})
if eip:
    before, after, unknown = eip.get("before") or {}, eip.get("after") or {}, eip.get("after_unknown") or {}
    moving = {"instance", "association_id", "network_interface", "private_ip", "private_dns"}
    gone = old_state in ("terminated", "shutting-down", "gone")
    if before.get("instance") != old and not (gone and not before.get("instance") and not before.get("association_id")):
        problems.append(f"aws_eip.exchange is on {before.get('instance')!r}, not the fenced {old}" + ("" if gone else " (an unassociated address is accepted only after a terminated or gone old host)"))
    if unknown.get("instance") is not True:
        problems.append(f"aws_eip.exchange's instance does not move to the instance being created: {after.get('instance')}")
    for key in sorted(set(before) | set(after) | set(unknown)):
        if key in moving:
            continue
        if unknown.get(key) or before.get(key) != after.get(key):
            problems.append(f"aws_eip.exchange's {key} would change: {before.get(key)!r} to {'(known after apply)' if unknown.get(key) else repr(after.get(key))}")
    refs = next((r.get("expressions", {}).get("instance", {}).get("references", []) for r in plan.get("configuration", {}).get("root_module", {}).get("resources", [])
                 if r.get("address") == "aws_eip.exchange"), [])
    if "aws_instance.exchange.id" not in refs:
        problems.append(f"aws_eip.exchange's instance refers to {refs}, not aws_instance.exchange.id")
for name, o in sorted((plan.get("output_changes") or {}).items()):
    if name == "exchange_instance_id":
        if o.get("actions") != ["update"] or o.get("after_unknown") is not True:
            problems.append(f"the output exchange_instance_id {o.get('actions')} does not take the new instance's id")
    elif o.get("actions") != ["no-op"]:
        problems.append(f"the output {name} {o.get('actions')}")
print("ok" if not problems else "; ".join(problems))
PY
)" || refuse "the plan could not be read: $verdict"
  [ "$verdict" = ok ] || refuse "the plan is not only aws_instance.exchange created and aws_eip.exchange moved to it: $verdict. Nothing was applied; the old instance is out of the state (terraform import aws_instance.exchange $old puts it back)"
  note planned ",\"plan_sha256\":\"$checked\""
  checkout
  [ "$(sha256sum "$copy" | cut -d' ' -f1)" = "$checked" ] || refuse "the checked plan copy changed after it was checked; nothing was applied"
  curl -sSI --max-time 10 https://sts.us-east-1.amazonaws.com/ > "$evidence/R2-aws-clock.txt" || refuse "AWS's clock could not be read (curl -I https://sts.us-east-1.amazonaws.com/); the apply's mark comes from it"
  aws_time="$(python3 -I -c 'import sys; from email.utils import parsedate_to_datetime; d = next((l.split(":", 1)[1].strip() for l in open(sys.argv[1]).read().splitlines() if l.lower().startswith("date:")), None); d or sys.exit("no Date header"); print(parsedate_to_datetime(d).strftime("%Y-%m-%dT%H:%M:%SZ"))' "$evidence/R2-aws-clock.txt")" \
    || refuse "AWS's clock could not be read: no Date header"
  note applying ",\"plan_sha256\":\"$checked\",\"aws_time\":\"$aws_time\""
  tf apply "$copy" > "$evidence/R2-apply.txt" || refuse "terraform apply failed: $(tail -5 "$evidence/R2-apply.txt"); run this again: it reads the state and the Elastic IP to see what the apply did"
  new="$(tf output -raw exchange_instance_id)"
  [[ "$new" =~ ^i-[0-9a-f]{8,17}$ ]] && [ "$new" != "$old" ] || refuse "the apply left exchange_instance_id '$new', not a new instance"
  address_on "$new" || refuse "the apply made $new but describe-addresses does not show the Elastic IP on it yet: run R2 again; a re-run reconciles it from the state (if the address still is not on it, the apply did not finish: reconcile it with the owner)"
  note applied ",\"new_instance\":\"$new\""
fi
new="$(field R2 applied new_instance)"
if [ -s "$known" ] && [ ! -e "$evidence/R2-old-exchange-known_hosts" ]; then
  mv "$known" "$evidence/R2-old-exchange-known_hosts"
  note unpinned ",\"kept\":\"$evidence/R2-old-exchange-known_hosts\""
fi
ip="$(tf output -raw exchange_public_ip)"
bash "$aws_dir/host-key.sh" "$ip" "$new" "$known" "$region" || refuse "host-key.sh could not pin the new host's key"
FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE="$phase" bash "$aws_dir/pilot-play.sh" "$commit" stack_running=false > "$evidence/R2-play.txt" 2>&1 \
  || refuse "the play failed: $(tail -5 "$evidence/R2-play.txt")"
if [ -n "$operator_keys" ]; then
  FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE="$phase" bash "$aws_dir/pilot-play.sh" "$commit" stack_running=false overlay=custody \
    custody_leaf_keys="$custody_keys" operator_leaf_keys="$operator_keys" > "$evidence/R2-play-custody.txt" 2>&1 \
    || refuse "the custody overlay play failed: $(tail -5 "$evidence/R2-play-custody.txt")"
fi
ssh_host sudo -n bash -s > "$evidence/R2-host.txt" <<'HOST' || refuse "the new host's checks did not run: $(tail -5 "$evidence/R2-host.txt")"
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
rm -rf "$evidence/host"
mkdir -p "$evidence/host/owners"
python3 -I - "$evidence" "$id" "$old" "$old_host" "$new" "$commit" "$phase" "$(field R1 pass fence)" "$seal" "$waiver_statement" "$waiver_principals" "$(field R1 pass owners_evidence)" <<'PY' || refuse "the host record could not be made"
import hashlib, json, shutil, sys
from pathlib import Path
evidence, rid, old, old_host, new, commit, phase, fence, seal, statement, principals, owners_evidence = sys.argv[1:13]
evidence = Path(evidence)
listing = json.load(open(evidence / "R1-owners.json"))
owners = []
for item in listing["lists"]:
    src = evidence / item["file"]
    if hashlib.sha256(src.read_bytes()).hexdigest() != item["sha256"]:
        sys.exit(f"{src} is not the list R1 kept")
    shutil.copy(src, evidence / "host" / item["file"])
    owners.append(item)
waiver = {"statement": statement, "principals": principals.split()} if statement else None
record = {"format": "fbx-recovery-r2-1", "recovery": rid, "old_instance": old, "old_host": old_host, "new_instance": new, "commit": commit,
          "phase": phase, "fence": fence, "seal": seal, "owners": owners, "owners_waiver": waiver, "owners_evidence": owners_evidence}
(evidence / "host" / "r2.json").write_text(json.dumps(record, sort_keys=True, indent=1) + "\n")
PY
host_record_copy
note pass ",\"old_instance\":\"$old\",\"new_instance\":\"$new\",\"ip\":\"$ip\",\"commit\":\"$commit\""
echo "PASS R2: $new replaces $old (kept stopped and fenced, outside Terraform) at $ip; the stack is stopped, the fresh secrets are in /opt/fbx/state/secrets.fresh, and /opt/fbx/recovery/$id/r2.json holds this recovery's record"
echo "next R3 on the new host with $seal"

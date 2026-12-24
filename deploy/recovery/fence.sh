#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash python3 curl date grep sed sha256sum cut basename; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/recovery/fence.sh <recovery id> D1|D2 [--instance <old instance id>] [--host <old host name>] [--after <earlier recovery id> --approvals <signature> <signature>] [--compromise-suspected]"
id="${1:?$usage}"
disaster="${2:?$usage}"
shift 2
instance=""
host_given=""
after=""
approvals=()
compromise=no
while [ "$#" -gt 0 ]; do
  case "$1" in
    --instance) instance="${2:?$usage}"; shift 2 ;;
    --host) host_given="${2:?$usage}"; shift 2 ;;
    --after) after="${2:?$usage}"; shift 2 ;;
    --approvals) approvals=("${2:?$usage}" "${3:?$usage}"); shift 3 ;;
    --compromise-suspected) compromise=yes; shift ;;
    *) echo "$usage" >&2; exit 2 ;;
  esac
done
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the recovery id is lower-case letters, digits and dashes, at most 40" >&2; exit 2; }
[ -z "$after" ] || [[ "$after" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "--after names a recovery id" >&2; exit 2; }
[ -z "$host_given" ] || [[ "$host_given" =~ ^[a-z0-9][a-z0-9-]{0,62}$ ]] || { echo "--host is the old host's short name, as hostname -s gave it" >&2; exit 2; }
case "$disaster" in D1 | D2) ;; *) echo "$usage: D3 (region loss) is not covered by this procedure" >&2; exit 2 ;; esac
pilot_account=688090942172
region=us-east-1
backup_region=us-west-2
policy_limit=10240
roles=(fbx-pilot-cert-writer fbx-pilot-writer)
here="$(cd "$(dirname "$0")" && pwd -P)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
record="$config/recovery-$id.jsonl"
evidence="$config/recovery-$id"
bucket="fbx-pilot-database-backup-$pilot_account-$backup_region-an"
began=0
copy_failed=0
fence_written=0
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
  aws s3 cp --recursive --only-show-errors --checksum-algorithm SHA256 --region "$backup_region" "$stage" "s3://$bucket/recoveries/$id/recovery-$id" > "$config/.recovery-$id.copy.err" 2>&1 \
    && aws s3 cp --only-show-errors --checksum-algorithm SHA256 --region "$backup_region" "$record" "s3://$bucket/recoveries/$id/recovery-$id.jsonl" >> "$config/.recovery-$id.copy.err" 2>&1 || rc=$?
  rm -rf "$stage"
  return "$rc"
}
note() {
  printf '{"recovery":"%s","step":"R1","event":"%s","time":"%s"%s}\n' "$id" "$1" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${2:-}" >> "$record"
  [ "$fence_written" = 1 ] || return 0
  if ! mirror; then
    copy_failed=1
    printf '{"recovery":"%s","step":"R1","event":"mirror_failed","time":"%s","after":"%s"}\n' "$id" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" >> "$record"
  fi
}
copy_warning() {
  [ "$copy_failed" = 1 ] || return 0
  echo "RECORD NOT COPIED to s3://$bucket/recoveries/$id/ ($(tail -1 "$config/.recovery-$id.copy.err" 2>/dev/null)): copy it now, or R2 cannot start: aws s3 cp --recursive --region $backup_region $evidence s3://$bucket/recoveries/$id/recovery-$id && aws s3 cp --region $backup_region $record s3://$bucket/recoveries/$id/recovery-$id.jsonl" | tee /dev/stderr
}
refuse() {
  echo "FAIL R1: $*" >&2
  if [ "$began" = 1 ]; then note stop ",\"why\":$(json "$*")"; fi
  copy_warning
  exit 1
}
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || refuse "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot. Nothing was fenced"
mkdir -p "$config" "$evidence"
touch "$record"
if grep -qF '"step":"R1","event":"pass"' "$record"; then
  refuse "recovery $id fenced the old host at $(grep -F '"step":"R1","event":"pass"' "$record" | tail -1 | sed -nE 's/.*"fence":"([^"]+)".*/\1/p'); a second fence now would also deny the new host's credentials"
fi
[ -n "$instance" ] || instance="$(bash "$here/../aws/pilot-tf.sh" output -raw exchange_instance_id)"
[[ "$instance" =~ ^i-[0-9a-f]{8,17}$ ]] || refuse "'$instance' is not an instance id. Nothing was fenced"
arn="arn:aws:ec2:$region:$account:instance/$instance"
rc=0
aws ec2 describe-instances --region "$region" --instance-ids "$instance" --output json > "$evidence/R1-instance.json" 2> "$evidence/R1-instance.err" || rc=$?
if [ "$rc" != 0 ]; then
  grep -qF InvalidInstanceID.NotFound "$evidence/R1-instance.err" || refuse "describe-instances failed: $(cat "$evidence/R1-instance.err"). Nothing was fenced"
  [ -n "$host_given" ] || refuse "instance $instance is not found in $region. If it is gone (terminated more than about an hour ago), name its host with --host <name> to put the session and instance denies; nothing else can be fenced. Nothing was fenced"
  echo '{"Reservations":[]}' > "$evidence/R1-instance.json"
fi
for r in "${roles[@]}"; do
  rc=0
  aws iam get-role-policy --role-name "$r" --policy-name recovery-fence --output json > "$evidence/R1-$r-before.json" 2> "$evidence/R1-$r-before.err" || rc=$?
  if [ "$rc" != 0 ]; then
    grep -qF NoSuchEntity "$evidence/R1-$r-before.err" || refuse "the fence policy of $r could not be read: $(cat "$evidence/R1-$r-before.err"). Nothing was fenced"
    echo '{"PolicyDocument":{"Statement":[]}}' > "$evidence/R1-$r-before.json"
  fi
done
facts="$(python3 -I - "$id" "$after" "$evidence" "$arn" "$instance" "$host_given" "$record" "s3://$bucket/recoveries/$id" "$config" "${roles[@]}" 2>&1 <<'PY'
import json, re, sys
from datetime import datetime
rid, after, evidence, arn, instance, given, record, copy, config, roles = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6], sys.argv[7], sys.argv[8], sys.argv[9], sys.argv[10:]
fences, compromised, foreign, mine = {}, set(), [], set()
for role in roles:
    for s in json.load(open(f"{evidence}/R1-{role}-before.json"))["PolicyDocument"].get("Statement", []):
        m = re.fullmatch(r"R([0-9a-f]+)(Sessions|SessionsCompromised|Instance)", s.get("Sid", ""))
        if not m:
            foreign.append(f"{role}: {json.dumps(s, sort_keys=True)}")
            continue
        other = bytes.fromhex(m.group(1)).decode()
        if m.group(2).startswith("Sessions"):
            fences[other] = s["Condition"]["DateLessThan"]["aws:TokenIssueTime"]
            if m.group(2) == "SessionsCompromised":
                compromised.add(other)
        elif other == rid:
            mine.add(s["Condition"]["StringEquals"]["ec2:SourceInstanceARN"])
if foreign:
    sys.exit("recovery-fence holds statements these scripts did not write; read them, and have the owner decide: " + "; ".join(foreign))
begins = [json.loads(l) for l in open(record) if l.strip() and '"step":"R1","event":"begin"' in l]
if (rid in fences or mine) and not begins:
    sys.exit(f"recovery-fence holds recovery {rid}'s statements and this machine has no record of its R1: this recovery was started elsewhere. "
             f"Its record is copied at {copy}/: fetch it with 'aws s3 cp --recursive --region us-west-2 {copy}/ {config}/' and run this again "
             f"(the copy holds no plan files; R2 makes a fresh plan), "
             f"or stop (a record lost with no copy: runbook R1)")
if mine and mine != {arn}:
    sys.exit(f"recovery-fence already holds recovery {rid}'s fence of {sorted(mine)}; {arn} is another instance, perhaps the host this recovery made. "
             f"If this is a new incident, use a new recovery id with --after {rid} and the new-incident approvals. Nothing was fenced")
found = [i for r in json.load(open(f"{evidence}/R1-instance.json")).get("Reservations", []) for i in r.get("Instances", [])]
mine_begin = [b for b in begins if b.get("old_instance") == instance and b.get("profile")]
problem = ""
if not found:
    state, host, image, profile, volume, launched = "gone", given, "-", "-", "-", "-"
else:
    if len(found) != 1:
        sys.exit(f"{len(found)} instances described, not one")
    i = found[0]
    tags = {t["Key"]: t["Value"] for t in i.get("Tags", [])}
    if tags.get("Name") != "fbx-pilot-exchange":
        sys.exit(f"it is named {tags.get('Name')}, not fbx-pilot-exchange")
    state = i["State"]["Name"]
    host = (i.get("PrivateDnsName") or "").split(".")[0]
    if state in ("terminated", "shutting-down"):
        if not given:
            sys.exit(f"it is {state} and has no DNS name left: name its host with --host <name>")
        host = given
    elif given and given != host:
        sys.exit(f"its host is {host}, not {given}")
    profile = (i.get("IamInstanceProfile") or {}).get("Arn", "").rsplit("/", 1)[-1] or "-"
    volume = next((m["Ebs"]["VolumeId"] for m in i.get("BlockDeviceMappings", []) if "Ebs" in m), "-")
    if state not in ("terminated", "shutting-down") and profile == "-" and mine_begin:
        profile = mine_begin[-1]["profile"]
        volume = mine_begin[-1].get("volume") or volume
    if state not in ("terminated", "shutting-down") and (not host or profile == "-" or volume == "-"):
        problem = f"it has no host name, profile or root volume: {host!r} {profile!r} {volume!r} (a missing profile is expected only after this recovery's own R1 began on this machine)"
    image, launched = i.get("ImageId") or "-", i.get("LaunchTime", "-")
earlier = {k: v for k, v in fences.items() if k != rid}
if earlier and not after:
    listed = ", ".join(f"{k} (fence {v})" for k, v in sorted(earlier.items(), key=lambda kv: kv[1]))
    sys.exit(f"recovery-fence already holds the fence of {listed}. The instance in front of you may be the host that recovery made. "
             f"If this is a new incident, run again with --after <that recovery id> and --approvals: two signatures of the new-incident line "
             f"(verify-approvals.sh {rid} new-incident --after <id> --instance {instance} --print); the earlier denies are kept")
if after:
    if after not in earlier:
        sys.exit(f"--after {after}: recovery-fence holds no fence of {after} (it holds {sorted(earlier) or 'none'})")
    newest = max(earlier.values())
    if earlier[after] != newest:
        sys.exit(f"--after {after}: the newest fence is {max(earlier, key=earlier.get)}'s, at {newest}; name that one")
    if launched not in ("-", ""):
        when = datetime.fromisoformat(launched.replace("Z", "+00:00"))
        if when <= datetime.fromisoformat(earlier[after].replace("Z", "+00:00")):
            sys.exit(f"--after {after}: this instance launched at {launched}, before that fence at {earlier[after]}: it is the host that recovery already fenced")
if problem:
    sys.exit(problem)
print(state, host or "-", image, profile, volume, launched, fences.get(rid, "-"), "yes" if rid in compromised else "no")
PY
)" || refuse "$facts"
read -r state host image profile volume launched kept_fence kept_compromise <<<"$facts"
[ "$host" != - ] || host=""
[ "$image" != - ] || image=""
[ "$profile" != - ] || profile=""
[ "$volume" != - ] || volume=""
[ "$kept_compromise" = no ] || compromise=yes
if [ "$state" = gone ] || { [ -n "$after" ] && [ "$launched" = - ]; }; then
  rc=0
  bash "$here/../aws/pilot-tf.sh" state show -no-color aws_instance.exchange > "$evidence/R1-state.txt" 2> "$evidence/R1-state.err" || rc=$?
  [ "$rc" = 0 ] || refuse "instance $instance cannot be described, and Terraform's state could not be read to prove it is this deployment's exchange instance: $(tail -2 "$evidence/R1-state.err"). Nothing was fenced"
  in_state="$(sed -nE 's/^ *id *= *"([^"]+)"$/\1/p' "$evidence/R1-state.txt")"
  [ "$in_state" = "$instance" ] || refuse "instance $instance cannot be described, and Terraform's aws_instance.exchange is '$in_state', not it: a typed id must be this deployment's exchange instance. Nothing was fenced"
fi
if [ -n "$after" ]; then
  [ "${#approvals[@]}" = 2 ] || refuse "--after $after needs --approvals: two signatures of the new-incident line that 'bash deploy/recovery/verify-approvals.sh $id new-incident --after $after --instance $instance --print' prints. Nothing was fenced"
  bash "$here/verify-approvals.sh" "$id" new-incident --after "$after" --instance "$instance" "${approvals[@]}" > "$evidence/R1-new-incident.txt" 2>&1 \
    || refuse "the new-incident approvals do not verify: $(tail -2 "$evidence/R1-new-incident.txt"). Nothing was fenced"
fi
roles=(fbx-pilot-writer fbx-pilot-cert-writer)
if [ -n "$profile" ]; then
  aws iam get-instance-profile --instance-profile-name "$profile" --output json > "$evidence/R1-profile.json" || refuse "the instance profile $profile could not be read. Nothing was fenced"
  role="$(python3 -I -c 'import json, sys; print(" ".join(r["RoleName"] for r in json.load(open(sys.argv[1]))["InstanceProfile"]["Roles"]))' "$evidence/R1-profile.json")"
  case " ${roles[*]} " in *" $role "*) ;; *) refuse "the instance profile $profile holds the role '$role', not one of the fenced roles ${roles[*]}. Nothing was fenced" ;; esac
  [ "$role" = fbx-pilot-writer ] || roles=(fbx-pilot-cert-writer fbx-pilot-writer)
fi
fence_doc() {
  python3 -I - "$id" "$1" "$arn" "$evidence/R1-$2-before.json" "$3" <<'PY'
import json, sys
rid, fence, arn, before, compromise = sys.argv[1:6]
mark = "R" + rid.encode().hex()
kept = [s for s in json.load(open(before))["PolicyDocument"].get("Statement", []) if s.get("Sid") not in (mark + "Sessions", mark + "SessionsCompromised", mark + "Instance")]
added = [
    {"Sid": mark + ("SessionsCompromised" if compromise == "yes" else "Sessions"), "Effect": "Deny", "Action": "*", "Resource": "*",
     "Condition": {"DateLessThan": {"aws:TokenIssueTime": fence}}},
    {"Sid": mark + "Instance", "Effect": "Deny", "Action": "*", "Resource": "*", "Condition": {"StringEquals": {"ec2:SourceInstanceARN": arn}}},
]
print(json.dumps({"Version": "2012-10-17", "Statement": kept + added}, separators=(",", ":")))
PY
}
for r in "${roles[@]}"; do
  aws iam list-role-policies --role-name "$r" --output json > "$evidence/R1-$r-inline.json" || refuse "the inline policies of $r could not be listed. Nothing was fenced"
  : > "$evidence/R1-$r-others.json"
  while read -r name; do
    [ -n "$name" ] || continue
    aws iam get-role-policy --role-name "$r" --policy-name "$name" --output json >> "$evidence/R1-$r-others.json" || refuse "the inline policy $name of $r could not be read. Nothing was fenced"
  done <<<"$(python3 -I -c 'import json, sys; [print(n) for n in json.load(open(sys.argv[1]))["PolicyNames"] if n != "recovery-fence"]' "$evidence/R1-$r-inline.json")"
  fence_doc "2000-01-01T00:00:00Z" "$r" "$compromise" > "$evidence/R1-$r-sized.json"
  size="$(python3 -I - "$evidence/R1-$r-others.json" "$evidence/R1-$r-sized.json" <<'PY'
import json, sys
text = open(sys.argv[1]).read()
decoder, docs, i = json.JSONDecoder(), [], 0
while i < len(text):
    if text[i].isspace():
        i += 1
        continue
    obj, i = decoder.raw_decode(text, i)
    docs.append(obj["PolicyDocument"])
docs.append(json.load(open(sys.argv[2])))
print(sum(sum(1 for ch in json.dumps(d, separators=(",", ":")) if not ch.isspace()) for d in docs))
PY
)"
  [ "$size" -le "$policy_limit" ] || refuse "with this fence $r's inline policies would be $size characters, over IAM's $policy_limit per role: the owner retires old recovery-fence statements first (runbook R1). Neither role was changed; nothing was fenced"
done
began=1
note begin ",\"disaster\":\"$disaster\",\"old_instance\":\"$instance\",\"old_host\":\"$host\",\"state\":\"$state\",\"image_id\":\"$image\",\"profile\":\"$profile\",\"volume\":\"$volume\",\"compromise\":\"$compromise\",\"after\":\"$after\""
stopped_by_us=0
case "$state" in
  pending | running) aws ec2 stop-instances --region "$region" --instance-ids "$instance" > "$evidence/R1-stop.json" || refuse "stop-instances failed"; stopped_by_us=1 ;;
  stopping | stopped | shutting-down | terminated | gone) ;;
  *) refuse "instance $instance is in state $state" ;;
esac
case "$state" in
  shutting-down | terminated | gone) ;;
  *)
    aws ec2 describe-iam-instance-profile-associations --region "$region" --filters "Name=instance-id,Values=$instance" --output json > "$evidence/R1-associations.json" \
      || refuse "the instance's profile associations could not be read"
    while read -r association; do
      [ -n "$association" ] || continue
      aws ec2 disassociate-iam-instance-profile --region "$region" --association-id "$association" >> "$evidence/R1-disassociated.json" \
        || refuse "disassociate-iam-instance-profile $association failed"
    done <<<"$(python3 -I -c 'import json, sys; [print(a["AssociationId"]) for a in json.load(open(sys.argv[1]))["IamInstanceProfileAssociations"] if a["State"] in ("associated", "associating")]' "$evidence/R1-associations.json")"
    note unprofiled ",\"old_instance\":\"$instance\""
    ;;
esac
local_time="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
if [ "$kept_fence" != - ]; then
  fence="$kept_fence"
  fence_clock="kept"
else
  curl -sSI --max-time 10 https://sts.us-east-1.amazonaws.com/ > "$evidence/R1-aws-clock.txt" || refuse "AWS's clock could not be read (curl -I https://sts.us-east-1.amazonaws.com/); the fence time comes from it"
  fence="$(python3 -I - "$evidence/R1-aws-clock.txt" <<'PY'
import sys
from datetime import timedelta
from email.utils import parsedate_to_datetime
date = next((l.split(":", 1)[1].strip() for l in open(sys.argv[1]).read().splitlines() if l.lower().startswith("date:")), None)
if not date:
    sys.exit("no Date header in STS's answer")
print((parsedate_to_datetime(date) + timedelta(seconds=1)).strftime("%Y-%m-%dT%H:%M:%SZ"))
PY
)" || refuse "AWS's clock could not be read: $fence"
  fence_clock="aws-date+1s"
fi
for r in "${roles[@]}"; do
  fence_doc "$fence" "$r" "$compromise" > "$evidence/R1-$r-policy.json"
  python3 -I - "$r" "$evidence/R1-$r-before.json" "$evidence/R1-$r-policy.json" <<'PY'
import json, sys
role, before, after = sys.argv[1:4]
old = {s.get("Sid") for s in json.load(open(before))["PolicyDocument"].get("Statement", [])}
for s in json.load(open(after))["Statement"]:
    print(f"{role} recovery-fence {'keeps' if s['Sid'] in old else 'would add'} {s['Sid']}: {json.dumps(s['Condition'], sort_keys=True)}")
PY
  aws iam put-role-policy --role-name "$r" --policy-name recovery-fence --policy-document "file://$evidence/R1-$r-policy.json" || refuse "put-role-policy on $r failed"
  aws iam get-role-policy --role-name "$r" --policy-name recovery-fence --output json > "$evidence/R1-$r-after.json" || refuse "the fence policy of $r could not be read back"
  python3 -I -c 'import json, sys; sys.exit(json.load(open(sys.argv[1]))["PolicyDocument"] != json.load(open(sys.argv[2])))' "$evidence/R1-$r-after.json" "$evidence/R1-$r-policy.json" \
    || refuse "the fence policy read back from $r is not the one written"
done
fence_written=1
if ! mirror; then
  copy_failed=1
  printf '{"recovery":"%s","step":"R1","event":"mirror_failed","time":"%s","after":"fence"}\n' "$id" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >> "$record"
fi
case "$state" in
  shutting-down | terminated | gone) ;;
  *)
    if [ "$stopped_by_us" = 1 ] || [ "$state" = stopping ]; then
      aws ec2 wait instance-stopped --region "$region" --instance-ids "$instance" \
        || refuse "instance $instance did not reach stopped; the session fence holds. Force it (aws ec2 stop-instances --force --region $region --instance-ids $instance), then run this again"
    fi
    aws ec2 describe-instances --region "$region" --instance-ids "$instance" --output json > "$evidence/R1-instance-after.json" || refuse "the stopped instance could not be described"
    after_state="$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["Reservations"][0]["Instances"][0]["State"]["Name"])' "$evidence/R1-instance-after.json")"
    [ "$after_state" = stopped ] || refuse "instance $instance is $after_state, not stopped"
    ;;
esac
aws s3api list-objects-v2 --region "$backup_region" --bucket "$bucket" --prefix "secrets/$host-" --query "sort_by(Contents || \`[]\`, &LastModified)[-1].Key" --output json > "$evidence/R1-seal.json" \
  || refuse "the sealed secrets of $host could not be listed"
seal="$(python3 -I -c 'import json, sys; k = json.load(open(sys.argv[1])); print(k if isinstance(k, str) else "none")' "$evidence/R1-seal.json")"
[ "$seal" = none ] || [[ "$seal" == "secrets/$host-"*.tar.age ]] || refuse "the newest sealed secrets key '$seal' is not one of $host's"
aws s3api list-object-versions --region "$backup_region" --bucket "$bucket" --prefix "owners/$host-" --output json > "$evidence/R1-owners-versions.json" \
  || refuse "the owners lists of $host could not be listed"
mkdir -p "$evidence/owners"
while read -r key version; do
  [ -n "$key" ] || continue
  file="owners/$(basename "$key").$version.json"
  aws s3api get-object --region "$backup_region" --bucket "$bucket" --key "$key" --version-id "$version" --checksum-mode ENABLED "$evidence/$file" > /dev/null \
    || refuse "the owners list $key version $version could not be read"
done <<<"$(python3 -I -c 'import json, re, sys; [print(v["Key"], v["VersionId"]) for v in json.load(open(sys.argv[1])).get("Versions", []) if re.fullmatch(r"owners/" + re.escape(sys.argv[2]) + r"-\d{8}T\d{6}Z\.json", v["Key"])]' "$evidence/R1-owners-versions.json" "$host")"
python3 -I - "$evidence" "$host" > "$evidence/R1-owners.json" <<'PY'
import hashlib, json, re, sys
from pathlib import Path
evidence, host = Path(sys.argv[1]), sys.argv[2]
versions = json.load(open(evidence / "R1-owners-versions.json")).get("Versions", [])
lists = []
for v in sorted(versions, key=lambda v: (v.get("LastModified", ""), v["Key"])):
    if not re.fullmatch(r"owners/" + re.escape(host) + r"-\d{8}T\d{6}Z\.json", v["Key"]):
        continue
    file = f"owners/{Path(v['Key']).name}.{v['VersionId']}.json"
    lists.append({"file": file, "key": v["Key"], "version": v["VersionId"], "sha256": hashlib.sha256((evidence / file).read_bytes()).hexdigest()})
print(json.dumps({"host": host, "lists": lists}, sort_keys=True))
PY
lists="$(python3 -I -c 'import json, sys; print(len(json.load(open(sys.argv[1]))["lists"]))' "$evidence/R1-owners.json")"
owners_evidence="$(sha256sum "$evidence/R1-owners.json" | cut -d' ' -f1)"
note pass ",\"disaster\":\"$disaster\",\"old_instance\":\"$instance\",\"old_host\":\"$host\",\"state\":\"$state\",\"image_id\":\"$image\",\"profile\":\"$profile\",\"volume\":\"$volume\",\"seal\":\"$seal\",\"owners_lists\":\"$lists\",\"owners_evidence\":\"$owners_evidence\",\"fence\":\"$fence\",\"fence_clock\":\"$fence_clock\",\"local_clock\":\"$local_time\",\"arn\":\"$arn\",\"compromise\":\"$compromise\",\"after\":\"$after\""
echo "PASS R1: $instance ($host, $state) has no instance profile and is not running; both writer roles deny sessions issued before $fence ($fence_clock: the second after the Date of an STS answer, or the cutoff this recovery already wrote; this machine said $local_time) and every request from $arn"
echo "seal $seal"
echo "owners $lists lists of $host kept in $evidence/owners"
[ "$seal" != none ] || echo "no sealed secrets of $host: R2 refuses; stop and tell the owner"
[ "$compromise" = no ] || echo "a suspected compromise is recorded: R2 refuses the restore path (plan 1zp 19.3 B); stop and tell the owner"
copy_warning

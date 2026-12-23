#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash python3 curl date grep sed sha256sum cut basename; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/recovery/fence.sh <recovery id> D1|D2 [--instance <old instance id>] [--host <old host name>] [--after <earlier recovery id>] [--compromise-suspected]"
id="${1:?$usage}"
disaster="${2:?$usage}"
shift 2
instance=""
host_given=""
after=""
compromise=no
while [ "$#" -gt 0 ]; do
  case "$1" in
    --instance) instance="${2:?$usage}"; shift 2 ;;
    --host) host_given="${2:?$usage}"; shift 2 ;;
    --after) after="${2:?$usage}"; shift 2 ;;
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
roles=(fbx-pilot-cert-writer fbx-pilot-writer)
here="$(cd "$(dirname "$0")" && pwd -P)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
record="$config/recovery-$id.jsonl"
evidence="$config/recovery-$id"
began=0
json() { python3 -I -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$1"; }
note() { printf '{"recovery":"%s","step":"R1","event":"%s","time":"%s"%s}\n' "$id" "$1" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${2:-}" >> "$record"; }
refuse() {
  echo "FAIL R1: $*" >&2
  if [ "$began" = 1 ]; then note stop ",\"why\":$(json "$*")"; fi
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
rc=0
aws ec2 describe-instances --region "$region" --instance-ids "$instance" --output json > "$evidence/R1-instance.json" 2> "$evidence/R1-instance.err" || rc=$?
if [ "$rc" != 0 ]; then
  grep -qF InvalidInstanceID.NotFound "$evidence/R1-instance.err" || refuse "describe-instances failed: $(cat "$evidence/R1-instance.err"). Nothing was fenced"
  [ -n "$host_given" ] || refuse "instance $instance is not found in $region. If it is gone (terminated more than about an hour ago), name its host with --host <name> to put the session and instance denies; nothing else can be fenced. Nothing was fenced"
  echo '{"Reservations":[]}' > "$evidence/R1-instance.json"
fi
facts="$(python3 -I - "$evidence/R1-instance.json" "$host_given" 2>&1 <<'PY'
import json, sys
found = [i for r in json.load(open(sys.argv[1])).get("Reservations", []) for i in r.get("Instances", [])]
given = sys.argv[2]
if not found:
    print("gone", given, "-", "-", "-", "-")
    sys.exit(0)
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
if state not in ("terminated", "shutting-down") and (not host or profile == "-" or volume == "-"):
    sys.exit(f"it has no host name, profile or root volume: {host!r} {profile!r} {volume!r}")
print(state, host, i.get("ImageId") or "-", profile, volume, i.get("LaunchTime", "-"))
PY
)" || refuse "instance $instance is not the exchange host to fence: $facts. Nothing was fenced"
read -r state host image profile volume launched <<<"$facts"
[ "$image" != - ] || image=""
[ "$profile" != - ] || profile=""
[ "$volume" != - ] || volume=""
if [ -n "$profile" ]; then
  aws iam get-instance-profile --instance-profile-name "$profile" --output json > "$evidence/R1-profile.json" || refuse "the instance profile $profile could not be read. Nothing was fenced"
  role="$(python3 -I -c 'import json, sys; print(" ".join(r["RoleName"] for r in json.load(open(sys.argv[1]))["InstanceProfile"]["Roles"]))' "$evidence/R1-profile.json")"
  case " ${roles[*]} " in *" $role "*) ;; *) refuse "the instance profile $profile holds the role '$role', not one of the fenced roles ${roles[*]}. Nothing was fenced" ;; esac
fi
for r in "${roles[@]}"; do
  rc=0
  aws iam get-role-policy --role-name "$r" --policy-name recovery-fence --output json > "$evidence/R1-$r-before.json" 2> "$evidence/R1-$r-before.err" || rc=$?
  if [ "$rc" != 0 ]; then
    grep -qF NoSuchEntity "$evidence/R1-$r-before.err" || refuse "the fence policy of $r could not be read: $(cat "$evidence/R1-$r-before.err"). Nothing was fenced"
    echo '{"PolicyDocument":{"Statement":[]}}' > "$evidence/R1-$r-before.json"
  fi
done
verdict="$(python3 -I - "$id" "$after" "$launched" "$evidence" "arn:aws:ec2:$region:$account:instance/$instance" "${roles[@]}" 2>&1 <<'PY'
import json, re, sys
from datetime import datetime
rid, after, launched, evidence, arn, roles = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6:]
fences, foreign, mine = {}, [], set()
for role in roles:
    for s in json.load(open(f"{evidence}/R1-{role}-before.json"))["PolicyDocument"].get("Statement", []):
        m = re.fullmatch(r"R([0-9a-f]+)(Sessions|Instance)", s.get("Sid", ""))
        if not m:
            foreign.append(f"{role}: {json.dumps(s, sort_keys=True)}")
            continue
        other = bytes.fromhex(m.group(1)).decode()
        if m.group(2) == "Sessions":
            fences[other] = s["Condition"]["DateLessThan"]["aws:TokenIssueTime"]
        elif other == rid:
            mine.add(s["Condition"]["StringEquals"]["ec2:SourceInstanceARN"])
if foreign:
    sys.exit("recovery-fence holds statements these scripts did not write; read them, and have the owner decide: " + "; ".join(foreign))
if mine and mine != {arn}:
    sys.exit(f"recovery-fence already holds recovery {rid}'s fence of {sorted(mine)}; {arn} is another instance, perhaps the host this recovery made. "
             f"If this is a new incident, use a new recovery id with --after {rid}. Nothing was fenced")
earlier = {k: v for k, v in fences.items() if k != rid}
if earlier and not after:
    listed = ", ".join(f"{k} (fence {v})" for k, v in sorted(earlier.items(), key=lambda kv: kv[1]))
    sys.exit(f"recovery-fence already holds the fence of {listed}. The instance in front of you may be the host that recovery made. "
             f"If this is a new incident, run again with --after <that recovery id>; the fence will add this recovery's denies and keep the earlier ones")
if after:
    if after not in earlier:
        sys.exit(f"--after {after}: recovery-fence holds no fence of {after} (it holds {sorted(earlier) or 'none'})")
    newest = max(earlier.values())
    if earlier[after] != newest:
        sys.exit(f"--after {after}: the newest fence is {max(earlier, key=earlier.get)}'s, at {newest}; name that one")
    if launched in ("-", ""):
        sys.exit(f"--after {after}: the instance's launch time is unknown, so it cannot be shown to be a host made after that fence")
    when = datetime.fromisoformat(launched.replace("Z", "+00:00"))
    if when <= datetime.fromisoformat(earlier[after].replace("Z", "+00:00")):
        sys.exit(f"--after {after}: this instance launched at {launched}, before that fence at {earlier[after]}: it is the host that recovery already fenced")
print("ok")
PY
)" || refuse "$verdict"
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
    ;;
esac
curl -sSI --max-time 10 https://sts.us-east-1.amazonaws.com/ > "$evidence/R1-aws-clock.txt" || refuse "AWS's clock could not be read (curl -I https://sts.us-east-1.amazonaws.com/); the fence time comes from it"
fence="$(python3 -I - "$evidence/R1-aws-clock.txt" <<'PY'
import sys
from email.utils import parsedate_to_datetime
date = next((l.split(":", 1)[1].strip() for l in open(sys.argv[1]).read().splitlines() if l.lower().startswith("date:")), None)
if not date:
    sys.exit("no Date header in STS's answer")
print(parsedate_to_datetime(date).strftime("%Y-%m-%dT%H:%M:%SZ"))
PY
)" || refuse "AWS's clock could not be read: $fence"
local_time="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
arn="arn:aws:ec2:$region:$account:instance/$instance"
for r in "${roles[@]}"; do
  python3 -I - "$id" "$fence" "$arn" "$evidence/R1-$r-before.json" > "$evidence/R1-$r-policy.json" <<'PY'
import json, sys
rid, fence, arn, before = sys.argv[1:5]
mark = "R" + rid.encode().hex()
kept = [s for s in json.load(open(before))["PolicyDocument"].get("Statement", []) if s.get("Sid") not in (mark + "Sessions", mark + "Instance")]
added = [
    {"Sid": mark + "Sessions", "Effect": "Deny", "Action": "*", "Resource": "*", "Condition": {"DateLessThan": {"aws:TokenIssueTime": fence}}},
    {"Sid": mark + "Instance", "Effect": "Deny", "Action": "*", "Resource": "*", "Condition": {"StringEquals": {"ec2:SourceInstanceARN": arn}}},
]
print(json.dumps({"Version": "2012-10-17", "Statement": kept + added}))
PY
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
bucket="$(bash "$here/../aws/pilot-tf.sh" output -raw database_backup_bucket)"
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
note pass ",\"disaster\":\"$disaster\",\"old_instance\":\"$instance\",\"old_host\":\"$host\",\"state\":\"$state\",\"image_id\":\"$image\",\"profile\":\"$profile\",\"volume\":\"$volume\",\"seal\":\"$seal\",\"owners_lists\":\"$lists\",\"owners_evidence\":\"$owners_evidence\",\"fence\":\"$fence\",\"fence_clock\":\"aws-date\",\"local_clock\":\"$local_time\",\"arn\":\"$arn\",\"compromise\":\"$compromise\",\"after\":\"$after\""
echo "PASS R1: $instance ($host, $state) has no instance profile and is not running; both writer roles deny sessions issued before $fence (AWS's clock: the Date of an STS answer; this machine said $local_time) and every request from $arn"
echo "seal $seal"
echo "owners $lists lists of $host kept in $evidence/owners"
[ "$seal" != none ] || echo "no sealed secrets of $host: R2 refuses; stop and tell the owner"
[ "$compromise" = no ] || echo "a suspected compromise is recorded: R2 refuses the restore path (plan 1zp 19.3 B); stop and tell the owner"

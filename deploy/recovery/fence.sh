#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash python3 date grep sed; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/recovery/fence.sh <recovery id> D1|D2 [<old instance id>]"
id="${1:?$usage}"
disaster="${2:?$usage}"
[ "$#" -le 3 ] || { echo "$usage" >&2; exit 2; }
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the recovery id is lower-case letters, digits and dashes, at most 40" >&2; exit 2; }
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
note() { printf '{"recovery":"%s","step":"R1","event":"%s","time":"%s"%s}\n' "$id" "$1" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${2:-}" >> "$record"; }
refuse() {
  echo "FAIL R1: $*" >&2
  if [ "$began" = 1 ]; then note stop ",\"why\":$(python3 -I -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$*")"; fi
  exit 1
}
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || refuse "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot. Nothing was fenced"
mkdir -p "$config" "$evidence"
touch "$record"
if grep -qF '"step":"R1","event":"pass"' "$record"; then
  refuse "recovery $id fenced the old host at $(grep -F '"step":"R1","event":"pass"' "$record" | tail -1 | sed -nE 's/.*"fence":"([^"]+)".*/\1/p'); a second fence now would also deny the new host's credentials"
fi
instance="${3:-$(bash "$here/../aws/pilot-tf.sh" output -raw exchange_instance_id)}"
[[ "$instance" =~ ^i-[0-9a-f]{8,17}$ ]] || refuse "'$instance' is not an instance id. Nothing was fenced"
aws ec2 describe-instances --region "$region" --instance-ids "$instance" --output json > "$evidence/R1-instance.json" \
  || refuse "instance $instance is not found in $region with these credentials. Nothing was fenced"
facts="$(python3 -I - "$evidence/R1-instance.json" <<'PY'
import json, sys
found = [i for r in json.load(open(sys.argv[1])).get("Reservations", []) for i in r.get("Instances", [])]
if len(found) != 1:
    sys.exit(f"{len(found)} instances described, not one")
i = found[0]
name = {t["Key"]: t["Value"] for t in i.get("Tags", [])}.get("Name")
if name != "fbx-pilot-exchange":
    sys.exit(f"it is named {name}, not fbx-pilot-exchange")
host = (i.get("PrivateDnsName") or "").split(".")[0]
profile = (i.get("IamInstanceProfile") or {}).get("Arn", "").rsplit("/", 1)[-1]
volume = next((m["Ebs"]["VolumeId"] for m in i.get("BlockDeviceMappings", []) if "Ebs" in m), "")
if not host or not profile or not volume or not i.get("ImageId"):
    sys.exit(f"it has no host name, profile, root volume or image: {host!r} {profile!r} {volume!r} {i.get('ImageId')!r}")
print(i["State"]["Name"], host, i["ImageId"], profile, volume)
PY
)" || refuse "instance $instance is not the exchange host: $facts. Nothing was fenced"
read -r state host image profile volume <<<"$facts"
bucket="$(bash "$here/../aws/pilot-tf.sh" output -raw database_backup_bucket)"
newest() { aws s3api list-objects-v2 --region "$backup_region" --bucket "$bucket" --prefix "$1" --query 'sort_by(Contents,&LastModified)[-1].Key' --output text; }
seal="$(newest "secrets/$host-")"
[[ "$seal" == "secrets/$host-"*.tar.age ]] || refuse "no sealed secrets of the old host $host in s3://$bucket/secrets/ ($seal): stop, keep everything and tell the owner. Nothing was fenced"
owners="$(newest "owners/$host-")"
[[ "$owners" == "owners/$host-"*.json ]] || owners=none
began=1
note begin ",\"disaster\":\"$disaster\",\"old_instance\":\"$instance\",\"old_host\":\"$host\",\"state\":\"$state\",\"image_id\":\"$image\",\"profile\":\"$profile\",\"volume\":\"$volume\",\"seal\":\"$seal\",\"owners\":\"$owners\""
case "$state" in
  pending | running) aws ec2 stop-instances --region "$region" --instance-ids "$instance" > "$evidence/R1-stop.json" || refuse "stop-instances failed" ;;
  stopping | stopped | shutting-down | terminated) ;;
  *) refuse "instance $instance is in state $state" ;;
esac
case "$state" in
  shutting-down | terminated) ;;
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
fence="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
arn="arn:aws:ec2:$region:$account:instance/$instance"
python3 -I - "$fence" "$arn" > "$evidence/R1-policy.json" <<'PY'
import json, sys
print(json.dumps({"Version": "2012-10-17", "Statement": [
    {"Effect": "Deny", "Action": "*", "Resource": "*", "Condition": {"DateLessThan": {"aws:TokenIssueTime": sys.argv[1]}}},
    {"Effect": "Deny", "Action": "*", "Resource": "*", "Condition": {"StringEquals": {"ec2:SourceInstanceARN": sys.argv[2]}}}]}))
PY
for role in "${roles[@]}"; do
  rc=0
  aws iam get-role-policy --role-name "$role" --policy-name recovery-fence --output json > "$evidence/R1-$role-before.json" 2> "$evidence/R1-$role-before.err" || rc=$?
  if [ "$rc" != 0 ] && ! grep -qF NoSuchEntity "$evidence/R1-$role-before.err"; then refuse "the fence policy of $role could not be read: $(cat "$evidence/R1-$role-before.err")"; fi
  aws iam put-role-policy --role-name "$role" --policy-name recovery-fence --policy-document "file://$evidence/R1-policy.json" || refuse "put-role-policy on $role failed"
  aws iam get-role-policy --role-name "$role" --policy-name recovery-fence --output json > "$evidence/R1-$role-after.json" || refuse "the fence policy of $role could not be read back"
  python3 -I -c 'import json, sys; sys.exit(json.load(open(sys.argv[1]))["PolicyDocument"] != json.load(open(sys.argv[2])))' "$evidence/R1-$role-after.json" "$evidence/R1-policy.json" \
    || refuse "the fence policy read back from $role is not the one written"
done
case "$state" in
  shutting-down | terminated) ;;
  *)
    aws ec2 wait instance-stopped --region "$region" --instance-ids "$instance" || refuse "instance $instance did not reach stopped; the session fence holds, keep it and tell the owner"
    aws ec2 describe-instances --region "$region" --instance-ids "$instance" --output json > "$evidence/R1-instance-after.json" || refuse "the stopped instance could not be described"
    after="$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["Reservations"][0]["Instances"][0]["State"]["Name"])' "$evidence/R1-instance-after.json")"
    [ "$after" = stopped ] || refuse "instance $instance is $after, not stopped"
    ;;
esac
note pass ",\"disaster\":\"$disaster\",\"old_instance\":\"$instance\",\"old_host\":\"$host\",\"image_id\":\"$image\",\"profile\":\"$profile\",\"volume\":\"$volume\",\"seal\":\"$seal\",\"owners\":\"$owners\",\"fence\":\"$fence\",\"arn\":\"$arn\""
echo "PASS R1: $instance ($host) is stopped and has no instance profile; both writer roles deny sessions issued before $fence and every request from $arn"
echo "seal $seal"
echo "owners $owners"

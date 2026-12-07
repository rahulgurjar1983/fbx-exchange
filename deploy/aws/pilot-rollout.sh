#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws base64 bash curl cut date dig gh grep mktemp paste python3 sed sha256sum sort ssh shred stat tr; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/aws/pilot-rollout.sh <rollout id> W1 <commit> | W2 | W3 | W4 | W5 | W6 | W7 | W8 <commit> | rollback"
id="${1:?$usage}"
step="${2:?$usage}"
shift 2
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes, at most 40" >&2; exit 1; }
pilot_account=688090942172
default_account=361248982964
parent_zone=Z10157617EFPV9KWVD16
domain=pilot.fbatchex.com
repos=(fbx-exchange fbx-minio fbx-chrony fbx-front fbx-postgres)
test_bucket=fbx-pilot-test-records-688090942172-us-east-1-an
mail_bucket=fbx-pilot-mail-688090942172-us-east-1-an
rule_set=fbx-pilot
smtp_user=fbx-pilot-ses-smtp
no_bucket="An error occurred (404) when calling the HeadBucket operation"
no_user="An error occurred (NoSuchEntity) when calling the GetUser operation"
here="$(cd "$(dirname "$0")" && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
mkdir -p "$config"
record="$config/pilot-rollout-$id.jsonl"
touch "$record"
chmod 600 "$record"

note() { printf '{"rollout":"%s","step":"%s","event":"%s","time":"%s"%s}\n' "$id" "$1" "$2" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${3:-}" >> "$record"; }
began() { grep -qF "\"step\":\"$1\",\"event\":\"begin\"" "$record"; }
has() { grep -qF "\"step\":\"$1\",\"event\":\"$2\"" "$record"; }
field() { grep -F "\"step\":\"$1\",\"event\":\"$2\"" "$record" | tail -1 | sed -nE "s/.*\"$3\":\"?([^\",}]*)\"?.*/\1/p"; }
tf() { bash "$here/pilot-tf.sh" "$@"; }
on_host() {
  ssh -o UserKnownHostsFile="$config/pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes \
    -i "$config/try-host-ssh" "admin@$(tf output -raw exchange_public_ip)" "$@"
}
as_default() {
  local other
  other="$(AWS_PROFILE=default aws sts get-caller-identity --query Account --output text)"
  [ "$other" = "$default_account" ] || { echo "AWS_PROFILE=default is account $other, not $default_account, which holds $domain's parent zone" >&2; return 1; }
  AWS_PROFILE=default aws "$@"
}
dots() { sed 's/\.$//' | tr '[:upper:]' '[:lower:]' | sort; }
pass() { echo "PASS $step: $*"; }
refuse() { echo "FAIL $step: $*" >&2; return 1; }
probe() {
  local missing="$1" err rc=0
  shift
  err="$(mktemp)"
  "$@" >/dev/null 2>"$err" || rc=$?
  if [ "$rc" = 0 ]; then rm -f "$err"; echo present; return 0; fi
  if grep -qF -- "$missing" "$err"; then rm -f "$err"; echo absent; return 0; fi
  echo "FAIL $step: $1 $2 $3 exited $rc, not with \"$missing\": $(tr '\n' ' ' < "$err" | cut -c1-300)" >&2
  rm -f "$err"
  return 1
}
sha() { printf '%s' "$1" | sha256sum | cut -c1-64; }
canon() {
  python3 -I -c '
import json, sys
r = json.load(sys.stdin)
if r is not None:
    r["ResourceRecords"] = sorted(r.get("ResourceRecords", []), key=lambda v: v["Value"].lower())
print(json.dumps(r, sort_keys=True, separators=(",", ":")))'
}
parent_ns() {
  as_default route53 list-resource-record-sets --hosted-zone-id "$parent_zone" --query "ResourceRecordSets[?Name=='$domain.' && Type=='NS'] | [0]" --output json | canon
}
active_rule_set() { aws ses describe-active-receipt-rule-set --region us-east-1 --query Metadata.Name --output text; }
smtp_key() { sed -nE 's|^ *connection_uri: smtp://([A-Z0-9]{20}):.*|\1|p' "$1"; }
journaled() { grep -qE "\"step\":\"W6\",\"event\":\"key\",.*\"key_sha256\":\"$(sha "$1")\"" "$record"; }
smtp_keys() { aws iam list-access-keys --user-name "$smtp_user" --query "AccessKeyMetadata[${1:-}].AccessKeyId" --output text; }
unclaimed_key() {
  local keys="$1" attempt snapshot key
  while read -r attempt; do
    [ -n "$attempt" ] || continue
    if grep -qE "\"step\":\"W6\",\"event\":\"key\",.*\"attempt\":$attempt," "$record"; then continue; fi
    snapshot="$(sed -nE "s/.*\"step\":\"W6\",\"event\":\"intent\",.*\"attempt\":$attempt,\"snapshot\":\"([^\"]*)\".*/\1/p" "$record")"
    for key in $keys; do
      if ! grep -qwF -- "$(sha "$key")" <<<"$snapshot" && ! journaled "$key"; then return 0; fi
    done
  done <<<"$(sed -nE 's/.*"step":"W6","event":"intent",.*"attempt":([0-9]+),.*/\1/p' "$record")"
  return 1
}

w1() {
  local commit="${1:?W1 needs the commit}" repo digest
  bash "$here/push-images.sh" "$commit" pilot
  for repo in "${repos[@]}"; do
    digest="$(aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || refuse "$repo has no image $commit"
  done
  pass "five digests for $commit"
}
w2() {
  local rc=0 test_held mail_held prior name
  if ! has W2 before; then
    test_held="$(probe "$no_bucket" aws s3api head-bucket --bucket "$test_bucket")"
    mail_held="$(probe "$no_bucket" aws s3api head-bucket --bucket "$mail_bucket")"
    prior="$(active_rule_set)"
    [[ "$prior" =~ ^[A-Za-z0-9_.-]+$ ]] || refuse "the active receipt rule set's name is not a plain name"
    note W2 before ",\"test_bucket\":\"$test_bucket\",\"test_bucket_existed\":$([ "$test_held" = present ] && echo true || echo false),\"mail_bucket\":\"$mail_bucket\",\"mail_bucket_existed\":$([ "$mail_held" = present ] && echo true || echo false),\"rule_set\":\"$rule_set\",\"prior_rule_set\":\"$prior\""
  fi
  tf apply
  tf plan -detailed-exitcode >/dev/null || rc=$?
  [ "$rc" = 0 ] || refuse "pilot-tf.sh plan -detailed-exitcode exited $rc after the apply"
  for name in test_bucket mail_bucket; do
    [ "$(tf output -raw "$name")" = "${!name}" ] || refuse "terraform output $name is not ${!name}, the bucket W2 journaled"
  done
  pass "the plan is empty after the apply"
}
w3() {
  local want got batch ns prior written
  want="$(tf output -json pilot_name_servers | tr -d '[]" ' | tr ',' '\n' | grep . | dots)"
  [ "$(grep -c . <<<"$want")" -ge 2 ] || refuse "terraform output pilot_name_servers holds no name servers"
  if ! has W3 prior; then
    prior="$(parent_ns)"
    note W3 prior ",\"prior_ns\":\"$(printf '%s' "$prior" | base64 -w0)\""
  fi
  written="$({
    printf '{"Name":"%s.","Type":"NS","TTL":300,"ResourceRecords":[' "$domain"
    while read -r ns; do printf '{"Value":"%s."}\n' "$ns"; done <<<"$want" | paste -sd, -
    printf ']}\n'
  } | canon)"
  note W3 written ",\"written_ns\":\"$(printf '%s' "$written" | base64 -w0)\""
  batch="$(mktemp)"
  printf '{"Changes":[{"Action":"UPSERT","ResourceRecordSet":%s}]}\n' "$written" > "$batch"
  as_default route53 change-resource-record-sets --hosted-zone-id "$parent_zone" --change-batch "file://$batch" >/dev/null
  rm -f "$batch"
  got="$(dig +short NS "$domain" @1.1.1.1 | dots)"
  [ "$got" = "$want" ] || refuse "dig NS $domain @1.1.1.1 gives [$(tr '\n' ' ' <<<"$got")], not the zone's servers yet; rerun the gate after the TTL"
  pass "the parent zone delegates $domain"
}
w4() {
  local verified dkim mail_from rules
  verified="$(aws sesv2 get-email-identity --region us-east-1 --email-identity "$domain" --query VerifiedForSendingStatus --output text)"
  dkim="$(aws sesv2 get-email-identity --region us-east-1 --email-identity "$domain" --query DkimAttributes.Status --output text)"
  mail_from="$(aws sesv2 get-email-identity --region us-east-1 --email-identity "$domain" --query MailFromAttributes.MailFromDomainStatus --output text)"
  [ "$verified $dkim $mail_from" = "True SUCCESS SUCCESS" ] || refuse "SES gives verified=$verified, DKIM $dkim, MAIL FROM $mail_from"
  rules="$(aws ses describe-active-receipt-rule-set --region us-east-1 --query 'Rules[].Name' --output text)"
  grep -qw store-pilot-mail <<<"$rules" || refuse "the active receipt rule set does not hold store-pilot-mail"
  pass "SES sends from $domain with DKIM and MAIL FROM, and stores its mail"
}
w5() {
  local addresses address status count=0
  addresses="$(aws sesv2 list-email-identities --region us-east-1 --query "EmailIdentities[?IdentityType=='EMAIL_ADDRESS'].IdentityName" --output text)"
  for address in $addresses; do
    count=$((count + 1))
    status="$(aws sesv2 get-email-identity --region us-east-1 --email-identity "$address" --query VerifiedForSendingStatus --output text)"
    [ "$status" = True ] || refuse "tester $count of the identities is not verified yet"
  done
  [ "$count" -gt 0 ] || refuse "SES holds no tester address"
  pass "$count tester addresses are verified"
}
w6() {
  local smtp="$config/pilot-ses-smtp.yml" held keys key attempt snapshot="" out digest rc=0
  keys="$(smtp_keys)"
  if unclaimed_key "$keys"; then refuse "an earlier W6 of rollout $id began making a key and IAM now holds one that is neither from before it nor journaled; ownership unclear; the owner decides"; fi
  if [ -e "$smtp" ]; then
    held="$(smtp_key "$smtp")"
    if [ -z "$held" ] || ! journaled "$held"; then refuse "$smtp holds a key this rollout did not make; rotate it (plan section 5, step 4) or remove it, then rerun"; fi
    keys="$(smtp_keys "?Status=='Active'")"
    if grep -qwF -- "$held" <<<"$keys"; then
      [ "$(stat -c %a "$smtp")" = 600 ] || refuse "$smtp is not mode 0600"
      pass "the SMTP file holds the key this rollout made, still active; no new key"
      return
    fi
    keys="$(smtp_keys)"
  fi
  attempt="$(awk 'index($0, "\"step\":\"W6\",\"event\":\"intent\"") {n++} END {print n + 1}' "$record")"
  for key in $keys; do snapshot="$snapshot $(sha "$key")"; done
  note W6 intent ",\"attempt\":$attempt,\"snapshot\":\"${snapshot# }\""
  out="$(mktemp)"
  bash "$here/ses-smtp-key.sh" > "$out" || rc=$?
  digest="$(sed -nE 's/^key_sha256 ([0-9a-f]{64})$/\1/p' "$out")"
  sed '/^key_sha256 /d' "$out"
  rm -f "$out"
  if [ -n "$digest" ]; then note W6 key ",\"attempt\":$attempt,\"key_sha256\":\"$digest\""; fi
  [ "$rc" = 0 ] || refuse "ses-smtp-key.sh exited $rc; a key it answered for is journaled for R2, and the next W6 or R2 compares IAM with the snapshot"
  [ -n "$digest" ] || refuse "ses-smtp-key.sh printed no key_sha256 line"
  [ -f "$smtp" ] && [ "$(stat -c %a "$smtp")" = 600 ] || refuse "$smtp is not there with mode 0600"
  held="$(smtp_key "$smtp")"
  if [ -z "$held" ] || [ "$(sha "$held")" != "$digest" ]; then refuse "$smtp does not hold the key this run made"; fi
  pass "the SMTP file is there, mode 0600, with the key this rollout made"
}
w7() {
  bash "$here/pilot-iam-check.sh"
  pass "every cross write is denied and only the five repositories pull"
}
host_state() {
  on_host sudo -n sh -s <<'HOST'
for p in /opt/fbx/phase /opt/fbx/state; do if [ -e "$p" ]; then echo "$p=true"; else echo "$p=false"; fi; done
if docker volume inspect fbx_postgres >/dev/null 2>&1; then echo fbx_postgres=true; else echo fbx_postgres=false; fi
if docker volume inspect fbx_exchange-data >/dev/null 2>&1; then echo fbx_exchange-data=true; else echo fbx_exchange-data=false; fi
HOST
}
w8() {
  local commit="${1:?W8 needs the commit}" ip got answer wait_s every end url outage_ms first budget="$here/../../crates/fbx-budget/src/lib.rs"
  outage_ms="$(sed -nE 's/^pub const RECORDS_OUTAGE: Duration = ms\(([0-9_]+)\);$/\1/p' "$budget" | tr -d _)"
  [[ "$outage_ms" =~ ^[0-9]+$ ]] || refuse "$budget holds no RECORDS_OUTAGE in ms; W8 cannot tell how long the exchange answers before its records check"
  ip="$(tf output -raw exchange_public_ip)"
  got="$(dig +short "$domain" @1.1.1.1)"
  [ "$got" = "$ip" ] || refuse "$domain resolves to [$got], not the Elastic IP; the play would start Caddy before its name works"
  FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE=certification bash "$here/pilot-play.sh" "$commit"
  wait_s="${FBX_PILOT_READY_WAIT:-300}"
  every="${FBX_PILOT_READY_EVERY:-5}"
  end=$(( $(date +%s) + wait_s ))
  for url in "https://$domain/" "https://$domain/v1/markets"; do
    while :; do
      if answer="$(curl -sS --max-time 20 -o /dev/null -w '%{http_code} %{ssl_verify_result}' "$url")" && [ "$answer" = "200 0" ]; then break; fi
      [ "$(date +%s)" -lt "$end" ] || refuse "$url gives $answer, not 200 0, within $wait_s s of the play"
      sleep "$every"
    done
  done
  first="$(date +%s)"
  while [ "$(date +%s)" -le $(( first + (outage_ms + 999) / 1000 )) ]; do sleep "$every"; done
  answer="$(curl -sS --max-time 20 -o /dev/null -w '%{http_code} %{ssl_verify_result}' "https://$domain/v1/markets")" || true
  [ "$answer" = "200 0" ] || refuse "https://$domain/v1/markets gives $answer, not 200 0, more than RECORDS_OUTAGE ($outage_ms ms) after it first answered 200 0: the exchange cannot archive its records"
  pass "https://$domain/ and https://$domain/v1/markets, through the front to the exchange, answer 200 with a verified certificate, and /v1/markets still does after RECORDS_OUTAGE ($outage_ms ms)"
}

json_text() { python3 -I -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$1"; }
evidence() {
  local commit="$1" answer rc=0
  answer="$(cd "$here/../.." && bash check/ci_release_evidence.sh "$commit" 2>&1)" || rc=$?
  if [ "$rc" = 0 ]; then
    echo "$answer" >&2
    printf ',"evidence":"yes"'
    return 0
  fi
  if [ -z "${FBX_ROLLOUT_WITHOUT_EVIDENCE:-}" ]; then
    echo "FAIL $step: no CI evidence for $commit (check/ci_release_evidence.sh exited $rc): $answer" >&2
    echo "FAIL $step: run a FULL CI run on it (docs/pilot-runbook.md), or set FBX_ROLLOUT_WITHOUT_EVIDENCE to the reason, which the record keeps" >&2
    return 1
  fi
  echo "$step: rolling out $commit without CI evidence: $FBX_ROLLOUT_WITHOUT_EVIDENCE; the script said: $answer" >&2
  printf ',"evidence":"override","override_reason":%s,"evidence_answer":%s' "$(json_text "$FBX_ROLLOUT_WITHOUT_EVIDENCE")" "$(json_text "$answer")"
}

run() {
  local fn="$1" rc=0 extra=""
  shift
  case "$step" in
    W1 | W8) extra=",\"commit\":\"$1\"$(evidence "${1:?$step needs the commit}")" || exit 1 ;;
    W2) extra=",\"resources\":[$(sed -nE 's/^resource "([a-z0-9_]+)" "([a-z0-9_]+)".*/"\1.\2"/p' "$here/terraform/pilot/stack.tf" | paste -sd, -)]" ;;
  esac
  if [ "$step" = W8 ]; then
    local state instance
    instance="$(aws ec2 describe-instances --region us-east-1 --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
    [[ "$instance" =~ ^i-[0-9a-f]+$ ]] || { echo "FAIL W8: not one running exchange host: $instance" >&2; exit 1; }
    bash "$here/host-key.sh" "$(tf output -raw exchange_public_ip)" "$instance" "$config/pilot-exchange-known_hosts" us-east-1 || { echo "FAIL W8: host-key.sh could not pin the exchange host's key" >&2; exit 1; }
    if ! has W8 host; then
      state="$(host_state)" || { echo "FAIL W8: could not read the host's state before the play" >&2; exit 1; }
      note W8 host ",\"phase_marker\":$(sed -n 's|^/opt/fbx/phase=||p' <<<"$state"),\"state_dir\":$(sed -n 's|^/opt/fbx/state=||p' <<<"$state"),\"postgres_volume\":$(sed -n 's|^fbx_postgres=||p' <<<"$state"),\"exchange_data_volume\":$(sed -n 's|^fbx_exchange-data=||p' <<<"$state")"
    fi
  fi
  note "$step" begin "$extra"
  set +e
  ( set -e; "$fn" "$@" )
  rc=$?
  set -e
  note "$step" end ",\"exit\":$rc"
  exit "$rc"
}

r1() {
  if ! began W8; then pass "W8 never began; nothing to wipe"; return; fi
  if [ "$(field W8 host state_dir)" != false ] || [ "$(field W8 host postgres_volume)" != false ] || [ "$(field W8 host exchange_data_volume)" != false ]; then
    echo "R1: host state existed before rollout $id; not wiped; the owner decides" >&2
    exit 1
  fi
  on_host sudo -n /opt/fbx/deploy/pilot-wipe.sh
  on_host 'sudo -n sh -c "! systemctl is-active --quiet fbx-pilot && ! docker volume inspect fbx_postgres >/dev/null 2>&1 && ! docker volume inspect fbx_exchange-data >/dev/null 2>&1 && [ ! -e /opt/fbx/state ]"' \
    || refuse "the host still runs fbx-pilot or holds fbx_postgres, fbx_exchange-data or /opt/fbx/state"
  pass "the host is wiped"
}
r2() {
  local user key keys held smtp="$config/pilot-ses-smtp.yml"
  if ! has W6 intent; then pass "W6 began no key; nothing to revoke"; return; fi
  user="$(probe "$no_user" aws iam get-user --user-name "$smtp_user")"
  if [ "$user" = present ]; then
    keys="$(smtp_keys)"
    if unclaimed_key "$keys"; then
      echo "R2: a key appeared after rollout $id began making one and is not journaled; ownership unclear; the owner decides" >&2
      exit 1
    fi
    for key in $keys; do
      if journaled "$key"; then
        aws iam update-access-key --user-name "$smtp_user" --access-key-id "$key" --status Inactive
        aws iam delete-access-key --user-name "$smtp_user" --access-key-id "$key"
      fi
    done
    keys="$(smtp_keys)"
    for key in $keys; do
      if journaled "$key"; then refuse "$smtp_user still holds a key this rollout made"; fi
    done
  fi
  if [ -e "$smtp" ]; then
    held="$(smtp_key "$smtp")"
    if [ -n "$held" ] && journaled "$held"; then shred -u "$smtp"; fi
  fi
  if [ -e "$smtp" ]; then
    held="$(smtp_key "$smtp")"
    if [ -n "$held" ] && journaled "$held"; then refuse "$smtp is still there"; fi
  fi
  pass "no SES SMTP key this rollout made and no local SMTP file holding one"
}
r3() {
  local prior value seen mine=no now batch
  if ! has W3 written; then pass "W3 wrote no delegation; nothing to undo"; return; fi
  prior="$(field W3 prior prior_ns | base64 -d)"
  now="$(parent_ns)"
  if [ "$now" != "$prior" ]; then
    while read -r value; do
      [ -n "$value" ] || continue
      seen="$(base64 -d <<<"$value")"
      if [ "$seen" = "$now" ]; then mine=yes; fi
    done <<<"$(sed -nE 's/.*"step":"W3","event":"written",.*"written_ns":"([^"]*)".*/\1/p' "$record")"
    if [ "$mine" != yes ]; then
      echo "R3: the NS record for $domain is not the one rollout $id wrote; not changed; the owner decides" >&2
      exit 1
    fi
    batch="$(mktemp)"
    if [ "$prior" = null ]; then
      printf '{"Changes":[{"Action":"DELETE","ResourceRecordSet":%s}]}\n' "$now" > "$batch"
    else
      printf '{"Changes":[{"Action":"UPSERT","ResourceRecordSet":%s}]}\n' "$prior" > "$batch"
    fi
    as_default route53 change-resource-record-sets --hosted-zone-id "$parent_zone" --change-batch "file://$batch" >/dev/null
    rm -f "$batch"
  fi
  [ "$(parent_ns)" = "$prior" ] || refuse "the parent zone's NS record for $domain is not the one from before rollout $id"
  if [ "$prior" = null ]; then
    pass "the parent zone no longer delegates $domain; dig +short NS $domain @1.1.1.1 empties after the TTL"
  else
    pass "the parent zone holds the NS record for $domain from before rollout $id"
  fi
}
r4() {
  local name bucket held prior active now locked=0 latest="" key version until listing state="" read_state=no address shown ids created began_at why
  if ! has W2 before; then pass "W2 never reached its apply; it made no bucket"; return; fi
  for name in test_bucket mail_bucket; do
    if [ "$(field W2 before "${name}_existed")" != false ]; then
      echo "R4: $(field W2 before "$name") existed before rollout $id; its versions are not deleted; the owner decides" >&2
      exit 1
    fi
  done
  began_at="$(grep -m1 -F '"step":"W2","event":"begin"' "$record" | sed -nE 's/.*"time":"([^"]+)".*/\1/p')"
  began_at="$(date -u -d "$began_at" +%s)"
  for name in test_bucket mail_bucket; do
    bucket="$(field W2 before "$name")"
    held="$(probe "$no_bucket" aws s3api head-bucket --bucket "$bucket")"
    [ "$held" = present ] || continue
    address="aws_s3_bucket.${name%_bucket}"
    if [ "$read_state" = no ]; then state="$(tf state list)"; read_state=yes; fi
    why=""
    if ! grep -qxF -- "$address" <<<"$state"; then
      why="$address is not in this stack's Terraform state"
    else
      shown="$(tf state show -no-color "$address")"
      ids="$(sed -nE 's/^    id += "([^"]*)"$/\1/p' <<<"$shown")"
      if [ "$(sed -n 1p <<<"$shown")" != "# $address:" ] || [ "$ids" != "$bucket" ]; then
        why="$address in state names ${ids:-no id}, not $bucket"
      else
        created="$(aws s3api list-buckets --query "Buckets[?Name=='$bucket'].CreationDate" --output text)"
        if [[ ! "$created" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+(Z|[+-][0-9:]+)$ ]]; then
          why="S3 gives no single creation date for it"
        elif ! made_at="$(date -u -d "$created" +%s 2>/dev/null)" || [[ ! "$made_at" =~ ^[0-9]+$ ]]; then
          why="S3's creation date $created is no date"
        elif [ "$made_at" -lt "$began_at" ]; then
          why="S3 says it was made at $created, before W2 began"
        fi
      fi
    fi
    if [ -n "$why" ]; then
      echo "R4: $bucket is not the bucket rollout $id made ($why); its versions are not deleted; the owner decides" >&2
      exit 1
    fi
  done
  prior="$(field W2 before prior_rule_set)"
  active="$(active_rule_set)"
  if [ "$active" = "$rule_set" ] && [ "$prior" != "$rule_set" ]; then
    if [ "$prior" = None ]; then
      aws ses set-active-receipt-rule-set --region us-east-1
    else
      aws ses set-active-receipt-rule-set --region us-east-1 --rule-set-name "$prior"
    fi
  fi
  now="$(date -u +%s)"
  for bucket in "$(field W2 before test_bucket)" "$(field W2 before mail_bucket)"; do
    held="$(probe "$no_bucket" aws s3api head-bucket --bucket "$bucket")"
    [ "$held" = present ] || continue
    listing="$(aws s3api list-object-versions --bucket "$bucket" --query 'DeleteMarkers[].[Key,VersionId]' --output text)"
    while IFS=$'\t' read -r key version; do
      if [ -z "$version" ] && { [ -z "$key" ] || [ "$key" = None ]; }; then continue; fi
      aws s3api delete-object --bucket "$bucket" --key "$key" --version-id "$version" >/dev/null
    done <<<"$listing"
    listing="$(aws s3api list-object-versions --bucket "$bucket" --query 'Versions[].[Key,VersionId]' --output text)"
    while IFS=$'\t' read -r key version; do
      if [ -z "$version" ] && { [ -z "$key" ] || [ "$key" = None ]; }; then continue; fi
      until="$(aws s3api head-object --bucket "$bucket" --key "$key" --version-id "$version" --query ObjectLockRetainUntilDate --output text)"
      if [ "$until" != None ] && [ "$(date -u -d "$until" +%s)" -gt "$now" ]; then
        locked=$((locked + 1))
        if [ -z "$latest" ] || [ "$(date -u -d "$until" +%s)" -gt "$(date -u -d "$latest" +%s)" ]; then latest="$until"; fi
        continue
      fi
      aws s3api delete-object --bucket "$bucket" --key "$key" --version-id "$version" >/dev/null
    done <<<"$listing"
  done
  if [ "$locked" -gt 0 ]; then
    echo "R4: $locked versions are locked until $latest; rerun rollback after it" >&2
    exit 3
  fi
  for bucket in "$(field W2 before test_bucket)" "$(field W2 before mail_bucket)"; do
    held="$(probe "$no_bucket" aws s3api head-bucket --bucket "$bucket")"
    [ "$held" = present ] || continue
    for key in DeleteMarkers Versions; do
      listing="$(aws s3api list-object-versions --bucket "$bucket" --query "${key}[].[Key,VersionId]" --output text)"
      [ -z "$listing" ] || [ "$listing" = None ] || refuse "$bucket still holds versions or delete markers"
    done
  done
  active="$(active_rule_set)"
  if [ "$active" = "$rule_set" ] && [ "$prior" != "$rule_set" ]; then refuse "the receipt rule set $rule_set this rollout made active is still active"; fi
  pass "the test and mail buckets hold no version and no delete marker, and the receipt rule set is as it was before rollout $id"
}
r5() {
  local held="" listed address state
  if ! began W2; then pass "W2 never began; nothing to remove from state"; return; fi
  listed="$(sed -nE '/"resources":\[/{s/.*"resources":\[([^]]*)\].*/\1/p;q}' "$record" | tr -d '"' | tr ',' '\n')"
  state="$(tf state list)"
  while read -r address; do
    [ -n "$address" ] || continue
    if grep -qxF -- "${address%%\[*}" <<<"$listed"; then held="$held $address"; fi
  done <<<"$state"
  if [ -n "$held" ]; then
    echo "R5: state still holds${held}; remove them from code, then pilot-tf.sh plan and apply" >&2
    exit 1
  fi
  pass "state holds none of the resources W2 added"
}
r6() {
  local commit repo held
  if ! began W1; then pass "W1 never began; no image to delete"; return; fi
  commit="$(field W1 begin commit)"
  for repo in "${repos[@]}"; do
    held="$(probe ImageNotFoundException aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit")"
    if [ "$held" = present ]; then
      aws ecr batch-delete-image --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" >/dev/null
    fi
    held="$(probe ImageNotFoundException aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit")"
    [ "$held" = absent ] || refuse "$repo still holds $commit"
  done
  pass "no repository holds $commit"
}
rollback() {
  local r rc
  for r in R1 R2 R3 R4 R5 R6; do
    step="$r"
    set +e
    ( set -e; "${r,,}" )
    rc=$?
    set -e
    note "$r" rollback ",\"exit\":$rc"
    [ "$rc" = 0 ] || exit "$rc"
  done
}

case "$step" in
  W1) run w1 "$@" ;;
  W2) run w2 ;;
  W3) run w3 ;;
  W4) run w4 ;;
  W5) run w5 ;;
  W6) run w6 ;;
  W7) run w7 ;;
  W8) run w8 "$@" ;;
  W9) echo "W9 runs inside W8: Caddy asks for the certificate when the play starts it" >&2; exit 1 ;;
  rollback) rollback ;;
  *) echo "$usage" >&2; exit 1 ;;
esac

#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash curl date dig grep mktemp paste sed sort ssh shred stat; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/aws/pilot-rollout.sh <rollout id> W1 <commit> | W2 | W3 | W4 | W5 | W6 | W7 | W8 <commit> | rollback"
id="${1:?$usage}"
step="${2:?$usage}"
shift 2
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes, at most 40" >&2; exit 1; }
pilot_account=688090942172
default_account=361248982964
parent_zone=Z10157617EFPV9KWVD16
domain=pilot.fbatchex.com
repos=(fbx-exchange fbx-minio fbx-chrony fbx-front)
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

w1() {
  local commit="${1:?W1 needs the commit}" repo digest
  bash "$here/push-images.sh" "$commit" pilot
  for repo in "${repos[@]}"; do
    digest="$(aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || refuse "$repo has no image $commit"
  done
  pass "four digests for $commit"
}
w2() {
  tf apply
  local rc=0
  tf plan -detailed-exitcode >/dev/null || rc=$?
  [ "$rc" = 0 ] || refuse "pilot-tf.sh plan -detailed-exitcode exited $rc after the apply"
  pass "the plan is empty after the apply"
}
w3() {
  local want got batch ns
  want="$(tf output -json pilot_name_servers | tr -d '[]" ' | tr ',' '\n' | grep . | dots)"
  [ "$(grep -c . <<<"$want")" -ge 2 ] || refuse "terraform output pilot_name_servers holds no name servers"
  batch="$(mktemp)"
  {
    printf '{"Changes":[{"Action":"UPSERT","ResourceRecordSet":{"Name":"%s.","Type":"NS","TTL":300,"ResourceRecords":[' "$domain"
    while read -r ns; do printf '{"Value":"%s."}\n' "$ns"; done <<<"$want" | paste -sd, -
    printf ']}}]}\n'
  } > "$batch"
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
  bash "$here/ses-smtp-key.sh"
  local smtp="$config/pilot-ses-smtp.yml"
  [ -f "$smtp" ] && [ "$(stat -c %a "$smtp")" = 600 ] || refuse "$smtp is not there with mode 0600"
  pass "the SMTP file is there, mode 0600"
}
w7() {
  bash "$here/pilot-iam-check.sh"
  pass "every cross write is denied and only the four repositories pull"
}
host_state() {
  on_host sudo -n sh -s <<'HOST'
for p in /opt/fbx/phase /opt/fbx/state; do if [ -e "$p" ]; then echo "$p=true"; else echo "$p=false"; fi; done
if docker volume inspect fbx_postgres >/dev/null 2>&1; then echo fbx_postgres=true; else echo fbx_postgres=false; fi
HOST
}
w8() {
  local commit="${1:?W8 needs the commit}" ip got answer
  ip="$(tf output -raw exchange_public_ip)"
  got="$(dig +short "$domain" @1.1.1.1)"
  [ "$got" = "$ip" ] || refuse "$domain resolves to [$got], not the Elastic IP; the play would start Caddy before its name works"
  FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE=certification bash "$here/pilot-play.sh" "$commit"
  answer="$(curl -sS -o /dev/null -w '%{http_code} %{ssl_verify_result}' "https://$domain/")"
  [ "$answer" = "200 0" ] || refuse "https://$domain/ gives $answer, not 200 0"
  pass "https://$domain/ answers 200 with a verified certificate"
}

run() {
  local fn="$1" rc=0 extra=""
  shift
  case "$step" in
    W1 | W8) extra=",\"commit\":\"$1\"" ;;
    W2) extra=",\"resources\":[$(sed -nE 's/^resource "([a-z0-9_]+)" "([a-z0-9_]+)".*/"\1.\2"/p' "$here/terraform/pilot/stack.tf" | paste -sd, -)]" ;;
  esac
  if [ "$step" = W8 ]; then
    local state
    state="$(host_state)" || { echo "FAIL W8: could not read the host's state before the play" >&2; exit 1; }
    note W8 host ",\"phase_marker\":$(sed -n 's|^/opt/fbx/phase=||p' <<<"$state"),\"state_dir\":$(sed -n 's|^/opt/fbx/state=||p' <<<"$state"),\"postgres_volume\":$(sed -n 's|^fbx_postgres=||p' <<<"$state")"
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
  if [ "$(field W8 host state_dir)" != false ] || [ "$(field W8 host postgres_volume)" != false ]; then
    echo "R1: host state existed before rollout $id; not wiped; the owner decides" >&2
    exit 1
  fi
  on_host sudo -n /opt/fbx/deploy/pilot-wipe.sh
  on_host 'sudo -n sh -c "! systemctl is-active --quiet fbx-pilot && ! docker volume inspect fbx_postgres >/dev/null 2>&1 && [ ! -e /opt/fbx/state ]"' \
    || refuse "the host still runs fbx-pilot or holds fbx_postgres or /opt/fbx/state"
  pass "the host is wiped"
}
r2() {
  local user=fbx-pilot-ses-smtp key keys smtp="$config/pilot-ses-smtp.yml"
  if ! began W6; then pass "W6 never began; no key to revoke"; return; fi
  if aws iam get-user --user-name "$user" >/dev/null 2>&1; then
    keys="$(aws iam list-access-keys --user-name "$user" --query 'AccessKeyMetadata[].AccessKeyId' --output text)"
    for key in $keys; do
      aws iam update-access-key --user-name "$user" --access-key-id "$key" --status Inactive
      aws iam delete-access-key --user-name "$user" --access-key-id "$key"
    done
    [ -z "$(aws iam list-access-keys --user-name "$user" --query 'AccessKeyMetadata[].AccessKeyId' --output text)" ] || refuse "$user still holds a key"
  fi
  if [ -e "$smtp" ]; then shred -u "$smtp"; fi
  [ ! -e "$smtp" ] || refuse "$smtp is still there"
  pass "no SES SMTP key and no local SMTP file"
}
r3() {
  local set batch
  if ! began W3; then pass "W3 never began; no delegation to remove"; return; fi
  set="$(as_default route53 list-resource-record-sets --hosted-zone-id "$parent_zone" --query "ResourceRecordSets[?Name=='$domain.' && Type=='NS'] | [0]" --output json)"
  if [ "$set" != null ]; then
    batch="$(mktemp)"
    printf '{"Changes":[{"Action":"DELETE","ResourceRecordSet":%s}]}\n' "$set" > "$batch"
    as_default route53 change-resource-record-sets --hosted-zone-id "$parent_zone" --change-batch "file://$batch" >/dev/null
    rm -f "$batch"
  fi
  [ "$(as_default route53 list-resource-record-sets --hosted-zone-id "$parent_zone" --query "ResourceRecordSets[?Name=='$domain.' && Type=='NS'] | [0]" --output json)" = null ] \
    || refuse "the parent zone still delegates $domain"
  pass "the parent zone no longer delegates $domain; dig +short NS $domain @1.1.1.1 empties after the TTL"
}
r4() {
  local bucket now locked=0 latest="" key version until
  if ! began W2; then pass "W2 never began; no bucket to empty"; return; fi
  now="$(date -u +%s)"
  for bucket in "$(tf output -raw test_bucket)" "$(tf output -raw mail_bucket)"; do
    aws s3api head-bucket --bucket "$bucket" >/dev/null 2>&1 || continue
    if [ "$bucket" = "$(tf output -raw mail_bucket)" ] && [ "$(aws ses describe-active-receipt-rule-set --region us-east-1 --query Metadata.Name --output text)" != None ]; then
      aws ses set-active-receipt-rule-set --region us-east-1
    fi
    while read -r key version; do
      [ -n "$key" ] || continue
      until="$(aws s3api get-object-retention --bucket "$bucket" --key "$key" --version-id "$version" --query Retention.RetainUntilDate --output text 2>/dev/null || echo None)"
      if [ "$until" != None ] && [ "$(date -u -d "$until" +%s)" -gt "$now" ]; then
        locked=$((locked + 1))
        if [ -z "$latest" ] || [ "$(date -u -d "$until" +%s)" -gt "$(date -u -d "$latest" +%s)" ]; then latest="$until"; fi
        continue
      fi
      aws s3api delete-object --bucket "$bucket" --key "$key" --version-id "$version" >/dev/null
    done < <(aws s3api list-object-versions --bucket "$bucket" --query '[Versions,DeleteMarkers][].[Key,VersionId]' --output text | grep -v '^None$' || true)
  done
  if [ "$locked" -gt 0 ]; then
    echo "R4: $locked versions are locked until $latest; rerun rollback after it" >&2
    exit 3
  fi
  for bucket in "$(tf output -raw test_bucket)" "$(tf output -raw mail_bucket)"; do
    aws s3api head-bucket --bucket "$bucket" >/dev/null 2>&1 || continue
    [ -z "$(aws s3api list-object-versions --bucket "$bucket" --query '[Versions,DeleteMarkers][].[Key,VersionId]' --output text | grep -v '^None$' || true)" ] \
      || refuse "$bucket still holds versions or delete markers"
  done
  pass "the test and mail buckets hold no version and no delete marker"
}
r5() {
  local held listed
  if ! began W2; then pass "W2 never began; nothing to remove from state"; return; fi
  listed="$(sed -nE 's/.*"resources":\[([^]]*)\].*/\1/p' "$record" | head -1 | tr -d '"' | tr ',' '\n')"
  held="$(tf state list | while read -r address; do grep -qxF "${address%%\[*}" <<<"$listed" && echo "$address"; done || true)"
  if [ -n "$held" ]; then
    echo "R5: state still holds $(tr '\n' ' ' <<<"$held"); remove them from code, then pilot-tf.sh plan and apply" >&2
    exit 1
  fi
  pass "state holds none of the resources W2 added"
}
r6() {
  local commit repo err
  if ! began W1; then pass "W1 never began; no image to delete"; return; fi
  commit="$(field W1 begin commit)"
  for repo in "${repos[@]}"; do
    if aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" >/dev/null 2>&1; then
      aws ecr batch-delete-image --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" >/dev/null
    fi
    err="$(mktemp)"
    if aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" >/dev/null 2>"$err"; then rm -f "$err"; refuse "$repo still holds $commit"; fi
    grep -q ImageNotFoundException "$err" || { rm -f "$err"; refuse "$repo's describe-images failed for a reason other than ImageNotFoundException"; }
    rm -f "$err"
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

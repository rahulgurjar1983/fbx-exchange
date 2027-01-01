#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in awk aws base64 bash curl cut date dig gh git grep mktemp paste python3 sed sha256sum sort ssh shred stat tr; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/aws/pilot-rollout.sh <rollout id> W1 <commit> | W2 | W3 | W4 | W5 | W6 | W7 | W8 <commit> [input file] | W8R <commit> <input file> <what was done> | superseded <commit> <input file> <what was done> <later rollout id> <later input file> | rollback | probe | late [now] | unread | runs <commit> | page-state | all <commit> <input file> [--wait] | U1 .. U12, C2 <commit> <input file> | F3 <commit> <input file> [--wait] | close"
id="${1:?$usage}"
step="${2:?$usage}"
shift 2
for poll in FBX_PILOT_IO_EVERY FBX_PILOT_FOLLOW_EVERY; do
  [ -z "${!poll+x}" ] || [[ "${!poll}" =~ ^[1-9][0-9]*$ ]] || { echo "FAIL $step: $poll must be a positive whole number of seconds, not '${!poll}'" >&2; exit 1; }
done
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes, at most 40" >&2; exit 1; }
pilot_account=688090942172
default_account=361248982964
parent_zone=Z10157617EFPV9KWVD16
domain=pilot.fbatchex.com
repos=(fbx-exchange fbx-minio fbx-chrony fbx-front fbx-postgres)
declare -A image_var=([fbx-exchange]=FBX_EXCHANGE_IMAGE [fbx-minio]=FBX_MINIO_IMAGE [fbx-chrony]=FBX_CHRONY_IMAGE [fbx-front]=FBX_FRONT_IMAGE [fbx-postgres]=FBX_POSTGRES_IMAGE)
free_kb_min=3145728
backup_archive_after_days=2
backup_keep_newest=10
backup_archive_max_dirs=3
backup_archive_max_dirs_backlog=6
backup_backlog_gb=15
watch_wait_s=420
watch_every_s=10
io_avg60_max=20
io_calm_wait_s=300
io_calm_every_s=10
follow_every_s=30
f3_minutes=70
f3_after_hour_s=120
late_wait_s=1200
ready_wait_s=300
ready_every_s=5
before_age_max_s=7200
backup_rows_behind_max=60000
ssh_connect_s=30
ssh_alive_s=15
ssh_alive_count=4
outage_poll_s=0.5
outage_poll_timeout_s=2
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
rolldir="$config/pilot-rollout-$id"
case "$step" in
  probe | late | unread | runs | page-state) ;;
  *)
    touch "$record"
    chmod 600 "$record"
    ;;
esac

note() { printf '{"rollout":"%s","step":"%s","event":"%s","time":"%s"%s}\n' "$id" "$1" "$2" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${3:-}" >> "$record"; }
began() { grep -qF "\"step\":\"$1\",\"event\":\"begin\"" "$record"; }
has() { grep -qF "\"step\":\"$1\",\"event\":\"$2\"" "$record"; }
field() { grep -F "\"step\":\"$1\",\"event\":\"$2\"" "$record" | tail -1 | sed -nE "s/.*\"$3\":\"?([^\",}]*)\"?.*/\1/p"; }
tf() { bash "$here/pilot-tf.sh" "$@"; }
ask_terraform_once() {
  local file="$config/pilot-outputs.json"
  [ -z "${FBX_PILOT_OUTPUTS:-}" ] || return 0
  if ! tf output -json > "$file.new"; then return 1; fi
  mv "$file.new" "$file" || return 1
  export FBX_PILOT_OUTPUTS="$file"
}
on_host() {
  ssh -o UserKnownHostsFile="$config/pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -o IdentitiesOnly=yes \
    -o ConnectTimeout="$ssh_connect_s" -o ServerAliveInterval="$ssh_alive_s" -o ServerAliveCountMax="$ssh_alive_count" \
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
refuse() { echo "FAIL $step: $*" >&2; exit 1; }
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
  mkdir -p "$rolldir"
  chmod 700 "$rolldir"
  for repo in "${repos[@]}"; do
    digest="$(aws ecr describe-images --region us-east-1 --repository-name "$repo" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
    echo "${image_var[$repo]}=$(tf output -raw registry)/$repo@$digest"
  done | sort > "$rolldir/w1-images.env"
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
  on_host sudo -n sh -s < "$here/pilot-host-state.sh"
}
poll_live() {
  local out="$1" last="" code every="${FBX_PILOT_OUTAGE_EVERY:-$outage_poll_s}"
  while :; do
    code="$(curl -s -o /dev/null --max-time "$outage_poll_timeout_s" -w '%{http_code}' "https://$domain/v1/live" 2>/dev/null)" || true
    code="${code%% *}"
    code="${code:-000}"
    if [ "$code" != "$last" ]; then echo "$(date -u +%FT%T.%3NZ) live=$code" >> "$out"; last="$code"; fi
    sleep "$every"
  done
}
outage() {
  python3 -I "$here/rollout/outage.py" "$1" | tee -a "$1"
}
w8() {
  local commit="${1:?W8 needs the commit}" ip got signup=invited open_args=() input="${2:-}" from="" facts volumes
  if [ -n "${2:-}" ]; then
    from="$(python3 -I "$here/rollout/input.py" "$2" from)" || refuse "the input file $2 is not acceptable"
    signup="$(python3 -I "$here/rollout/input.py" "$2" sign_up)" || refuse "the input file $2 is not acceptable"
    for limit in book_open_max account_open_max account_order_max order_window; do
      named="$(python3 -I "$here/rollout/input.py" "$2" "$limit")" || refuse "the input file $2 is not acceptable"
      [ -z "$named" ] || open_args+=("$limit=$named")
    done
    for form in compressed_snapshots pruned_snapshots format3_switch format2_step; do
      named="$(python3 -I "$here/rollout/input.py" "$2" "$form")" || refuse "the input file $2 is not acceptable"
      [ -z "$named" ] || open_args+=("$form=$named")
    done
  fi
  if [ -n "$input" ]; then
    facts="$(host_script facts "$id")"
    readers_first "$facts"
    rules_first "$facts" "$from" "$commit"
    page_kept "$facts"
    if [ "$(python3 -I "$here/rollout/input.py" "$input" compressed_snapshots)" = true ]; then runs_from "$facts"; fi
  else
    volumes="$(on_host "sudo -n docker volume ls -q")" || refuse "the host's Docker did not list its Docker volumes, so W8 cannot tell whether it holds a journal; run W8 again once Docker answers"
    if grep -qxF fbx_postgres <<<"$volumes"; then
      facts="$(host_script facts "$id")"
      rules_first "$facts"
    fi
  fi
  hold
  if [ "$signup" = open ]; then
    done_ok U1 || refuse "the input opens sign-up and U1 has not passed: U1 refuses a host with custody listeners before anything changes"
    no_custody_listeners "$facts"
    open_args+=(invites_enforced=false)
  fi
  records_outage
  ip="$(tf output -raw exchange_public_ip)"
  got="$(dig +short "$domain" @1.1.1.1)"
  [ "$got" = "$ip" ] || refuse "$domain resolves to [$got], not the Elastic IP; the play would start Caddy before its name works"
  mkdir -p "$rolldir"
  chmod 700 "$rolldir"
  : > "$rolldir/w8-outage.txt"
  poll_live "$rolldir/w8-outage.txt" &
  w8_poller=$!
  trap 'if [ -n "${w8_poller:-}" ]; then kill "$w8_poller" 2>/dev/null || true; fi' EXIT
  FBX_PILOT_DOMAIN="$domain" FBX_PILOT_PHASE=certification bash "$here/pilot-play.sh" "$commit" ${open_args[@]+"${open_args[@]}"} 2>&1 | tee "$rolldir/w8.log"
  serving
  kill "$w8_poller" 2>/dev/null || true
  wait "$w8_poller" 2>/dev/null || true
  w8_poller=""
  outage "$rolldir/w8-outage.txt"
  if [ -z "$input" ]; then host_script lock drop "rollout-$id" >/dev/null; fi
  pass "https://$domain/ and https://$domain/v1/markets, through the front to the exchange, answer 200 with a verified certificate, and /v1/markets still does after RECORDS_OUTAGE ($outage_ms ms)"
}
records_outage() {
  local budget="$here/../../crates/fbx-budget/src/lib.rs"
  outage_ms="$(sed -nE 's/^pub const RECORDS_OUTAGE: Duration = ms\(([0-9_]+)\);$/\1/p' "$budget" | tr -d _)"
  [[ "$outage_ms" =~ ^[0-9]+$ ]] || refuse "$budget holds no RECORDS_OUTAGE in ms; $step cannot tell how long the exchange answers before its records check"
}
serving() {
  local answer wait_s every end url first
  wait_s="${FBX_PILOT_READY_WAIT:-$ready_wait_s}"
  every="${FBX_PILOT_READY_EVERY:-$ready_every_s}"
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
}
restart_reached() { [ -f "$rolldir/w8.log" ] && grep -qF 'RUNNING HANDLER [Restart the stack]' "$rolldir/w8.log"; }
ended_with() { grep -qE "\"step\":\"$1\",\"event\":\"end\",.*\"exit\":$2\}" "$record"; }
w8_again() {
  if done_ok W8 || ! restart_reached; then return 0; fi
  if done_ok W8R; then
    echo "FAIL W8: W8 of rollout $id failed at the stack's restart and W8R recorded its recovery by hand; its log and outage record are kept; run the same all command to go on" >&2
  else
    echo "FAIL W8: W8 of rollout $id reached the stack's restart and failed; a rerun would replace w8.log and w8-outage.txt with a play that changes nothing. Bring the stack back by hand if it is down (docs/pilot-runbook.md), write down what was done, then run: deploy/aws/pilot-rollout.sh $id W8R <commit> <input file> <that file>" >&2
  fi
  exit 44
}
w8r() {
  local file="${3:?W8R needs the file that says what was done}" facts line container repo want ref same down back failed handler skipped ran skipped_said net
  roll_args "$1" "$2"
  began W8 || refuse "W8 has not begun; there is nothing to recover"
  ! done_ok W8 || refuse "W8 passed; there is nothing to recover"
  restart_reached || refuse "W8's play did not reach the stack's restart; run W8 again"
  failed="$(python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" task --root "$root" --commit "$commit")" || refuse "W8R closes only a W8 whose play changed the input's tasks and failed at the stack's restart or at a task before or after it with the handler after it; the owner decides"
  handler="$(python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" handler --root "$root" --commit "$commit")" || refuse "W8's play does not say where the forced restart handler ran; the owner decides"
  skipped="$(python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" skipped --root "$root" --commit "$commit")" || refuse "W8's play does not say which tasks were skipped after its failure; the owner decides"
  case "$handler" in
    after) ran="the forced restart handler ran after it" ;;
    before) ran="the forced restart handler ran before it" ;;
    failed) ran="the forced restart handler failed, so the stack's restart did not complete" ;;
    *) refuse "W8's play names no result for the forced restart handler; the owner decides" ;;
  esac
  skipped_said="no task after the failure was recorded as skipped"
  if [ "$skipped" != "[]" ]; then
    skipped_said="skipped after the failure: $(python3 -I -c 'import json, sys; print(", ".join(json.load(sys.stdin)))' <<<"$skipped")"
  fi
  ! done_ok W8R || refuse "W8R already recorded the recovery; run the same all command to go on"
  [ -f "$file" ] && [ -s "$file" ] || refuse "$file is missing or empty; it says what was done to bring the stack back, with times"
  [ -s "$rolldir/w1-images.env" ] || refuse "W1 wrote no image list"
  records_outage
  facts="$(host_script facts "$id")"
  while read -r line; do
    grep -qxF "FACT image $line" <<<"$facts" || refuse "the host's host.env does not name W1's $line"
  done < "$rolldir/w1-images.env"
  net="$(net_image_for "$commit")"
  while read -r container repo; do
    if [ "$container" = fbx-net-1 ] && [ -n "$net" ]; then
      want="$net"
    else
      want="$(grep -F "/${repo}@" "$rolldir/w1-images.env" | cut -d= -f2-)"
    fi
    line="$(grep -F "FACT running ${container} " <<<"$facts" || true)"
    read -r _ _ _ ref same <<<"$line"
    [ -n "$want" ] && [ "${ref:-}" = "$want" ] && [ "${same:-}" = yes ] || refuse "${container} runs ${ref:-nothing} (image id matches: ${same:-no}), not W1's $want"
  done < <(running_pairs)
  serving
  back="$(date -u +%FT%T.%3NZ)"
  down="$(sed -nE 's/^([^ ]+) live=([0-9]+)$/\1 \2/p' "$rolldir/w8-outage.txt" | awk '$2 != "200" {print $1; exit}')"
  cp "$file" "$rolldir/w8-recovery.txt"
  chmod 600 "$rolldir/w8-recovery.txt"
  echo "OUTAGE /v1/live budget breached: down from ${down:-unseen}, not back by the end of W8; back by $back (W8R)" | tee -a "$rolldir/w8-outage.txt"
  note W8R recovered ",\"budget\":\"breached\",\"down_from\":\"${down:-unseen}\",\"back_by\":\"$back\",\"failed_task\":$(json_text "$failed"),\"handler\":$(json_text "$handler"),\"skipped\":$skipped,\"outstanding\":$(json_text "$failed"),\"recovery_sha256\":\"$(sha256sum < "$file" | cut -c1-64)\""
  pass "W8's failure at $failed is recorded as recovered by hand (w8-recovery.txt), the outage budget as breached; $ran; $skipped_said; $failed is still outstanding, so this is not a pass; the host runs W1's images and serves past RECORDS_OUTAGE ($outage_ms ms)"
}

running_pairs() {
  python3 -I -c 'import json, sys
for container, repo in json.load(open(sys.argv[1])).items():
    print(container, repo)' "$here/rollout/running.json"
}
net_image_for() { python3 -I "$here/rollout/release.py" "$root" "$1"; }

superseded() {
  local file="${3:?superseded needs the file that says what was done}" later="${4:?superseded needs the later rollout id}" later_input="${5:?superseded needs the input file of the later rollout}"
  local later_record line pinned_commit pinned_sha down w8_end later_pin failed handler skipped ran skipped_said
  roll_args "$1" "$2"
  ! has superseded closed || refuse "rollout $id is already closed as superseded"
  began W8 || refuse "W8 has not begun; there is nothing to close"
  ! done_ok W8 || refuse "W8 passed; close the rollout with all, not superseded"
  ! done_ok W8R || refuse "W8R recorded the recovery on this release's host; close the rollout with all"
  ! done_ok U12 || refuse "U12 has closed this rollout"
  restart_reached || refuse "W8's play did not reach the stack's restart; superseded closes only a W8 whose restart failed"
  failed="$(python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" task --root "$root" --commit "$commit")" || refuse "superseded closes only a W8 whose play changed the input's tasks and failed at the stack's restart or at a task before or after it with the handler after it; the owner decides"
  handler="$(python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" handler --root "$root" --commit "$commit")" || refuse "W8's play does not say where the forced restart handler ran; the owner decides"
  skipped="$(python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" skipped --root "$root" --commit "$commit")" || refuse "W8's play does not say which tasks were skipped after its failure; the owner decides"
  case "$handler" in
    after) ran="the forced restart handler ran after it" ;;
    before) ran="the forced restart handler ran before it" ;;
    failed) ran="the forced restart handler failed, so the stack's restart did not complete" ;;
    *) refuse "W8's play names no result for the forced restart handler; the owner decides" ;;
  esac
  skipped_said="no task after the failure was recorded as skipped"
  if [ "$skipped" != "[]" ]; then
    skipped_said="skipped after the failure: $(python3 -I -c 'import json, sys; print(", ".join(json.load(sys.stdin)))' <<<"$skipped")"
  fi
  [ -f "$file" ] && [ -s "$file" ] || refuse "$file is missing or empty; it says what was done to bring the stack back, with times"
  [[ "$later" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] && [ "$later" != "$id" ] || refuse "the later rollout id $later is not another rollout's id"
  later_record="$config/pilot-rollout-$later.jsonl"
  [ -s "$later_record" ] || refuse "rollout $later has no journal at $later_record"
  python3 -I "$here/rollout/input.py" "$later_input" >/dev/null || refuse "the later input file $later_input is not acceptable"
  line="$(grep -m1 -F '"event":"pinned"' "$later_record" || true)"
  pinned_commit="$(sed -nE 's/.*"commit":"([0-9a-f]{40})".*/\1/p' <<<"$line")"
  pinned_sha="$(sed -nE 's/.*"input_sha256":"([0-9a-f]{64})".*/\1/p' <<<"$line")"
  [ -n "$pinned_commit" ] && [ "$pinned_commit" != "$commit" ] || refuse "rollout $later is not pinned to another commit than $commit"
  [ "$pinned_sha" = "$(sha256sum "$later_input" | cut -c1-64)" ] || refuse "rollout $later is pinned to input sha256 ${pinned_sha:-none}, not $later_input's"
  [ "$(python3 -I "$here/rollout/input.py" "$later_input" from)" = "$commit" ] || refuse "rollout $later's input does not start from $commit"
  grep -qE '"step":"U1","event":"end",.*"exit":0\}' "$later_record" || refuse "rollout $later's U1 has not passed, so nothing proved the host ran $commit"
  grep -qE '"step":"(W8|W8R)","event":"end",.*"exit":0\}' "$later_record" || refuse "rollout $later's W8 has not passed and no W8R recorded it; the host has not moved on"
  w8_end="$(grep -F '"step":"W8","event":"end"' "$record" | tail -1 | sed -nE 's/.*"time":"([^"]+)".*/\1/p')"
  later_pin="$(sed -nE 's/.*"time":"([^"]+)".*/\1/p' <<<"$line")"
  [[ "$w8_end" =~ ^[0-9T:Z-]{20}$ && "$later_pin" =~ ^[0-9T:Z-]{20}$ ]] && [[ "$later_pin" > "$w8_end" ]] || refuse "rollout $later was pinned at ${later_pin:-unknown}, not after this W8 ended at ${w8_end:-unknown}; it cannot have moved the host on from this release"
  down="$(sed -nE 's/^([^ ]+) live=([0-9]+)$/\1 \2/p' "$rolldir/w8-outage.txt" 2>/dev/null | awk '$2 != "200" {print $1; exit}')"
  cp "$file" "$rolldir/w8-recovery.txt"
  chmod 600 "$rolldir/w8-recovery.txt"
  echo "OUTAGE /v1/live budget breached: down from ${down:-unseen}, not back by the end of W8; back time not measured by the tool (superseded by $later)" | tee -a "$rolldir/w8-outage.txt"
  {
    echo "Rollout $id: the pilot moved from $from to $commit, then on to $pinned_commit (rollout $later). Closed as superseded by $later: not a pass."
    echo "-- W8 failed at $failed; $ran; $skipped_said; $failed is still outstanding. The stack was recovered by hand; the outage budget was breached. What was done:"
    cat "$file"
    grep -h 'PLAY RECAP' -A1 "$rolldir/w8.log" || true
    echo "-- outage across W8, GET /v1/live from the operator box"; grep -h '^OUTAGE ' "$rolldir/w8-outage.txt" || true
    echo "-- not run in this rollout: U7 (comparison), U8 (routes), U9 (smoke), U10 (feedback), F3 (follow-up), U12 (release pull request)"
    echo "-- what the later rollout proved: $later's U1 ended 0 at $(grep -F '"step":"U1","event":"end"' "$later_record" | grep -F '"exit":0}' | tail -1 | sed -nE 's/.*"time":"([^"]+)".*/\1/p'): the host ran $commit's W1 images and pilot-release at $pinned_commit named $commit"
    echo "-- deploy/aws/pilot-release on origin/main: $(git -C "$root" show origin/main:deploy/aws/pilot-release 2>/dev/null || echo unreadable)"
  } > "$config/rollout-$id.txt"
  chmod 600 "$config/rollout-$id.txt"
  note superseded closed ",\"budget\":\"breached\",\"by\":\"$later\",\"by_commit\":\"$pinned_commit\",\"failed_task\":$(json_text "$failed"),\"handler\":$(json_text "$handler"),\"skipped\":$skipped,\"outstanding\":$(json_text "$failed"),\"recovery_sha256\":\"$(sha256sum < "$file" | cut -c1-64)\""
  echo "CLOSED superseded: rollout $id is closed as superseded by $later (exit 47), not a pass; the record is in $config/rollout-$id.txt" >&2
  return 47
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
  case "$before_play W8 U9 " in *" $step "*) not_declined ;; esac
  case "$step" in U* | C2 | F3 | W1 | W8 | W8R) ask_terraform_once || refuse "Terraform did not give its outputs" ;; esac
  case "$step" in
    W1 | W8) extra=",\"commit\":\"$1\"$(evidence "${1:?$step needs the commit}")" || exit 1 ;;
    U* | C* | F* | W8R | superseded) extra=",\"commit\":\"${1:?$step needs the commit}\",\"t\":$(date +%s)" ;;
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
  if [ "$rc" != 0 ]; then
    case "$step" in U6 | C2 | W8) if began U6; then stop_watcher; fi ;; esac
  fi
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

root="$(cd "$here/../.." && pwd)"
budget_integer() {
  local value
  value="$(sed -nE "s/^pub const $1: u(32|64) = ([0-9_]+);$/\\2/p" "$root/crates/fbx-budget/src/lib.rs" | tr -d _)"
  [[ "$value" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$value"
}
invoke_host_script() {
  local name="$1" statement lock rows tail copy wait io_max io_wait io_poll
  local -a options=() libraries=()
  shift
  case "$name" in
    backup | chain | facts | full_replay | pgstate | record | snapshots)
      libraries+=("$here/rollout/journal.sh")
      if ! statement="$(budget_millis HOST_ROLLOUT_JOURNAL_STATEMENT)" || ! lock="$(budget_millis HOST_ROLLOUT_JOURNAL_LOCK)" \
        || ! rows="$(budget_integer HOST_ROLLOUT_JOURNAL_ROWS)" || ! tail="$(budget_integer HOST_ROLLOUT_JOURNAL_TAIL_ROWS)" \
        || ! copy="$(budget_integer HOST_ROLLOUT_JOURNAL_COPY_ROWS)" || ! wait="$(budget_seconds HOST_ROLLOUT_DUMP_WAIT)"; then
        echo "FAIL: fbx-budget does not define every rollout journal bound" >&2
        return 1
      fi
      options=(env "FBX_ROLLOUT_JOURNAL_STATEMENT_MS=$statement"
               "FBX_ROLLOUT_JOURNAL_LOCK_MS=$lock" "FBX_ROLLOUT_JOURNAL_ROWS=$rows" "FBX_ROLLOUT_JOURNAL_TAIL_ROWS=$tail"
               "FBX_ROLLOUT_JOURNAL_COPY_ROWS=$copy" "FBX_ROLLOUT_DUMP_WAIT=$wait")
      ;;
    lock)
      wait="$(budget_seconds HOST_ROLLOUT_DUMP_WAIT)" || { echo "FAIL: fbx-budget does not define HOST_ROLLOUT_DUMP_WAIT" >&2; return 1; }
      options=(env "FBX_ROLLOUT_DUMP_WAIT=$wait")
      ;;
  esac
  case "$name" in
    backup | full_replay | prepull | prune | archive)
      libraries+=("$here/rollout/heavy.sh")
      if ! io_max="$(budget_integer HOST_ROLLOUT_IO_AVG10_MAX)" || ! io_wait="$(budget_millis HOST_ROLLOUT_IO_WAIT)" \
        || ! io_poll="$(budget_millis HOST_ROLLOUT_IO_POLL)"; then
        echo "FAIL: fbx-budget does not define every rollout IO pressure bound" >&2
        return 1
      fi
      if [ "${#options[@]}" = 0 ]; then options=(env); fi
      options+=("FBX_ROLLOUT_IO_AVG10_MAX=$io_max" "FBX_ROLLOUT_IO_WAIT_MS=$io_wait" "FBX_ROLLOUT_IO_POLL_MS=$io_poll")
      ;;
  esac
  if [ "${#libraries[@]}" -gt 0 ]; then
    cat "${libraries[@]}" "$here/rollout/host/$name.sh" | on_host sudo -n "${options[@]}" bash -s -- "$@"
  else
    on_host sudo -n ${options[@]+"${options[@]}"} bash -s -- "$@" < "$here/rollout/host/$name.sh"
  fi
}
host_script() {
  local name="$1" out
  shift
  out="$(invoke_host_script "$name" "$@")" || { printf '%s\n' "$out" >&2; refuse "the host's $name.sh exited non-zero"; }
  [ "$(tail -n 1 <<<"$out")" = DONE ] || { printf '%s\n' "$out" >&2; refuse "the host's $name.sh did not finish: its last line is not DONE"; }
  printf '%s\n' "$out"
}
hold() {
  not_declined
  host_script lock take "rollout-$id" >/dev/null
}
stop_watcher() {
  local dir="/var/tmp/fbx-$id"
  on_host "sudo -n sh -c 'test ! -f $dir/watch.sh || bash $dir/watch.sh stop'" >/dev/null \
    || echo "$step: could not stop the watcher on the host; it stops by itself after watch_armed_max_s (deploy/aws/rollout/host/watch.sh)" >&2
}
pin() {
  local commit="$1" input_sha="$2" line pinned_commit pinned_sha other
  if has all live-closing; then refuse "rollout $id closed after W8 passed; start a new rollout id"; fi
  line="$(grep -m1 -F '"event":"pinned"' "$record" || true)"
  if [ -z "$line" ]; then
    [ -n "$input_sha" ] || return 0
    other="$(sed -nE 's/.*"commit":"([0-9a-f]+)".*/\1/p' "$record" | grep -vxF "$commit" | head -1 || true)"
    if [ -n "$other" ]; then
      echo "FAIL $step: rollout $id already ran commit $other; this run gives commit $commit; start a new rollout id" >&2
      exit 42
    fi
    note pin pinned ",\"commit\":\"$commit\",\"input_sha256\":\"$input_sha\""
    return 0
  fi
  pinned_commit="$(sed -nE 's/.*"commit":"([0-9a-f]+)".*/\1/p' <<<"$line")"
  pinned_sha="$(sed -nE 's/.*"input_sha256":"([0-9a-f]+)".*/\1/p' <<<"$line")"
  if [ "$commit" != "$pinned_commit" ] || { [ -n "$input_sha" ] && [ "$input_sha" != "$pinned_sha" ]; }; then
    echo "FAIL $step: rollout $id is pinned to commit $pinned_commit and input sha256 $pinned_sha; this run gives commit $commit and input sha256 ${input_sha:-none}; a resumed run takes the same commit and input, another takes a new rollout id" >&2
    exit 42
  fi
}
extra_args() {
  local allow="$1"
  shift
  [ "$#" -le 2 ] && return 0
  [ "$allow" = wait ] && [ "$#" = 3 ] && [ "$3" = --wait ] && return 0
  refuse "only --wait may follow the input file, and only on all and F3; got: ${*:3}"
}
pin_roll() {
  local commit="${1:?$step needs the commit}" input="${2:?$step needs the input file}"
  [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || refuse "$commit is not a full 40-hex commit"
  python3 -I "$here/rollout/input.py" "$input" >/dev/null || refuse "the input file $input is not acceptable"
  pin "$commit" "$(sha256sum "$input" | cut -c1-64)"
}
roll_args() {
  commit="${1:?$step needs the commit}"
  input="${2:?$step needs the input file}"
  [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || refuse "$commit is not a full 40-hex commit"
  python3 -I "$here/rollout/input.py" "$input" >/dev/null || refuse "the input file $input is not acceptable"
  from="$(python3 -I "$here/rollout/input.py" "$input" from)"
  mkdir -p "$rolldir"
  chmod 700 "$rolldir"
}
wait_io_calm() {
  local proc="${FBX_PILOT_PROC:-/proc}" every="${FBX_PILOT_IO_EVERY-$io_calm_every_s}" wait_s="${FBX_PILOT_IO_WAIT:-$io_calm_wait_s}" end io
  end=$(( $(date +%s) + wait_s ))
  while :; do
    io="$(sed -nE 's/^some .*avg60=([0-9.]+).*/\1/p' "$proc/pressure/io")"
    [ -n "$io" ] || return 0
    awk -v v="$io" -v m="$io_avg60_max" 'BEGIN { exit !(v < m) }' && return 0
    [ "$(date +%s)" -lt "$end" ] || return 0
    echo "io pressure avg60 is $io, not under $io_avg60_max; waiting for the build's own load to fall"
    sleep "$every"
  done
}
digest_of() {
  local want err rc=0
  err="$(mktemp)"
  want="$(aws ecr describe-images --region us-east-1 --repository-name "$1" --image-ids "imageTag=$2" --query 'imageDetails[0].imageDigest' --output text 2>"$err")" || rc=$?
  if [ "$rc" != 0 ]; then
    if grep -qF ImageNotFoundException "$err"; then rm -f "$err"; printf 'absent\n'; return 0; fi
    echo "FAIL $step: ECR did not answer for $1 at $2 (exit $rc): $(tr '\n' ' ' < "$err" | cut -c1-300)" >&2
    rm -f "$err"
    exit 1
  fi
  rm -f "$err"
  [[ "$want" =~ ^sha256:[0-9a-f]{64}$ ]] || refuse "ECR's answer for $1 at $2 is not a digest: ${want:-empty}"
  printf '%s\n' "$want"
}
sign_up_of() { python3 -I "$here/rollout/input.py" "$1" sign_up; }
fact_of() { sed -nE "s/^FACT $2 (.*)$/\1/p" <<<"$1" | head -1; }
no_custody_listeners() {
  local listeners
  listeners="$(fact_of "$1" listen_settings)"
  [ "$listeners" = none ] || refuse "the input opens sign-up, but the host runs custody listeners (listen_settings: ${listeners:-missing}); pilot-play.sh refuses open sign-up with custody keys and there is no decision to allow it"
}
readers_marker=SNAPSHOT_COMPRESSED_BYTES_MAX
holds_readers() { git -C "$root" grep -qE "^pub const $readers_marker:" "$1" -- crates/fbx-budget/src/lib.rs 2>/dev/null; }
readers_first() {
  local line
  line="$(fact_of "$1" compressed_snapshots)"
  case "$line" in true | unset) ;; *) refuse "the host does not say whether its exchange writes compressed snapshots (compressed_snapshots: ${line:-missing})" ;; esac
  if [ -n "${input:-}" ] && [ "$(python3 -I "$here/rollout/input.py" "$input" compressed_snapshots)" = true ]; then
    holds_readers "$from" || refuse "the input turns compressed snapshots on, but the release running before this rollout, $from, does not hold the .z readers (no $readers_marker in its crates/fbx-budget/src/lib.rs); roll out a release with them first (plan 1zz 5.1)"
    holds_readers "$commit" || refuse "the input turns compressed snapshots on, but $commit does not hold the .z readers (no $readers_marker in its crates/fbx-budget/src/lib.rs)"
  fi
  if [ "$line" = true ]; then
    holds_readers "$commit" || refuse "the host writes compressed snapshots, but $commit does not hold the .z readers (no $readers_marker in its crates/fbx-budget/src/lib.rs), so it could not start from them"
  fi
  switch_readers_first "$1"
}
switch_marker=SNAPSHOT_SWITCH_READERS
holds_switch_readers() { git -C "$root" grep -qE "^pub const $switch_marker:" "$1" -- crates/fbx-journal/src/kinds.rs 2>/dev/null; }
switch_readers_first() {
  local pruned newest position
  pruned="$(fact_of "$1" pruned_snapshots)"
  newest="$(fact_of "$1" newest_snapshot_format)"
  position="$(fact_of "$1" backup_position)"
  if [ -n "${input:-}" ] && [ "$(python3 -I "$here/rollout/input.py" "$input" pruned_snapshots)" = true ]; then
    case "$pruned" in true | unset) ;; *) refuse "the host does not say whether its exchange prunes snapshots (pruned_snapshots: ${pruned:-missing})" ;; esac
    [[ "$newest" =~ ^([0-9]+|none)$ ]] || refuse "the host does not say which encoding its newest snapshot record has (newest_snapshot_format: ${newest:-missing})"
    [ "$position" = primary ] || refuse "the input turns pruned snapshots on, but the exchange takes its verified position from the verifier or an unreported source (backup_position: ${position:-missing}); the verifier's release is not reported to this rollout, so it cannot be shown to read the switch (plan 1zz S2b row 5)"
    holds_switch_readers "$from" || refuse "the input turns pruned snapshots on, but the release running before this rollout, $from, does not hold the switch readers (no $switch_marker in its crates/fbx-journal/src/kinds.rs); roll out a release with them first (plan 1zz S2b row 5)"
    holds_switch_readers "$commit" || refuse "the input turns pruned snapshots on, but $commit does not hold the switch readers (no $switch_marker in its crates/fbx-journal/src/kinds.rs)"
  fi
  if [ "$pruned" = true ]; then
    holds_switch_readers "$commit" || refuse "the host prunes snapshots, but $commit does not hold the switch readers (no $switch_marker in its crates/fbx-journal/src/kinds.rs), so it could not read the journal once it switched"
  fi
  if [ "$newest" = 5 ]; then
    holds_switch_readers "$commit" || refuse "the host's journal holds the switch (its newest snapshot record is encoding 5), but $commit does not hold the switch readers (no $switch_marker in its crates/fbx-journal/src/kinds.rs), so it could not read it"
  fi
}
states_marker=EXECUTION_STATES_BEFORE
holds_states() { git -C "$root" grep -qE "^pub\(crate\) const $states_marker: .*\"ambiguous\"" "$1" -- crates/fbx-server/src/encoding4.rs 2>/dev/null; }
full_replay() {
  local release="$1" registry="$2" pilots="$3" want image out verdict said
  want="$(digest_of fbx-exchange "$release")"
  [ "$want" != absent ] || refuse "the host holds pilot-rules generations ($pilots), but ECR holds no fbx-exchange image for $release, so its full replay of the host journal cannot run (plan 1zzc section 8, condition 2)"
  image="$registry@$want"
  out="$(host_script full_replay "$id" "$image" "$release")" || refuse "the host holds pilot-rules generations ($pilots), but the full replay of the host journal by $release's exchange image $image did not run to a verdict (plan 1zzc section 8, condition 2)"
  verdict="$(sed -nE "s/^FACT full_replay $release (ok|refused)$/\1/p" <<<"$out" | tail -n 1)"
  said="$(sed -nE 's/^REPLAY_SAID (.*)$/\1/p' <<<"$out" | tail -n 1)"
  [ "$verdict" = ok ] || refuse "the host holds pilot-rules generations ($pilots), but $release's exchange image $image did not replay the host journal in full from its launch (${verdict:-no verdict for $release}: ${said:-nothing said}) (plan 1zzc section 8, condition 2)"
  echo "$step: $release's exchange image $image replayed a copy of the host journal in full from its launch: $said"
}
rules_first() {
  local rules count pilots others=" " repo tag kind var ref name from_digest commit_digest registry release
  rules="$(fact_of "$1" journal_rules)"
  count="$(fact_of "$1" ambiguous_not_paid)"
  [[ "$rules" =~ ^[0-9a-f]{32}:(test|pilot)(,[0-9a-f]{32}:(test|pilot))*$ ]] || refuse "the host does not say which rules every journal generation follows (journal_rules: ${rules:-missing or empty}); only test and pilot are read, and nothing else is taken as test (plan 1zzc section 8)"
  [[ "$count" =~ ^(0|[1-9][0-9]*)$ ]] || refuse "the host does not say how many not_paid resolutions of an ambiguous withdrawal its pilot-rules generations hold (ambiguous_not_paid: ${count:-missing or empty}) (plan 1zzc section 8)"
  pilots="$(tr ',' '\n' <<<"$rules" | sed -nE 's/^([0-9a-f]{32}):pilot$/\1/p' | paste -sd, -)"
  [ -n "$pilots" ] || return 0
  [ "$count" = 0 ] || refuse "the host's pilot-rules generations $pilots hold $count not_paid resolution(s) of an ambiguous withdrawal, which plan 1zzc refuses; the owner decides (plan 1zzc section 8)"
  [ -n "$from" ] || refuse "the host holds pilot-rules generations ($pilots), and W8 without an input file names no rollback target whose capability marker it could check; run W8 with the rollout's input file (plan 1zzc section 8)"
  holds_states "$from" || refuse "the host holds pilot-rules generations ($pilots), but the rollback target $from does not hold the capability marker $states_marker with ambiguous in its crates/fbx-server/src/encoding4.rs, so it could not read them back (plan 1zzc section 8)"
  holds_states "$commit" || refuse "the host holds pilot-rules generations ($pilots), but $commit does not hold the capability marker $states_marker with ambiguous in its crates/fbx-server/src/encoding4.rs (plan 1zzc section 8)"
  for repo in "${repos[@]}"; do [ "$repo" = fbx-exchange ] || others+="${image_var[$repo]} "; done
  while read -r tag kind var; do
    [ "$tag $kind" = "FACT image" ] || continue
    name="${var%%=*}"
    case "$others" in *" $name "*) continue ;; esac
    ref="${var#*=}"
    repo="${ref%@*}"
    repo="${repo##*/}"
    from_digest="$(digest_of "$repo" "$from")"
    commit_digest="$(digest_of "$repo" "$commit")"
    [ "${ref##*@}" = "$from_digest" ] || [ "${ref##*@}" = "$commit_digest" ] || refuse "the host holds pilot-rules generations ($pilots), but its writer image $name is ${ref##*@}, neither $from's nor $commit's $repo image, so this rollout cannot show it holds the capability marker $states_marker (plan 1zzc section 8)"
  done <<<"$1"
  registry="$(sed -nE 's/^FACT image FBX_EXCHANGE_IMAGE=([a-z0-9][a-z0-9.:/-]*\/fbx-exchange)@sha256:[0-9a-f]{64}$/\1/p' <<<"$1" | head -n 1)"
  [ -n "$registry" ] || refuse "the host holds pilot-rules generations ($pilots), but its FBX_EXCHANGE_IMAGE is not an fbx-exchange image named by its digest, so this rollout cannot name the images whose full replay it needs (plan 1zzc section 8, condition 2)"
  shift
  [ "$#" -gt 0 ] || refuse "the host holds pilot-rules generations ($pilots), and no release's full replay was asked for (plan 1zzc section 8, condition 2)"
  for release in "$@"; do full_replay "$release" "$registry" "$pilots"; done
}
runs_from() {
  local repo want line container ref same known=" " tag kind var rest page net
  for repo in "${repos[@]}"; do known+="${image_var[$repo]} "; done
  while read -r tag kind var rest; do
    [ "$tag $kind" = "FACT image" ] || continue
    case "$known" in
      *" ${var%%=*} "*) ;;
      *) refuse "the host's host.env names an image variable this rollout does not know: ${var%%=*}; add it to repos and image_var, or remove it from host.env" ;;
    esac
  done <<<"$1"
  for repo in "${repos[@]}"; do
    line="$(grep -F "FACT image ${image_var[$repo]}=" <<<"$1" || true)"
    want="$(digest_of "$repo" "$from")"
    if [ "$want" = absent ]; then
      [ -z "$line" ] || refuse "live is not the release $from: the host names ${image_var[$repo]} as ${line##*@}, but ECR holds no $from image for $repo"
      continue
    fi
    [ -n "$line" ] || refuse "live is not the release $from: the host does not name ${image_var[$repo]}, so $repo is new to it, but ECR holds $want for $repo at $from"
    [ "${line##*@}" = "$want" ] || refuse "live is not the release $from: the host's ${image_var[$repo]} is ${line##*@}, ECR has $want for $repo"
  done
  page="$(fact_of "$1" page_image)"
  net="$(net_image_for "$from")"
  while read -r container repo; do
    line="$(grep -F "FACT running ${container} " <<<"$1" || true)"
    read -r _ _ _ ref same <<<"$line"
    if [ "$container" = fbx-net-1 ] && [ -n "$net" ]; then
      [ "$ref" = "$net" ] && [ "$same" = yes ] || refuse "live is not the release $from: $container runs ${ref:-nothing} (image id matches: ${same:-no}), expected $net"
      continue
    fi
    want="$(digest_of "$repo" "$from")"
    [ "$want" != absent ] || continue
    if [ "$container" = fbx-front-1 ] && [ -n "$page" ]; then want="${page##*@}"; fi
    [ "${ref##*@}" = "$want" ] && [ "${same:-}" = yes ] || refuse "live is not the release $from: ${container} runs ${ref:-nothing} (image id matches: ${same:-no}), ECR has $want for $repo"
  done < <(running_pairs)
}
page_task="A rollout runs its own front image, so no page release outlives it"
page_kept() {
  local page image listed
  page="$(fact_of "$1" page_commit)"
  image="$(fact_of "$1" page_image)"
  listed="$(python3 -I -c 'import json, sys; print("yes" if sys.argv[2] in json.loads(sys.argv[1]) else "no")' "$(python3 -I "$here/rollout/input.py" "$input" expected_changed_tasks)" "$page_task")"
  if [ -z "$page$image" ]; then
    [ "$listed" = no ] || refuse "the host runs no page release (no /opt/fbx/page.env), so the play reports the task \"$page_task\" unchanged; remove it from the input's expected_changed_tasks"
    return 0
  fi
  [ "$listed" = yes ] || refuse "the host runs a page release (/opt/fbx/page.env), so the play removes it and reports the task \"$page_task\" changed; add it to the input's expected_changed_tasks, or U7 fails after the restart"
  [[ "$page" =~ ^[0-9a-f]{40}$ ]] || refuse "the host's /opt/fbx/page.env names no page commit (page_commit: ${page:-empty}); the owner decides"
  [ "$(digest_of fbx-front "$page")" = "${image##*@}" ] || refuse "the host's /opt/fbx/page.env names $image, which is not ECR's fbx-front image for its page commit $page; the owner decides"
  git -C "$root" merge-base --is-ancestor "$page" "$commit" 2>/dev/null || refuse "the pilot's page runs $page (a page release, /opt/fbx/page.env), which $commit does not hold: this rollout would put an older page back; roll out a commit that holds it"
  echo "$step: the pilot's page runs $page (a page release); $commit holds it, so the play's own front image replaces it with a page at least as new"
}
u1() {
  local facts said
  roll_args "$@"
  [ -z "$(git -C "$root" status --porcelain)" ] || refuse "the checkout has changes; the rollout runs a clean checkout"
  [ "$(git -C "$root" rev-parse HEAD)" = "$commit" ] || refuse "HEAD is not $commit; check it out first"
  git -C "$root" fetch -q origin || refuse "git fetch origin failed"
  if [ -n "${FBX_PILOT_RELEASE:-}" ]; then
    git -C "$root" merge-base --is-ancestor "$commit" origin/main || refuse "$commit is not on main"
  else
    [ -z "$(git -C "$root" rev-list "$commit..origin/main")" ] || refuse "main has moved past $commit; re-read the diff and rehearse what main now holds"
  fi
  evidence "$commit" >/dev/null
  if [ -n "${FBX_PILOT_RELEASE:-}" ]; then
    [[ "$FBX_PILOT_RELEASE" =~ ^[0-9a-f]{40}$ ]] || refuse "FBX_PILOT_RELEASE is '$FBX_PILOT_RELEASE', not a full 40-hex commit"
    [ "$FBX_PILOT_RELEASE" = "$from" ] || refuse "FBX_PILOT_RELEASE, the release GitHub's pilot deployments record, is $FBX_PILOT_RELEASE, not the input's from, $from"
  else
    [ "$(git -C "$root" show "$commit:deploy/aws/pilot-release")" = "$from" ] || refuse "deploy/aws/pilot-release at $commit does not name the input's from, $from"
  fi
  said="$(python3 -I "$here/rollout/tasks.py" "$input" "$commit" 2>&1)" || refuse "the input's expected_changed_tasks do not match the diff from $from to $commit: $(tr '\n' ' ' <<<"$said")"
  facts="$(host_script facts "$id")"
  readers_first "$facts"
  rules_first "$facts" "$from"
  page_kept "$facts"
  if [ "$(sign_up_of "$input")" = open ]; then
    no_custody_listeners "$facts"
  fi
  runs_from "$facts"
  while read -r tag excepted; do
    [ "$tag" = EXCEPTED ] || continue
    echo "U1 does not judge the task $(python3 -I -c 'import json, sys; e = json.loads(sys.argv[1]); print(json.dumps(e["task"]), "because", e["reason"])' "$excepted") (expected_task_exceptions)"
    note U1 exception ",\"excepted\":$excepted"
  done <<<"$said"
  hold
  pass "the checkout is clean at $commit, CI evidence is yes, and the host runs $from"
}
u2() {
  local name
  roll_args "$@"
  mkdir -p "$rolldir/before"
  for name in pgstate record settings sessions snapshots; do
    host_script "$name" > "$rolldir/before/$name.txt"
  done
  host_script facts "$id" > "$rolldir/before/facts.txt"
  head="$(sed -nE 's/^J_HEAD ([0-9]+) .*/\1/p' "$rolldir/before/record.txt")"
  [[ "$head" =~ ^[0-9]+$ ]] || refuse "the host's record names no journal head"
  host_script chain "$((head > 1000 ? head - 1000 : 1))" > "$rolldir/before/chain.txt"
  AWS_PROFILE=fbx-pilot aws cloudwatch describe-alarms --region us-east-1 --query "MetricAlarms[?StateValue=='ALARM'].AlarmName" --output text > "$rolldir/alarms-before.txt"
  pass "the host's journal, identities, orders, sessions, settings and snapshots are on record in $rolldir/before"
}
u3() {
  local kb out disk backups images first=()
  roll_args "$@"
  hold
  disk="$(host_script disk)"
  kb="$(sed -nE 's/^DISK_AVAIL_KB ([0-9]+)$/\1/p' <<<"$disk")"
  [[ "$kb" =~ ^[0-9]+$ ]] || refuse "the host gave no free disk figure"
  if [ "$kb" -le "$free_kb_min" ]; then
    backups="$(sed -nE 's/^BACKUPS_KB ([0-9a-z]+) COUNT ([0-9a-z]+)$/backups hold \1 KB in \2 directories/p' <<<"$disk")"
    images="$(sed -nE 's/^IMAGES_KB ([0-9a-z]+) COUNT ([0-9a-z]+)$/images hold \1 KB in \2 images/p' <<<"$disk")"
    refuse "the host has $kb KB free, under $free_kb_min KB, which the backup needs; the two biggest users of the disk: ${backups:-backups hold an unknown size}, ${images:-images hold an unknown size}"
  fi
  if [ "$(python3 -I "$here/rollout/input.py" "$input" first_backup)" = True ]; then first=(first_backup); fi
  out="$(host_script backup "$id" run "${first[@]}")"
  printf '%s\n' "$out" > "$rolldir/backup.txt"
  ! grep -q 'BACKUP_CHECK .* FAIL' <<<"$out" || refuse "a backup check failed: $(grep 'BACKUP_CHECK .* FAIL' <<<"$out" | head -1)"
  [ "$(grep -c 'BACKUP_CHECK .* ok' <<<"$out")" -ge 6 ] || refuse "the backup reported fewer than six passing checks"
  grep -qE '^BACKUP_DONE .* last [0-9]+ ' <<<"$out" || refuse "the backup did not report BACKUP_DONE with its last row"
  pass "$(grep '^BACKUP_DONE ' <<<"$out")"
}
stale() {
  if began W8; then echo "FAIL $step: $*; run U2 and U3 again (pilot-rollout.sh $id U2 <commit> <input>, then U3), then the same all command" >&2; exit 43; fi
  echo "FAIL $step: $*; start a new rollout id, whose U2 and U3 take a new before-record and backup (all does not resume a rollout it declined)" >&2
  exit 43
}
c2() {
  local u2 age last out head snap behind
  roll_args "$@"
  u2="$(grep -F '"step":"U2","event":"begin"' "$record" | tail -1 | sed -nE 's/.*"t":([0-9]+).*/\1/p')"
  [[ "$u2" =~ ^[0-9]+$ ]] || refuse "U2 has not begun, so there is no before-record"
  age=$(( $(date +%s) - u2 ))
  [ "$age" -le "$before_age_max_s" ] || stale "the before-record is $age s old, over before_age_max_s ($before_age_max_s s)"
  last="$(sed -nE 's/^BACKUP_DONE .* last ([0-9]+) .*/\1/p' "$rolldir/backup.txt" 2>/dev/null || true)"
  [[ "$last" =~ ^[0-9]+$ ]] || refuse "U3's backup names no last row"
  out="$(host_script snapshots)"
  head="$(sed -nE 's/^HEAD ([0-9]+)$/\1/p' <<<"$out")"
  snap="$(sed -nE 's/^NEWEST_SNAPSHOT seq ([0-9]+) .*/\1/p' <<<"$out")"
  [[ "$head" =~ ^[0-9]+$ && "$snap" =~ ^[0-9]+$ ]] || refuse "the host gave no journal head and newest snapshot"
  behind=$((head - last))
  [ "$behind" -le "$backup_rows_behind_max" ] || stale "the journal head $head is $behind rows past the backup's last row $last, over backup_rows_behind_max ($backup_rows_behind_max)"
  host_script facts "$id" > "$rolldir/before/facts-preplay.txt"
  pass "the before-record is $age s old, the journal head is $behind rows past the backup, and the start replays $((head - snap)) rows after the newest snapshot"
}
u4() {
  local out refs=() repo net
  roll_args "$@"
  hold
  [ -s "$rolldir/w1-images.env" ] || refuse "W1 wrote no image list"
  while read -r repo; do refs+=("${repo#*=}"); done < "$rolldir/w1-images.env"
  [ "${#refs[@]}" = "${#repos[@]}" ] || refuse "W1's image list does not hold one image for each of the ${#repos[@]} repositories"
  net="$(net_image_for "$commit")"
  if [ -n "$net" ]; then refs+=("$net"); fi
  out="$(host_script prepull "${refs[@]}")" || { echo "$out" >&2; refuse "the host could not pull every image"; }
  [ "$(grep -c 'present=1$' <<<"$out")" = "${#refs[@]}" ] || refuse "not every image is present on the host after the pull: $out"
  pass "the ${#refs[@]} release images are on the host"
}
u6() {
  local f dir="/var/tmp/fbx-$id"
  roll_args "$@"
  hold
  stop_watcher
  on_host "sudo -n mkdir -p $dir && sudo -n chmod 700 $dir"
  for f in warm.sh watch.sh; do on_host "sudo -n tee $dir/$f >/dev/null" < "$here/rollout/host/$f"; done
  on_host "sudo -n bash $dir/warm.sh measure" > "$rolldir/warm-before.txt"
  [ "$(tail -n 1 "$rolldir/warm-before.txt")" = DONE ] || refuse "warm.sh measure did not finish"
  on_host "sudo -n sh -c 'cd $dir && nohup setsid bash watch.sh >/dev/null 2>&1 < /dev/null &'"
  pass "warm.sh and watch.sh are on the host and the watcher is armed"
}
served() {
  local started
  started="$(fact_of "$1" serve_started)"
  [ -n "$started" ] && [ "$started" = "$(fact_of "$1" exchange_started)" ]
}
u7() {
  local name facts end every="${FBX_PILOT_WATCH_EVERY:-$watch_every_s}" wait_s="${FBX_PILOT_WATCH_WAIT:-$watch_wait_s}" head code stamp
  roll_args "$@"
  has W8 end || refuse "W8 has not ended"
  done_ok W8 || done_ok W8R || refuse "W8 failed and W8R has not recorded a recovery by hand; nothing after a failed W8 can pass"
  mkdir -p "$rolldir/after"
  end=$(( $(date +%s) + wait_s ))
  local before_facts before_started
  before_facts="$(cat "$rolldir/before/facts.txt" 2>/dev/null || true)"
  before_started="$(fact_of "$before_facts" exchange_started)"
  while :; do
    facts="$(host_script facts "$id")"
    if [ -n "$before_started" ] && [ "$(fact_of "$facts" exchange_started)" = "$before_started" ]; then
      stop_watcher
      break
    fi
    if [ "$(fact_of "$facts" watch_done)" = 1 ] || served "$facts"; then break; fi
    [ "$(date +%s)" -lt "$end" ] || break
    sleep "$every"
  done
  if [ -f "$rolldir/after/taken" ]; then
    stamp="$(date -u +%Y%m%dT%H%M%SZ)"
    echo "U7 runs again: facts.sh and the sign-up probe are taken again; the after-record of $(cat "$rolldir/after/taken") (record, settings, pgstate, sessions, snapshots, chain) is kept"
    if [ -f "$rolldir/after/facts.txt" ]; then cp "$rolldir/after/facts.txt" "$rolldir/after/facts-$stamp.txt"; fi
    if [ -f "$rolldir/signup-after.txt" ]; then cp "$rolldir/signup-after.txt" "$rolldir/signup-after-$stamp.txt"; fi
    if [ -f "$rolldir/compare.txt" ]; then cp "$rolldir/compare.txt" "$rolldir/compare-$stamp.txt"; fi
  fi
  printf '%s\n' "$facts" > "$rolldir/after/facts.txt"
  python3 -I "$root/check/pilot_signup_$(case "$(sign_up_of "$input")" in open) echo open ;; *) echo closed ;; esac).py" "https://$domain" > "$rolldir/signup-after.txt" 2>&1 || true
  if [ ! -f "$rolldir/after/taken" ]; then
    for name in record settings pgstate sessions snapshots; do
      host_script "$name" > "$rolldir/after/$name.txt"
    done
    head="$(sed -nE 's/^J_HEAD ([0-9]+) .*/\1/p' "$rolldir/before/record.txt")"
    host_script chain "$((head > 1000 ? head - 1000 : 1))" > "$rolldir/after/chain.txt"
    AWS_PROFILE=fbx-pilot aws cloudwatch describe-alarms --region us-east-1 --query "MetricAlarms[?StateValue=='ALARM'].AlarmName" --output text > "$rolldir/alarms-after.txt"
    date -u +%FT%TZ > "$rolldir/after/taken"
  fi
  code=0
  python3 -I "$here/rollout/compare.py" "$rolldir" "$input" "$root/crates/fbx-budget/src/lib.rs" | tee "$rolldir/compare.txt" || code="${PIPESTATUS[0]}"
  if [ "$code" != 0 ] && done_ok W8R && [ "$(grep -c '^FAIL ' "$rolldir/compare.txt")" = 1 ] && grep -q '^FAIL play' "$rolldir/compare.txt" \
    && python3 -I "$here/rollout/recovered.py" "$rolldir" "$input" --root "$root" --commit "$commit" >/dev/null; then
    echo "STOP U7: every family but the play passed; W8's restart failed and was recovered by hand (W8R), so U7 is not a pass (exit 45); the read-only checks and the smoke go on" >&2
    return 45
  fi
  [ "$code" = 0 ] || { echo "STOP U7: the comparison failed with exit $code" >&2; return "$code"; }
  pass "the host after W8 matches the host before it, apart from what the input expects"
}
u8() {
  roll_args "$@"
  python3 -I "$here/rollout/routes.py" "https://$domain" "$here/rollout/routes.json" "$input" "$root/deploy/front/site/openapi.json" | tee "$rolldir/routes.txt"
  pass "every public route answers as the tracked expectations say"
}
u9() {
  roll_args "$@"
  hold
  local mode=() skipped left="$config/pilot-smoke-not-exercised"
  if [ "$(sign_up_of "$input")" = open ]; then mode=(open); fi
  python3 -I "$root/check/pilot_rollout_smoke.py" "https://$domain" ${mode[@]+"${mode[@]}"} | tee "$rolldir/smoke.txt"
  skipped="$(sed -nE 's/^\[[^]]*\] NOT EXERCISED (.*)$/\1/p' "$rolldir/smoke.txt" | paste -sd';' -)"
  if [ -n "$skipped" ]; then
    echo "$(date +%s) $id $skipped" >> "$left"
    pass "the smoke left out $skipped; every other part passed and the temporary identities are gone"
    return
  fi
  rm -f "$left"
  pass "the temporary identities registered, verified, signed in at aal2, claimed the faucet, placed a sell and a crossing buy that both filled, and were removed"
}
unread_rows() {
  local out unlisted
  out="$(host_script feedback-count)"
  unlisted="$(sed -nE 's/^FEEDBACK_UNLISTED ([0-9]+) SMOKE ([0-9]+)$/\1/p' <<<"$out")"
  smoke="$(sed -nE 's/^FEEDBACK_UNLISTED ([0-9]+) SMOKE ([0-9]+)$/\2/p' <<<"$out")"
  [[ "$unlisted" =~ ^[0-9]+$ && "$smoke" =~ ^[0-9]+$ && "$unlisted" -ge "$smoke" ]] || refuse "the host gave no feedback count"
  others=$((unlisted - smoke))
}
unread() {
  local smoke others
  unread_rows
  echo "UNREAD $others"
}
budget_millis() {
  local ms
  ms="$(sed -nE "s/^pub const $1: Duration = ms\(([0-9_]+)\);\$/\1/p" "$here/../../crates/fbx-budget/src/lib.rs" | tr -d _)"
  [[ "$ms" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$ms"
}
budget_seconds() {
  local ms
  ms="$(budget_millis "$1")" || return
  echo $((ms / 1000))
}
tidy_host() {
  local out bound refs=() line
  if ! done_ok U9; then echo "tidy: the smoke has not passed in this rollout, so no image is pruned and no backup archived"; return 0; fi
  while IFS= read -r line; do refs+=("$line"); done < <(sed -nE 's/^FACT image FBX_[A-Z0-9_]*_IMAGE=(.+)$/\1/p' "$rolldir/before/facts.txt" 2>/dev/null)
  if out="$(host_script prune ${refs[@]+"${refs[@]}"} 2>&1)"; then printf '%s\n' "$out" | tee "$rolldir/prune.txt"; else echo "WARN the host could not prune its images: $(tail -n 1 <<<"$out")" >&2; fi
  if bound="$(budget_seconds HOST_BACKUP_ARCHIVE_BOUND)"; then
    if out="$(host_script archive "$id" "$backup_archive_after_days" "$backup_keep_newest" "$backup_archive_max_dirs" "$backup_archive_max_dirs_backlog" "$((backup_backlog_gb * 1048576))" "$bound" 2>&1)"; then printf '%s\n' "$out" | tee "$rolldir/archive.txt"; else echo "WARN the host could not archive old backups: $(tail -n 1 <<<"$out")" >&2; fi
  else
    echo "WARN fbx-budget names no HOST_BACKUP_ARCHIVE_BOUND, so no backup is archived" >&2
  fi
}
u10() {
  local smoke others
  roll_args "$@"
  unread_rows
  echo "$others unread feedback rows are not the smoke's, $smoke are; none marked read" > "$rolldir/feedback.txt"
  tidy_host
  pass "$(cat "$rolldir/feedback.txt"): the overseer reads them with pilot-feedback.sh (docs/pilot-runbook.md)"
}
exchange_unchanged() {
  local before started
  before="$(sed -nE 's/^FACT exchange_started (.*)$/\1/p' "$rolldir/before/facts.txt" 2>/dev/null | head -n 1)"
  started="$(sed -nE 's/^EXCH started=([^ ]+) .*/\1/p' <<<"$1" | head -n 1)"
  [ -n "$before" ] && [ -n "$started" ] && [ "$before" = "$started" ]
}
judge_snapshots() {
  head="$(python3 -I "$here/rollout/snapshots.py" "$1" header)"
  before_epoch="$(sed -nE 's/^LEASE ([0-9]+)\|.*/\1/p' "$rolldir/before/settings.txt")"
  [[ "$before_epoch" =~ ^[0-9]+$ ]] || refuse "the before-record names no lease epoch"
  code=0
  verdict="$(python3 -I "$here/rollout/snapshots.py" "$1" "$before_epoch")" || code=$?
}
exchange_runs() {
  local running
  running="$(on_host "sudo -n docker ps --format '{{.Names}}'")" || refuse "the host's Docker did not list its running containers"
  grep -qxF fbx-exchange-1 <<<"$running"
}
record_breach() {
  local failures first_at last_at works_at newest_at newest_epoch
  printf '%s\n' "$verdict" | grep -v '^FIELDS ' > "${1%.txt}-verdict.txt"
  read -r _ failures first_at last_at works_at newest_at newest_epoch <<<"$(grep '^FIELDS ' <<<"$verdict")"
  note "$step" breach ",\"failures\":$failures,\"first_failed_at\":\"$first_at\",\"last_failed_at\":\"$last_at\",\"works_again_at\":\"$works_at\",\"newest_snapshot_at\":\"$newest_at\",\"newest_epoch\":$newest_epoch"
}
f3() {
  local base now due end next head epoch before_epoch every="${FBX_PILOT_FOLLOW_EVERY-$follow_every_s}" code verdict why reused=no evidence="$rolldir/snapshots-$f3_minutes.txt"
  roll_args "$@"
  base="$(field U7 begin t)"
  [[ "$base" =~ ^[0-9]+$ ]] || refuse "U7 has not begun, so there is no restart to follow"
  now="$(date +%s)"
  due=$(((base / 3600 + 1) * 3600 + f3_after_hour_s))
  end=$((base + f3_minutes * 60))
  if [ "${3:-}" = --wait ]; then
    [ "$now" -ge "$base" ] || refuse "the clock stands $((base - now)) s before U7 began, so the follow-up is further away than its bound"
  fi
  if [ -f "$evidence" ]; then cp "$evidence" "${evidence%.txt}-$(date -u +%Y%m%dT%H%M%SZ).txt"; fi
  while :; do
    now="$(date +%s)"
    exchange_runs || refuse "the exchange does not run: the host lists no fbx-exchange-1"
    host_script snapshots > "$evidence"
    judge_snapshots "$evidence"
    [ "$(grep -cxE 'EXCH started=[^ ]+ restarts=0' <<<"$head")" = 1 ] || refuse "the exchange restarted after W8, or the evidence has no single EXCH line before its log lines"
    if [ "$code" = 46 ]; then
      record_breach "$evidence"
      grep -v '^FIELDS ' <<<"$verdict" >&2
      echo "BREACH $step: after the restart a records snapshot failed and recovered, and a newer snapshot from the new process is in the journal; recorded as a breach (exit 46), not a pass" >&2
      return 46
    fi
    why="the exchange logged a failed records snapshot: $(tr '\n' ' ' <<<"$verdict" | cut -c1-400)"
    if [ "$code" != 0 ]; then
      [ "$code:${3:-}" = 75:--wait ] && [ "$now" -lt "$end" ] || refuse "$why"
    else
      why="the new process has no snapshot in the journal yet"
    fi
    epoch="$(sed -nE 's/^NEWEST_SNAPSHOT seq [0-9]+ time .* epoch ([0-9]+)$/\1/p' <<<"$head")"
    [[ "$epoch" =~ ^[0-9]+$ ]] || refuse "the evidence does not name one newest snapshot and its epoch"
    reused=no
    exchange_unchanged "$head" && reused=yes
    if [ "$code" = 0 ] && { [ "$reused" = yes ] || [ "$epoch" -gt "$before_epoch" ]; }; then break; fi
    [ "$now" -lt "$end" ] || refuse "the newest snapshot is from epoch $epoch, not from the new process (after epoch $before_epoch), $f3_minutes minutes after the restart"
    if [ "${3:-}" != --wait ]; then
      echo "not due: $why, and it has $((end - now)) s left; run the same command again after $(date -u -d "@$((now < due ? due : now + every))" +%H:%M:%SZ)"
      return 75
    fi
    next=$((now < due ? due : now + every < end ? now + every : end))
    echo "$why; asking again in $((next - now)) s, for up to $((end - now)) s"
    while [ "$now" -lt "$next" ]; do
      sleep "$((next - now < every ? next - now : every))"
      now="$(date +%s)"
    done
  done
  if [ "$reused" = yes ]; then
    pass "the exchange was not restarted; no records snapshot failed in the journal $((now - base)) s after W8"
  else
    pass "the new process's own snapshot is in the journal $((now - base)) s after the restart: no restart, no failed snapshot"
  fi
}
late() {
  local base now head before_epoch epoch code verdict seen reused evidence="$rolldir/snapshots-late.txt"
  [ -s "$record" ] || refuse "this box holds no record of rollout $id"
  base="$(field U7 begin t)"
  [[ "$base" =~ ^[0-9]+$ ]] || refuse "U7 has not begun, so there is no restart to follow"
  now="$(date +%s)"
  if [ "${1:-}" != now ] && [ "$now" -lt $((base + f3_minutes * 60)) ]; then
    echo "LATE not due: $f3_minutes minutes after the restart is $((base + f3_minutes * 60 - now)) s away"
    return 75
  fi
  seen="$(python3 -I "$here/rollout/snapshots.py" "$rolldir/after/snapshots.txt" header | grep -xE 'EXCH started=[^ ]+ restarts=0')" || refuse "U7's after-record names no exchange process to compare with"
  ask_terraform_once || refuse "Terraform did not give its outputs"
  if ! exchange_runs; then
    echo "LATE gone: the host runs no fbx-exchange-1"
    return 3
  fi
  host_script snapshots > "$evidence"
  judge_snapshots "$evidence"
  [ "$(grep -cxE 'EXCH started=[^ ]+ restarts=[0-9]+' <<<"$head")" = 1 ] || refuse "the evidence has no single EXCH line before its log lines"
  if ! grep -qxF -- "$seen" <<<"$head"; then
    echo "LATE restarted: U7 saw $seen, the host now says $(grep '^EXCH ' <<<"$head")"
    return 3
  fi
  case "$code" in
    0)
      epoch="$(sed -nE 's/^NEWEST_SNAPSHOT seq [0-9]+ time .* epoch ([0-9]+)$/\1/p' <<<"$head")"
      [[ "$epoch" =~ ^[0-9]+$ ]] || refuse "the evidence does not name one newest snapshot and its epoch"
      reused=no
      exchange_unchanged "$head" && reused=yes
      if [ "$reused" = no ] && [ "$epoch" -le "$before_epoch" ] && [ "$now" -ge $((base + f3_minutes * 60)) ]; then
        echo "LATE failed: the new process has no snapshot in the journal $((now - base)) s after the restart of the rollout"
        return 3
      fi
      if [ "$reused" = yes ]; then
        echo "LATE ok: the exchange was not restarted and no failed snapshot $((now - base)) s after the rollout"
      else
        echo "LATE ok: no restart and no failed snapshot $((now - base)) s after the restart of the rollout"
      fi
      ;;
    46)
      has late breach || record_breach "$evidence"
      echo "LATE breach: a records snapshot failed and worked again, and a newer one is in the journal"
      return 46
      ;;
    75)
      if [ "$(sed -n 's/^STANDING //p' <<<"$verdict")" -lt "$late_wait_s" ]; then
        echo "LATE waiting: a records snapshot failed under $late_wait_s s ago and has no newer one yet"
        return 75
      fi
      ;;&
    *) echo "LATE failed: $(tr '\n' ' ' <<<"$verdict" | cut -c1-400)"; return 3 ;;
  esac
}
u12() {
  local record_file="$config/rollout-$id.txt" branch url wt now lost new
  roll_args "$@"
  follows_later || passed_last F3 || breached F3 || refuse "F3 has not passed or recorded a records snapshot breach (exit 46); nothing is closed"
  now="$(host_script sessions)"
  printf '%s\n' "$now" > "$rolldir/sessions-close.txt"
  python3 -I "$here/rollout/identities.py" "$rolldir/after/sessions.txt" "$rolldir/sessions-close.txt" > "$rolldir/identities-close.txt" || refuse "the after-record or the host gave no Kratos identity list that matches its count"
  read -r lost new < "$rolldir/identities-close.txt"
  if [ "$lost" != 0 ]; then
    echo "FAIL $step: $lost identities of U7's after-record are gone; no record file, no pull request" >&2
    return 24
  fi
  {
    echo "Rollout $id: the pilot moved from $from to $commit. Roll-forward only; nothing was rolled back or wiped."
    echo "CI evidence: $(grep -F '"step":"W8","event":"begin"' "$record" | tail -1 | sed -nE 's/.*"evidence":"([a-z]+)".*/\1/p')"
    echo "-- tasks U1 did not judge, expected_task_exceptions: $(python3 -I -c 'import json, sys; seen = {}; [seen.setdefault(e["excepted"]["task"], e["excepted"]["reason"]) for e in map(json.loads, open(sys.argv[1])) if e["step"] == "U1" and e["event"] == "exception"]; print("; ".join(f"{t}: {r}" for t, r in sorted(seen.items())) or "none")' "$record")"
    echo "-- backup"; grep -h '^BACKUP_' "$rolldir/backup.txt"
    echo "-- images W1 pushed and the host now runs"; cat "$rolldir/w1-images.env"
    echo "-- before and after"
    grep -hE '^(J_HEAD|J_GEN|WALK|KRATOS_IDENTITIES|KEYSTORE_ACCOUNTS|OPEN_GTC_ORDERS|KRATOS_SESSIONS)' "$rolldir/before/record.txt" | sed 's/^/before: /'
    grep -hE '^(J_HEAD|J_GEN|WALK|KRATOS_IDENTITIES|KEYSTORE_ACCOUNTS|OPEN_GTC_ORDERS|KRATOS_SESSIONS)' "$rolldir/after/record.txt" | sed 's/^/after: /'
    echo "Kratos identities at close: none of U7's after-record lost, $new new"
    grep -h 'FACT serve_seconds' "$rolldir/after/facts.txt" || true
    echo "-- outage across W8, GET /v1/live from the operator box"; grep -h '^OUTAGE ' "$rolldir/w8-outage.txt" || echo "OUTAGE not measured"
    if done_ok W8R; then
      echo "-- $(w8r_sequence) and the stack was recovered by hand (W8R): the outage budget was breached; U7 did not pass (exit 45: every family but the play passed). What was done:"
      cat "$rolldir/w8-recovery.txt"
    fi
    grep -h 'PLAY RECAP' -A1 "$rolldir/w8.log" || true
    echo "-- comparison (U7)"; cat "$rolldir/compare.txt"
    echo "-- routes"; cat "$rolldir/routes.txt"
    echo "-- smoke"; grep -E '^\[.*\] (PASS|FAIL|RESULT|NOT EXERCISED)' "$rolldir/smoke.txt" | sed -E 's/^\[[^]]*\] //' || true
    echo "-- feedback, counted at U10; the overseer reads it with pilot-feedback.sh, which marks it read (docs/pilot-runbook.md)"; cat "$rolldir/feedback.txt"
    if follows_later; then
      echo "-- follow-up: not read yet; auto-deploy.sh reads the host $f3_minutes minutes or more after the restart and opens an issue when it finds something"
    else
      echo "-- follow-up (F3), the exchange and its newest snapshot"; python3 -I "$here/rollout/snapshots.py" "$rolldir/snapshots-$f3_minutes.txt" header | grep -E '^(T|NEWEST_SNAPSHOT|EXCH) '
    fi
    if has F3 breach; then
      echo "-- F3: a records snapshot failed and recovered: recorded as a breach (exit 46), not a pass"
      cat "$rolldir/snapshots-$f3_minutes-verdict.txt"
    fi
    echo "-- unproven: a restart or a failed snapshot after the last reading above (auto-deploy.sh reads the host once more, $f3_minutes minutes or more after the restart, or before a newer rollout begins); whether a tester noticed the outage; the catch-up path for more than 50 rows; real tester feedback"
  } > "$record_file"
  chmod 600 "$record_file"
  host_script lock drop "rollout-$id" >/dev/null
  if [ -n "${FBX_PILOT_RELEASE:-}" ]; then
    pass "the record is in $record_file; FBX_PILOT_RELEASE is set, so the caller records the release as a GitHub deployment and no pilot-release pull request is opened; identities: none lost since U7, $new new"
    return
  fi
  if [ "$(git -C "$root" show origin/main:deploy/aws/pilot-release 2>/dev/null)" = "$commit" ]; then
    pass "the record is in $record_file and main already names $commit in deploy/aws/pilot-release; identities: none lost since U7, $new new"
    return
  fi
  branch="pilot-release-$id"
  url="$(cd "$root" && gh pr list --head "$branch" --state open --json url --jq '.[0].url // ""')"
  if [ -z "$url" ]; then
    if git -C "$root" ls-remote --exit-code --heads origin "$branch" >/dev/null; then
      git -C "$root" fetch -q origin "$branch"
      [ "$(git -C "$root" show FETCH_HEAD:deploy/aws/pilot-release)" = "$commit" ] || refuse "origin's $branch does not name $commit in deploy/aws/pilot-release; the owner decides"
    else
      wt="$rolldir/release-worktree"
      if [ -e "$wt" ]; then git -C "$root" worktree remove --force "$wt"; fi
      git -C "$root" worktree prune
      if git -C "$root" show-ref --verify --quiet "refs/heads/$branch"; then git -C "$root" branch -D -q "$branch"; fi
      git -C "$root" worktree add -q -b "$branch" "$wt" origin/main
      printf '%s\n' "$commit" > "$wt/deploy/aws/pilot-release"
      git -C "$wt" add deploy/aws/pilot-release
      git -C "$wt" commit -q -m "pilot-release: the pilot runs $commit (rollout $id)"
      git -C "$wt" push -q origin "$branch"
      git -C "$root" worktree remove --force "$wt"
      git -C "$root" branch -D -q "$branch"
    fi
    printf 'What: records that the pilot now runs %s, so the next upgrade rehearsal starts from it.\nVerify: the nightly upgrade-rehearsal job rehearses from it; not visible on the pilot, which is already on it (rollout %s).\nExpect: one file changes, deploy/aws/pilot-release; class B, docs class for CI.\n' "$commit" "$id" > "$rolldir/release-pr-body.txt"
    if done_ok W8R; then printf "Note: %s; the stack was recovered by hand (W8R); the outage budget was breached and U7 did not pass. The record file says what was done.\n" "$(w8r_sequence)" >> "$rolldir/release-pr-body.txt"; fi
    if has F3 breach; then printf 'Note: at %s a records snapshot failed (last at %s) and worked again at %s, with a newer snapshot at %s; recorded as a breach (exit 46), not a pass (issue #384).\n' F3 "$(field F3 breach last_failed_at)" "$(field F3 breach works_again_at)" "$(field F3 breach newest_snapshot_at)" >> "$rolldir/release-pr-body.txt"; fi
    url="$(cd "$root" && gh pr create --draft --base main --head "$branch" --title "pilot-release: the pilot runs ${commit:0:8}" --body-file "$rolldir/release-pr-body.txt")"
  fi
  echo "pilot-release PR #${url##*/}: $url (draft; merge it yourself)"
  pass "the record is in $record_file and the pilot-release PR is open as a draft; identities: none lost since U7, $new new"
}
w8r_sequence() {
  local line failed handler
  line="$(grep -F '"event":"recovered"' "$record" | tail -1 || true)"
  failed="$(sed -nE 's/.*"failed_task":"([^"]*)".*/\1/p' <<<"$line")"
  handler="$(sed -nE 's/.*"handler":"([^"]*)".*/\1/p' <<<"$line")"
  case "$handler" in
    after) echo "W8 failed at $failed after the forced restart ran" ;;
    before) echo "W8 restarted the stack and then failed at $failed" ;;
    *) echo "W8's restart failed" ;;
  esac
}
done_ok() { grep -qE "\"step\":\"$1\",\"event\":\"end\",.*\"exit\":0\}" "$record"; }
last_end() { grep -F "\"step\":\"$1\",\"event\":\"end\"" "$record" | tail -1 | sed -nE 's/.*"exit":([0-9]+)\}$/\1/p'; }
breached() { has "$1" breach && [ "$(last_end "$1")" = 46 ]; }
passed_last() { [ "$(last_end "$1")" = 0 ]; }
follows_later() { [ -n "${FBX_PILOT_RELEASE:-}" ] && [ -z "$(last_end F3)" ]; }
w1_with_retry() {
  local out sig rc=0
  out="$(mktemp)"
  bash "$0" "$id" W1 "$commit" 2>&1 | tee "$out" || rc="${PIPESTATUS[0]}"
  if [ "$rc" != 0 ] && grep -qE 'context deadline exceeded|lease does not exist' "$out"; then
    sig="$(grep -oE 'context deadline exceeded|lease does not exist' "$out" | head -1)"
    rm -f "$out"
    echo "W1 failed with a known BuildKit transient; retrying once when the box's own io load has fallen, or after $io_calm_wait_s s"
    wait_io_calm
    note W1 retry ",\"signature\":\"$sig\""
    rc=0
    bash "$0" "$id" W1 "$commit" || rc=$?
  fi
  rm -f "$out"
  return "$rc"
}
close_live() {
  local answer
  note all live-closing || return 1
  if answer="$(on_host sudo -n bash -s -- drop "rollout-$id" < "$here/rollout/host/lock.sh")"; then
    case "$answer" in
      "LOCK dropped rollout-$id"$'\n'DONE | 'LOCK none'$'\n'DONE) note all live-closed; return ;;
    esac
  fi
  echo "all: could not confirm that the host lock was dropped as rollout-$id" >&2
}
close_after_w8() {
  done_ok W8 || refuse "W8 has not passed, so this rollout has no live release to close"
  ! done_ok U12 || return 0
  ! has all live-closed || { pass "rollout $id is already closed and its host lock dropped"; return; }
  ask_terraform_once || refuse "Terraform did not give its outputs"
  close_live
  has all live-closed || refuse "could not confirm that the host lock was dropped as rollout-$id"
  pass "rollout $id is closed and its host lock dropped"
}
all_stopped() {
  local rc=$?
  if [ -n "${beside:-}" ]; then kill "$beside" 2>/dev/null || true; fi
  if [ "$rc" != 0 ] && began U6 && ! done_ok W8 && ! done_ok W8R; then stop_watcher; fi
  if [ "$rc" != 0 ] && [ -n "${FBX_PILOT_RELEASE:-}" ] && done_ok W8 && ! done_ok U12; then close_live || true; fi
}
before_play=" U1 U2 U3 W1 U4 U6 C2 "
not_declined() {
  local at
  at="$(grep -F '"event":"declined"' "$record" | tail -n 1 | sed -nE 's/.*"step":"([A-Za-z0-9-]+)".*/\1/p')" || at=""
  [ -z "$at" ] || refuse "rollout $id declined at $at and dropped its host lock; the host may have changed since its U1; start a new rollout id"
  at="$(grep -F '"event":"declining"' "$record" | tail -n 1 | sed -nE 's/.*"step":"([A-Za-z0-9-]+)".*/\1/p')" || at=""
  [ -z "$at" ] || refuse "rollout $id began a decline at $at and its host lock may be gone; the host may have changed since its U1; start a new rollout id once a person has checked the host lock"
}
caught() {
  local file="$1"
  shift
  if [ -z "$file" ]; then
    "$@"
    return
  fi
  : > "$file"
  { { "$@" | tee -a "$file"; } 2>&1 1>&3 3>&- | tee -a "$file" >&2; } 3>&1
}
host_differs() {
  case "$1" in
    "live is not the release "* | "the host's host.env names an image variable "* | "the host does not say "* | *"; the owner decides"*) return 0 ;;
    "the host runs no page release "* | "the host runs a page release "* | "the pilot's page runs "* | *", but its writer image "* | *", but its FBX_EXCHANGE_IMAGE is not an fbx-exchange image named by its digest"*) return 0 ;;
  esac
  return 1
}
declined() {
  local s="$1" rc="$2" said="$3" why out="" answer
  why="$(sed -nE 's/^FAIL [A-Za-z0-9-]+: (.+)$/\1/p' "$said" | tail -n 1)" || why=""
  [ -n "$why" ] || why="the step exited $rc and printed no FAIL line"
  if [ "$s" = U1 ] && host_differs "$why"; then
    echo "STOP $s: exit $rc; the journal $record shows where; run the same command again to resume" >&2
    echo "NOT DECLINED $s: the host is not what the records say; this stop halts the deploys until a person checks the host" >&2
    return 0
  fi
  note "$s" declining
  out="$(on_host sudo -n bash -s -- drop "rollout-$id" < "$here/rollout/host/lock.sh")" || true
  answer="$(tail -n 2 <<<"$out" | head -n 1)"
  if [ "$(tail -n 1 <<<"$out")" = DONE ] && { [ "$answer" = "LOCK dropped rollout-$id" ] || [ "$answer" = "LOCK none" ]; }; then
    note "$s" declined
    echo "STOP $s: exit $rc; the journal $record shows where; rollout $id is declined and dropped its host lock, so it does not resume; start a new rollout id to try again" >&2
    echo "DECLINED $s: $why" >&2
    return 0
  fi
  echo "STOP $s: exit $rc; the journal $record shows where; rollout $id began a decline and does not resume; a person checks the host lock, then starts a new rollout id" >&2
  echo "NOT DECLINED $s: the host lock was not dropped as rollout-$id: another owner holds it or the host did not answer (lock.sh said: ${answer:-nothing}); this stop is not a clean decline" >&2
}
joined() {
  local rc=0
  [ -n "$beside" ] || return 0
  wait "$beside" || rc=$?
  beside=""
  cat "$rolldir/all-U2.txt"
  [ "$rc" != 0 ] || return 0
  declined U2 "$rc" "$rolldir/all-U2.txt"
  exit "$rc"
}
all() {
  local s rc wait_flag="" said
  beside=""
  roll_args "$@"
  ! has superseded closed || refuse "rollout $id was closed as superseded by $(field superseded closed by); nothing more runs in it"
  not_declined
  [ "${3:-}" != --wait ] || wait_flag=--wait
  trap all_stopped EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  ask_terraform_once || echo "all: Terraform did not give its outputs; the first step that needs them asks again" >&2
  for s in U1 U2 U3 W1 U4 U6 C2 W8 U7 U8 U9 U10 F3 U12; do
    case "$s" in
      U6 | C2) if done_ok W8 || done_ok W8R; then echo "SKIP $s: W8 has ended"; continue; fi ;;
      W8) if done_ok W8R; then echo "SKIP W8: its restart failed and W8R recorded the recovery by hand"; continue; fi
        if done_ok W8; then echo "SKIP $s: finished"; continue; fi ;;
      U7) if done_ok W8R && ended_with U7 45; then echo "SKIP U7: compared after W8R; not a pass"; continue; fi
        if done_ok U7; then echo "SKIP $s: finished"; continue; fi ;;
      F3) if follows_later; then echo "SKIP $s: auto-deploy.sh reads the host after the release, and nothing waits for it"; continue; fi
        if passed_last "$s"; then echo "SKIP $s: finished"; continue; fi
        if breached "$s"; then echo "SKIP $s: a records snapshot breach is recorded (exit 46); not a pass"; continue; fi ;;
      *) if done_ok "$s"; then echo "SKIP $s: finished"; continue; fi ;;
    esac
    if [ "$s" = U2 ] && [ -n "${FBX_PILOT_RELEASE:-}" ]; then
      bash "$0" "$id" U2 "$commit" "$input" > "$rolldir/all-U2.txt" 2>&1 &
      beside=$!
      continue
    fi
    [ "$s" != U6 ] || joined
    rc=0
    said=""
    if ! began W8; then case "$before_play" in *" $s "*) said="$rolldir/all-$s.txt" ;; esac; fi
    case "$s" in
      W1) caught "$said" w1_with_retry || rc=$? ;;
      F3) bash "$0" "$id" "$s" "$commit" "$input" ${wait_flag:+"$wait_flag"} || rc=$? ;;
      *) caught "$said" bash "$0" "$id" "$s" "$commit" "$input" || rc=$? ;;
    esac
    if [ "$s" = U7 ] && [ "$rc" = 45 ] && done_ok W8R; then
      echo "U7: not a pass (W8 recovered by hand); going on with the read-only checks and the smoke"
      continue
    fi
    if [ "$s" = F3 ] && [ "$rc" = 46 ] && breached "$s"; then
      echo "$s: a records snapshot failed and recovered; recorded as a breach (exit 46), not a pass; going on"
      continue
    fi
    if [ "$rc" != 0 ]; then
      if [ -n "$said" ]; then
        declined "$s" "$rc" "$said"
      elif [ -n "${FBX_PILOT_RELEASE:-}" ] && done_ok W8; then
        echo "STOP $s: exit $rc; the journal $record shows where; closing the live rollout" >&2
      else
        echo "STOP $s: exit $rc; the journal $record shows where; run the same command again to resume" >&2
      fi
      exit "$rc"
    fi
  done
  if has F3 breach; then
    echo "CLOSED all: rollout $id is closed with a records snapshot breach at F3 (exit 46); the record and the pilot-release pull request say so; not a pass" >&2
    exit 46
  fi
  echo "PASS all: rollout $id is done"
}

runs_now() {
  local facts why rc=0
  from="$1"
  facts="$(host_script facts "$id")"
  why="$( (runs_from "$facts") 2>&1 >/dev/null)" || rc=$?
  [ "$rc" = 0 ] || case "${why#FAIL runs: }" in
    "live is not the release "* | "the host's host.env names an image variable "*) echo "DIFFERS ${why#FAIL runs: }"; exit 3 ;;
    *) refuse "the host's release could not be compared with $from: ${why#FAIL runs: }" ;;
  esac
  echo "RUNS the host runs $from's images (host.env and the running containers)"
}

page_state() {
  local facts page image
  facts="$(host_script facts "$id")"
  page="$(fact_of "$facts" page_commit)"
  image="$(fact_of "$facts" page_image)"
  if [ -z "$page$image" ]; then
    echo "PAGE none"
    return 0
  fi
  [[ "$page" =~ ^[0-9a-f]{40}$ ]] || refuse "the host's /opt/fbx/page.env names no page commit (page_commit: ${page:-empty})"
  echo "PAGE live $page"
}

probe_host() {
  local name out rc failed=0 head="" verdict args signup="" release=""
  ask_terraform_once || refuse "Terraform did not give its outputs"
  release="$(git -C "$root" rev-parse --verify --quiet "$(cat "$root/deploy/aws/pilot-release" 2>/dev/null)" 2>/dev/null || true)"
  for name in facts disk feedback-count settings snapshots sessions pgstate record chain backup; do
    case "$name" in
      facts) args=("$id") ;;
      backup) args=("$id" check) ;;
      chain)
        if [ -z "$head" ]; then
          echo "PROBE chain FAIL: not run, because pgstate.sh gave no J_HEAD and chain.sh checks only a window below the head"
          failed=1
          continue
        fi
        args=("$(( head > 1000 ? head - 1000 : 1 ))")
        ;;
      *) args=() ;;
    esac
    rc=0
    out="$(invoke_host_script "$name" "${args[@]}" 2>&1)" || rc=$?
    if [ "$name" = pgstate ]; then head="$(sed -nE 's/^J_HEAD ([0-9]+)$/\1/p' <<<"$out")"; fi
    if [ "$name" = facts ]; then signup="$(sed -nE 's/^FACT open_registration (.*)$/\1/p' <<<"$out")"; fi
    echo "== $name.sh ${args[*]} (exit $rc)"
    printf '%s\n' "$out"
    if [ "$rc" != 0 ]; then
      verdict="exited $rc"
    elif [ -n "$release" ]; then
      verdict="$(python3 -I "$here/rollout/required.py" "$name" --release "$release" <<<"$out")" || true
    else
      verdict="$(python3 -I "$here/rollout/required.py" "$name" <<<"$out")" || true
    fi
    if [ "$verdict" = ok ]; then echo "PROBE $name PASS"; else echo "PROBE $name FAIL: $verdict"; failed=1; fi
  done
  case "$signup" in true) echo "PROBE sign-up open" ;; false | unset) echo "PROBE sign-up closed" ;; *) echo "PROBE sign-up FAIL: FACT open_registration is '$signup'"; failed=1 ;; esac
  [ "$failed" = 0 ] || { echo "FAIL probe: a host script did not run or returned a required fact empty" >&2; exit 1; }
  echo "PASS probe: every read-only host script ran and returned every required fact; nothing was changed and no journal step written"
}

case "$step" in
  W1) pin "${1:?W1 needs the commit}" ""; run w1 "$@" ;;
  W2) run w2 ;;
  W3) run w3 ;;
  W4) run w4 ;;
  W5) run w5 ;;
  W6) run w6 ;;
  W7) run w7 ;;
  W8) if [ "$#" -ge 2 ]; then extra_args none "$@"; pin_roll "$@"; else pin "${1:?W8 needs the commit}" ""; fi; w8_again; run w8 "$@" ;;
  W8R) [ "$#" = 3 ] || refuse "W8R takes the commit, the input file and the file that says what was done"; pin_roll "$1" "$2"; run w8r "$@" ;;
  superseded) [ "$#" = 5 ] || refuse "superseded takes the commit, the input file, the file that says what was done, the later rollout id and its input file"; pin_roll "$1" "$2"; run superseded "$@" ;;
  W9) echo "W9 runs inside W8: Caddy asks for the certificate when the play starts it" >&2; exit 1 ;;
  rollback) rollback ;;
  probe) probe_host ;;
  late) [ "$#" = 0 ] || [ "$*" = now ] || refuse "late takes no commit or input, only now"; late "$@" ;;
  unread) [ "$#" = 0 ] || refuse "unread takes no commit or input"; unread ;;
  runs) [ "$#" = 1 ] && [[ "$1" =~ ^[0-9a-f]{40}$ ]] || refuse "runs takes one full 40-hex commit"; runs_now "$1" ;;
  page-state) [ "$#" = 0 ] || refuse "page-state takes no commit or input"; page_state ;;
  all) extra_args wait "$@"; pin_roll "$@"; all "$@" ;;
  U1) extra_args none "$@"; pin_roll "$@"; run u1 "$@" ;;
  U2) extra_args none "$@"; pin_roll "$@"; run u2 "$@" ;;
  U3) extra_args none "$@"; pin_roll "$@"; run u3 "$@" ;;
  C2) extra_args none "$@"; pin_roll "$@"; run c2 "$@" ;;
  U4) extra_args none "$@"; pin_roll "$@"; run u4 "$@" ;;
  U6) extra_args none "$@"; pin_roll "$@"; run u6 "$@" ;;
  U7) extra_args none "$@"; pin_roll "$@"; run u7 "$@" ;;
  U8) extra_args none "$@"; pin_roll "$@"; run u8 "$@" ;;
  U9) extra_args none "$@"; pin_roll "$@"; run u9 "$@" ;;
  U10) extra_args none "$@"; pin_roll "$@"; run u10 "$@" ;;
  F3) extra_args wait "$@"; pin_roll "$@"; run f3 "$@" ;;
  U12) extra_args none "$@"; pin_roll "$@"; run u12 "$@" ;;
  close) [ "$#" = 0 ] || [ "$#" = 2 ] || refuse "close takes no arguments, or the commit and the input file"; close_after_w8 ;;
  *) echo "$usage" >&2; exit 1 ;;
esac

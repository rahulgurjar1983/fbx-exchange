#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in awk bash chmod cp cut date dirname env gh git grep head mkdir mktemp paste python3 rm sed tail tee tr; do command -v "$tool" >/dev/null || { echo "auto-deploy: $tool is required" >&2; exit 1; }; done
[ "$#" = 0 ] || { echo "usage: deploy/aws/auto-deploy.sh (no arguments)" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
logs="${FBX_DEPLOY_LOGS:-$HOME/.local/state/fbx-deploy}"
if [ -n "${GITHUB_RUN_ID:-}" ]; then run_url="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/actions/runs/$GITHUB_RUN_ID"; else run_url="no GitHub Actions run"; fi
runs_url="${run_url%/actions/runs/*}/actions/runs"
shown_logs="${FBX_SHOWN_LOGS:-${logs/#$HOME/\~}}"
repo="repos/{owner}/{repo}"
name_rule='^[A-Za-z0-9_.:/=+@()-]+$'
decline_wait_s=1800
decline_wait_max_s=21600
check_start_s=3600
late_unread_max=3
late_unread_s=1200
step_ids=" W1 W2 W3 W4 W5 W6 W7 W8 W8R superseded W9 rollback probe late unread runs page-state all U1 U2 U3 C2 U4 U6 U7 U8 U9 U10 F3 U12 close page-release "
before_play=" U1 U2 U3 W1 U4 U6 C2 "

say() { echo "auto-deploy: $*"; }
stop() { echo "auto-deploy: STOP: $*" >&2; exit 1; }
api() { gh api "$@" 2>/dev/null || stop "gh api ${*: -1} failed"; }
steps_only() {
  local line
  sed -u -n -E 's/^(PASS|FAIL|SKIP) ([A-Za-z0-9-]{1,20}):.*/\2 \1/p; s/^STOP ([A-Za-z0-9-]{1,20}): exit ([0-9]{1,3})([^0-9].*)?$/\1 STOP exit \2/p; s/^STOP ([A-Za-z0-9-]{1,20}):.*/\1 STOP/p; s/^CLOSED ([A-Za-z0-9-]{1,20}):.*\(exit ([0-9]{1,3})\).*/\1 STOP exit \2/p; s/^DECLINED ([A-Za-z0-9-]{1,20}):.*/\1 DECLINED/p' | while IFS= read -r line; do
    case "$step_ids" in *" ${line%% *} "*) printf '%s\n' "$line" ;; esac
  done
}
halt() {
  local file
  file="$(mktemp)"
  printf '%s\n' "$2" > "$file"
  gh issue create --label deploy-halt --title "$1" --body-file "$file" >/dev/null 2>&1 || { rm -f "$file"; stop "could not open the deploy-halt issue '$1'"; }
  rm -f "$file"
  say "opened a deploy-halt issue: $1"
}
plan_issue() {
  gh issue list --label deploy-plan --state open --json number,title --limit 1000 2>/dev/null | python3 -I -c '
import json, sys
for i in json.load(sys.stdin):
    if i["title"] == sys.argv[1]:
        print(i["number"])
        break' "$1" 2>/dev/null
}
open_plan_issue() {
  local title="$1" file="$2"
  gh label create deploy-plan --force --color FBCA04 --description "The head cannot deploy; a pull request removes the cause" >/dev/null 2>&1 || { rm -f "$file"; stop "could not create the deploy-plan label"; }
  gh issue create --label deploy-plan --title "$title" --body-file "$file" >/dev/null 2>&1 || { rm -f "$file"; stop "could not open the deploy-plan issue '$title'"; }
  rm -f "$file"
  say "opened a deploy-plan issue: $title"
}
deploy_plan() {
  local sha12="$1" title="$2" body="$3" number file
  number="$(plan_issue "$title")" || stop "could not list the deploy-plan issues"
  if [ -n "$number" ]; then say "deploy-plan issue #$number already names $sha12"; return 0; fi
  file="$(mktemp)"
  printf '%s\n' "$body" > "$file"
  open_plan_issue "$title" "$file"
}
decline_notice() {
  local title="$1" body="$2" number file
  number="$(plan_issue "$title")" || stop "could not list the deploy-plan issues"
  file="$(mktemp)"
  printf '%s\n' "$body" > "$file"
  if [ -n "$number" ]; then
    gh issue edit "$number" --body-file "$file" >/dev/null 2>&1 || { rm -f "$file"; stop "could not update the deploy-plan issue #$number"; }
    rm -f "$file"
    say "updated deploy-plan issue #$number: $title"
    return 0
  fi
  open_plan_issue "$title" "$file"
}
decline_of() {
  local lines prev last step why code
  lines="$(grep -E '^(PASS|FAIL|SKIP|STOP|CLOSED|DECLINED) [A-Za-z0-9-]{1,20}:' "$1" | tail -n 2)" || return 1
  prev="$(head -n 1 <<<"$lines")"
  last="$(tail -n 1 <<<"$lines")"
  [[ "$last" =~ ^DECLINED\ ([A-Za-z0-9-]{1,20}):\ (.+)$ ]] || return 1
  step="${BASH_REMATCH[1]}"
  why="${BASH_REMATCH[2]}"
  case "$before_play" in *" $step "*) ;; *) return 1 ;; esac
  [[ "$prev" =~ ^STOP\ ${step}:\ exit\ ${2}([^0-9]|$) ]] || return 1
  case "$why" in
    *before_age_max_s* | *backup_rows_behind_max*) code=stale-before-record ;;
    *) code=refused ;;
  esac
  echo "$step $code"
}
ago() { date -u -d "-$1 seconds" +%Y-%m-%dT%H:%M:%SZ; }
late_check() {
  [[ "$2" < "$(ago "$check_start_s")" ]] || return 0
  deploy_plan "${to:0:12}" "deploy-plan: ${to:0:12} upgrade check has not started" "reason: check-not-started (asked for at $2, not started $check_start_s s later)
commit: $to
run: $1

Every deploy of this head waits for it. Look for queued hosted runners or a GitHub outage; if GitHub lost the run, start one by hand: gh workflow run upgrade-snapshots.yml --ref main."
}
images_run() {
  api "$repo/actions/workflows/pilot-images.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    if r.get("head_branch") == "main" and r.get("event") in ("push", "workflow_dispatch") and r.get("conclusion") != "skipped":
        print(r["status"], r.get("conclusion") or "none", r["id"])
        break' 2>/dev/null || stop "the pilot-images runs answer has no workflow_runs list"
}
images_fallback() {
  local state conclusion run_id url
  read -r state conclusion run_id <<<"$1"
  [ "$state" = completed ] && [ "$conclusion" != success ] || return 0
  url="$runs_url/$run_id"
  say "pilot-images ended $conclusion for $to ($url). Falling back to $2 on the deploy runner to build any missing images. This can delay the release."
  deploy_plan "${to:0:12}" "deploy-plan: ${to:0:12} hosted image build failed" "reason: pilot-images ended $conclusion
commit: $to
hosted image build: $url

$2 on the deploy runner builds any missing images before the release can continue."
}
images_ahead() {
  local log="$logs/images-ahead-$to.log" building
  if [ "$kind" != stack ] || [ -e "$log" ]; then return 0; fi
  building="$(images_run)"
  case "$building" in
    "") ;;
    "completed failure "* | "completed cancelled "* | "completed timed_out "*) images_fallback "$building" images-ahead ;;
    *) return 0 ;;
  esac
  if (cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/push-images.sh "$to" pilot) > "$log" 2>&1; then
    say "the images of $to are in the registry before its checks end"
  else
    say "the images of $to are not all in the registry yet; W1 builds what is missing (log on the deploy runner: $shown_logs/images-ahead-$to.log)"
  fi
}
waiting() {
  echo "WAIT $1"
  images_ahead
  exit 0
}
stack_images() {
  local building
  building="$(images_run)"
  case "$building" in
    "") ;;
    "completed "*) images_fallback "$building" W1 ;;
    *) waiting "the images of $to are still being built by run ${building##* }; its end starts this workflow again" ;;
  esac
}
late_note() {
  python3 -I -c 'import json, sys; print(json.dumps(dict(zip(("rollout", "step", "event", "time", "reason", "said"), sys.argv[1:])), separators=(",", ":")))' \
    "$followed" late "$1" "$(ago 0)" "$2" "$3" >> "$record"
}
late_misses() {
  local row
  row="$({ grep -F '"step":"late"' "$record" 2>/dev/null || true; } | awk -F'"' '/"event":"unread"/ { if (!n++) first = $16; next } { n = 0 } END { print n + 0, first }')"
  read -r misses first_miss <<<"$row"
}
late_read() {
  late_misses
  [ "$misses" = 0 ] || late_note read "" ""
}
late_unread() {
  local last
  last="$(grep . "$2" | tail -n 1)" || last=""
  case "$last" in
    "FAIL late: the host's "*) unread=host-no-answer ;;
    "FAIL late: this box holds no record "*) unread=no-record ;;
    "FAIL late: "*) unread="record-or-evidence-incomplete" ;;
    *) unread="exit-$1" ;;
  esac
  late_note unread "$unread" "$last"
  late_misses
  if [ "$misses" -ge "$late_unread_max" ] && [[ ! "$first_miss" > "$(ago "$late_unread_s")" ]]; then return 0; fi
  say "the late reading of rollout $followed gave no answer: $unread (miss $misses; an issue comes at $late_unread_max or more over $((late_unread_s / 60)) minutes); nothing waits for it"
  return 1
}
late_reading() {
  local said rc reason title unread=none misses=0 first_miss="" err="$logs/late.err" record="$config/pilot-rollout-$followed.jsonl"
  [ -n "$followed" ] && [ "$followed" != none ] && [ -z "$(issue_of "$followed")" ] || return 0
  : >> "$logs/late-checks"
  ! grep -qxF -- "$followed" "$logs/late-checks" || return 0
  set +e
  said="$(cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$followed" late "$@" 2>"$err")"
  rc=$?
  set -e
  { tail -n +1 "$err"; printf '%s %s exit %s: %s\n' "$(ago 0)" "$followed" "$rc" "$said"; } >> "$logs/late.log"
  title="deploy-plan: the exchange did not stay well after a release"
  case "$#:$rc:$said" in
    "0:75:LATE not due: "*) return 0 ;;
    ?":75:LATE waiting: "*)
      late_read
      say "the late reading of rollout $followed found a records snapshot that failed under 20 minutes ago; it is read again, and nothing waits for it"
      return 0
      ;;
    ?":0:LATE ok: "*)
      late_read
      [ "$#" != 0 ] || echo "$followed" >> "$logs/late-checks"
      say "the late reading of rollout $followed found no restart and no failed snapshot"
      return 0
      ;;
    ?":46:LATE breach: "*)
      late_read
      title="deploy-plan: a records snapshot failed and worked again after a rollout"
      reason=late-breach
      ;;
    ?":3:LATE restarted: "* | ?":3:LATE gone: "* | ?":3:LATE failed: "*) reason="${said#LATE }"; reason="late-${reason%%:*}" ;;
    *) late_unread "$rc" "$err" || return 0; reason=late-unread ;;
  esac
  decline_notice "$title" "reason: $reason (read 70 minutes or more after the restart, or just before a newer rollout: late-restarted is an exchange process other than the one U7 saw, late-gone no running exchange, late-failed a records snapshot that failed or never came, late-breach one that failed and worked again (issue #384), late-unread $late_unread_max runs or more in a row without a readable answer over 20 minutes)
rollout: $followed
last error: $unread
run: $run_url
log on the deploy runner: $shown_logs/late.log (evidence ~/.config/fbx/pilot-rollout-$followed/snapshots-late.txt)

Nothing was rolled back and nothing waits on this issue: releases go on. The next rollout with a finding updates it; close it when the cause is fixed."
  [ "$#" != 0 ] || echo "$followed" >> "$logs/late-checks"
}
ci_wait_or_fail() {
  local ci going green
  ci="$(api "$repo/actions/workflows/ci.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    if r.get("head_branch") == "main" and r.get("event") in ("push", "workflow_dispatch"):
        print(r["status"], r.get("conclusion") or "none", r["id"])' 2>/dev/null)" || stop "the ci runs answer has no workflow_runs list"
  going="$(grep -vE '^completed ' <<<"$ci" | grep . | head -n 1 | sed 's/.* //')" || true
  if [ -n "$going" ]; then waiting "CI run $going on $to is still running; its end starts this workflow again"; fi
  if [ -z "$ci" ]; then waiting "no CI run on main has started for $to yet"; fi
  green="$(grep -E '^completed success ' <<<"$ci" | head -n 1 | sed 's/.* //')" || true
  [ -n "$green" ] || stop "CI run $(head -n 1 <<<"$ci" | sed 's/.* //') on $to ended $(head -n 1 <<<"$ci" | cut -d' ' -f2); nothing is deployed, and a later green commit may deploy"
  stop "CI run $green on $to succeeded, but the $1 says no; its answer is in the run of check/ci_release_evidence.sh on this runner"
}

issues="$(gh issue list --label deploy-halt --state all --json number,title,state,body --limit 1000 2>/dev/null | python3 -I -c '
import json, re, sys
for i in json.load(sys.stdin):
    if i["title"].startswith("deploy-halt (plan):"):
        continue
    rollout = re.search(r"\[rollout ([a-z0-9-]+)\]", i["title"])
    print("\t".join([i["state"].upper(), str(i["number"]), rollout.group(1) if rollout else "-"]))' 2>/dev/null)" || stop "could not list the deploy-halt issues"
newest_ready() {
  local greens sha
  if [ "$to" = "$last_any" ] || ! git -C "$root" merge-base --is-ancestor "$last_any" "$to" 2>/dev/null; then return 0; fi
  greens="$(api "$repo/actions/workflows/ci.yml/runs?branch=main&status=completed&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    if r.get("head_branch") == "main" and r.get("event") in ("push", "workflow_dispatch") and r.get("conclusion") == "success":
        print(r["head_sha"])' 2>/dev/null)" || stop "the ci runs answer has no workflow_runs list"
  ! grep -qx "$to" <<<"$greens" || return 0
  for sha in $(git -C "$root" rev-list --first-parent "$last_any..$to^"); do
    grep -qx "$sha" <<<"$greens" || continue
    [[ "$(cd "$root" && python3 -I check/ci_release_evidence.py needs-snapshots "$from" "$sha" 2>/dev/null)" =~ ^no(\ |$) ]] || continue
    (cd "$root" && FBX_PILOT_RELEASE="$from" bash check/ci_release_evidence.sh "$sha") >/dev/null 2>&1 || continue
    say "main's head $to has no green CI run yet; $sha, the newest commit whose evidence is green, goes first"
    to="$sha"
    return 0
  done
}
issue_of() { awk -F'\t' -v r="$1" '$3 == r { print $1 " " $2; exit }' <<<"$issues"; }

page=1
newest=yes
any=no
last_any=""
last_stack=""
stack_at=""
live_kind=""
followed=""
resolved=no
streak=yes
streak_rows=()
while :; do
  listed="$(api "$repo/deployments?environment=pilot&per_page=100&page=$page" | python3 -I -c '
import json, sys
for d in json.load(sys.stdin):
    p = d.get("payload") if isinstance(d.get("payload"), dict) else {}
    print(d["id"], d["sha"], ((d.get("description") or "").split() + ["-"])[0], p.get("rollout") or "unnamed")' 2>/dev/null)" || stop "the pilot deployments answer is not a list of deployments"
  [ -n "$listed" ] || break
  while read -r dep sha described rollout <&3; do
    states="$(api "$repo/deployments/$dep/statuses?per_page=100" | python3 -I -c '
import calendar, json, re, sys, time
s = json.load(sys.stdin)
print(s[0]["state"] if s else "none")
if s and s[0]["state"] == "inactive" and re.match(r"declined [a-z0-9-]+ at [A-Z0-9]+: ", s[0].get("description") or ""):
    print("declined")
    try:
        print("declined-at", calendar.timegm(time.strptime(s[0].get("created_at") or "", "%Y-%m-%dT%H:%M:%SZ")))
    except ValueError:
        pass
for x in s:
    if x["state"] == "success":
        print("success " + ((x.get("description") or "").split(" ") + [""])[0])
        print("success-at " + (x.get("created_at") or ""))' 2>/dev/null)" || stop "the statuses of deployment $dep are not a list"
    grep -qx declined <<<"$states" || any=yes
    if [ "$newest" = yes ] && ! grep -qx declined <<<"$states"; then
      newest=no
      latest="$(head -n 1 <<<"$states")"
      case "$latest" in
        failure | error | queued | pending | in_progress | none)
          read -r held number <<<"$(issue_of "$rollout")" || true
          case "${held:-}" in
            OPEN) say "deploy-halt #$number for rollout $rollout ($latest) is open; every automatic deploy waits until a person closes it"; exit 0 ;;
            CLOSED) say "the newest deployment, rollout $rollout, ended $latest, and a person closed deploy-halt #$number; going on"; resolved=yes ;;
            *)
              halt "deploy-halt (host unknown): the newest deployment ended $latest with no halt issue [rollout $rollout]" "rollout: $rollout
deployment: $dep for $sha
reason: host-unknown (the newest pilot deployment's latest status is $latest, and no deploy-halt issue names this rollout)
run: $run_url
log on the deploy runner: $shown_logs/$rollout.log

What the host runs is unknown. A person checks it (\`deploy/aws/pilot-rollout.sh <new id> probe\`), records the deployment's real end (docs/pilot-runbook.md, automatic deploys), and closes this issue."
              stop "the newest deployment, rollout $rollout, ended $latest with no halt issue; the host is unknown"
              ;;
          esac
          ;;
      esac
    fi
    if [ "$streak" = yes ]; then
      case "$(head -n 1 <<<"$states")" in
        inactive)
          if grep -qx declined <<<"$states"; then
            at="$(sed -n 's/^declined-at //p' <<<"$states")"
            [[ "$at" =~ ^[0-9]+$ ]] || stop "the decline status of deployment $dep has no creation time"
            streak_rows+=("$sha declined $at")
          else
            streak_rows+=("$sha other")
          fi
          ;;
        *) streak=no ;;
      esac
    fi
    if [ -z "$followed" ] && [ "$described" != page ] && ! grep -qxE 'inactive|success page' <<<"$states"; then
      followed=none
      if grep -qx 'success stack' <<<"$states"; then followed="$rollout"; fi
      if [ "$followed" = unnamed ] || [[ ! "$followed" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]]; then followed="deployment-$dep"; fi
    fi
    at="$(sed -n 's/^success-at //p' <<<"$states" | head -n 1)"
    if [ -z "$last_any" ] && grep -q '^success' <<<"$states" && ! grep -qx 'success tooling' <<<"$states"; then
      last_any="$sha"
      if grep -qx 'success stack' <<<"$states"; then live_kind=stack; else live_kind=page; fi
    fi
    if [ -z "$last_stack" ] && grep -qx 'success stack' <<<"$states"; then last_stack="$sha"; stack_at="$at"; fi
    if [ -n "$last_stack" ] && [ -n "$last_any" ]; then break 2; fi
  done 3<<<"$listed"
  page=$((page + 1))
done

others="$(awk -F'\t' '$1 == "OPEN" { print $2 }' <<<"$issues" | paste -sd' ' -)"
if [ -n "$others" ]; then
  say "the open deploy-halt issue #${others// / #} stops every automatic deploy until a person closes it"
  exit 0
fi

mkdir -p "$logs"
chmod 700 "$logs"
export AWS_PROFILE="${AWS_PROFILE:-fbx-pilot}"
late_reading

git -C "$root" fetch -q origin main 2>/dev/null || stop "git fetch origin main failed"
to="$(git -C "$root" rev-parse refs/remotes/origin/main)"
bootstrap=no
if [ -z "$last_stack" ]; then
  if [ "$any" = yes ]; then
    halt "deploy-halt (no release): no successful stack deployment is recorded in environment pilot" "reason: no-stack-release (pilot deployments exist, but none has a success status whose description starts with stack)
run: $run_url

A person records the release the host runs (docs/pilot-runbook.md, automatic deploys) and closes this issue."
    stop "pilot deployments exist, but none is a successful stack deployment"
  fi
  last_stack="$(git -C "$root" show refs/remotes/origin/main:deploy/aws/pilot-release 2>/dev/null | tr -d '\n')" || true
  [[ "$last_stack" =~ ^[0-9a-f]{40}$ ]] || stop "no pilot deployment is recorded and deploy/aws/pilot-release on main holds no commit"
  bootstrap=yes
fi
from="$last_stack"
[ -n "$last_any" ] || last_any="$from"
newest_ready
if [ "$to" = "$last_any" ] || [ "$to" = "$from" ]; then say "nothing to deploy: the pilot runs $to, main's head"; exit 0; fi
if ! git -C "$root" cat-file -e "$from^{commit}" 2>/dev/null || ! git -C "$root" merge-base --is-ancestor "$from" "$to" 2>/dev/null; then
  halt "deploy-halt (not on main): the pilot's release ${from:0:12} is not an ancestor of main" "reason: not-on-main (the release $from, from the last successful stack deployment, is not an ancestor of main's head $to)
run: $run_url

A person decides what the pilot runs, records it (docs/pilot-runbook.md, automatic deploys) and closes this issue."
  stop "$from is not an ancestor of $to"
fi
declined_in_a_row=0
last_decline=""
for row in ${streak_rows[@]+"${streak_rows[@]}"}; do
  read -r row_sha row_kind row_at <<<"$row"
  [ "$row_sha" = "$to" ] || break
  [ "$row_kind" = declined ] || continue
  declined_in_a_row=$((declined_in_a_row + 1))
  [ -n "$last_decline" ] || last_decline="$row_at"
done
if [ "$declined_in_a_row" -ge 2 ]; then
  wait_s="$decline_wait_s"
  for ((n = 2; n < declined_in_a_row && wait_s < decline_wait_max_s; n++)); do wait_s=$((wait_s * 2)); done
  [ "$wait_s" -le "$decline_wait_max_s" ] || wait_s="$decline_wait_max_s"
  if [ $(($(date -u +%s) - last_decline)) -lt "$wait_s" ]; then
    echo "WAIT decline back-off: $to declined $declined_in_a_row times in a row; the next try is $wait_s s after the last decline"
    exit 0
  fi
fi

id="auto-$(date -u +%Y%m%d-%H%M%S)-${to:0:8}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || stop "the rollout id $id breaks the rollout script's id rule"
[ ! -e "$config/pilot-rollout-$id.jsonl" ] || stop "a rollout record for $id already exists"
if [ "$bootstrap" = yes ]; then
  set +e
  (cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$id" runs "$from") > "$logs/$id.runs.log" 2>&1
  rc=$?
  set -e
  case "$rc:$(head -n 1 "$logs/$id.runs.log")" in
    "0:RUNS "*) say "no pilot deployment is recorded yet; the host confirms it runs deploy/aws/pilot-release's $from" ;;
    "3:DIFFERS "*)
      halt "deploy-halt (bootstrap): the host does not run deploy/aws/pilot-release's ${from:0:12}" "reason: bootstrap-unconfirmed (no pilot deployment is recorded, and the host's images are not deploy/aws/pilot-release's $from)
run: $run_url
log on the deploy runner: $shown_logs/$id.runs.log

A person records the release the host runs as a stack deployment (docs/pilot-runbook.md, automatic deploys) and closes this issue."
      stop "the host does not run deploy/aws/pilot-release's $from; nothing is classed, rehearsed or deployed from it"
      ;;
    *) stop "pilot-rollout.sh $id runs exited $rc without RUNS or DIFFERS; the release is unconfirmed (log on the runner: $shown_logs/$id.runs.log)" ;;
  esac
fi
page_commit="$from"
[ "$live_kind" != page ] || page_commit="$last_any"
if [ "$resolved" = yes ]; then
  set +e
  state="$(cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$id" page-state 2>/dev/null)"
  rc=$?
  set -e
  printf '%s\n' "$state" > "$logs/$id.page-state.log"
  case "$rc:$(head -n 1 <<<"$state")" in
    "0:PAGE none") live_kind=stack; page_commit="$from"; say "a person resolved the newest deployment, so the page state comes from the host: no page release is live" ;;
    "0:PAGE live "*)
      page_commit="$(head -n 1 <<<"$state" | cut -d' ' -f3)"
      [[ "$page_commit" =~ ^[0-9a-f]{40}$ ]] || stop "pilot-rollout.sh $id page-state named no page commit"
      live_kind=page
      say "a person resolved the newest deployment, so the page state comes from the host: page release $page_commit is live"
      ;;
    *) stop "pilot-rollout.sh $id page-state exited $rc without a PAGE line; after a resolved failure the page state comes from the host" ;;
  esac
fi
say "the pilot runs $from (last deployed $last_any${live_kind:+, a $live_kind release live}); this run is for $to"

work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fbx-auto-deploy.XXXXXX")"
trap 'rm -rf "$work"' EXIT
case "$work/" in "$root"/*) stop "the input file would be inside the checkout ($work)" ;; esac
out="$work/input.json"
export FBX_PILOT_FRONT_RELEASE="$page_commit"
args=("$from" "$to" "$out" --registry)
[ "$live_kind" != page ] || args+=(--page-live)
set +e
said="$(cd "$root" && python3 -I deploy/aws/rollout/auto_input.py "${args[@]}" 2>/dev/null)"
rc=$?
set -e
first="$(head -n 1 <<<"$said")"
notes=""
case "$rc:$first" in
  "0:AUTO page")
    kind=page
    notes="$(tail -n +2 <<<"$said")"
    ;;
  "0:AUTO stack")
    kind=stack
    notes="$(tail -n +2 <<<"$said")"
    ;;
  "0:AUTO tooling")
    kind=tooling
    notes="$(tail -n +2 <<<"$said")"
    ;;
  "3:PLAN "*)
    names="${first#PLAN }"
    valid=yes
    why=""
    count=0
    IFS=, read -r -a listed_names <<<"$names"
    mapfile -t explained < <(tail -n +2 <<<"$said")
    [ "${#listed_names[@]}" -gt 0 ] && [ "${#explained[@]}" = "${#listed_names[@]}" ] || valid=no
    for name in "${listed_names[@]}"; do
      [[ "$name" =~ $name_rule ]] || valid=no
      line="${explained[$count]:-}"
      [[ "$line" == "$name: "* ]] && [[ "$line" =~ ^[[:print:]]+$ ]] || valid=no
      why="${why:+$why$'\n'}$line"
      count=$((count + 1))
    done
    if [ "$valid" = yes ]; then
      echo "PLAN $names"
      deploy_plan "${to:0:12}" "deploy-plan: ${to:0:12} cannot deploy" "$why

The only way on is a pull request that removes the cause."
      exit 0
    fi
    deploy_plan "${to:0:12}" "deploy-plan: ${to:0:12} input error" "reason: input-error (auto_input.py exited 3 without a PLAN line of bare names matching $name_rule and one '<name>: <why>' line per name)
commit: $to
run: $run_url

The only way on is a pull request that removes the cause."
    stop "auto_input.py answered PLAN outside its names-line contract"
    ;;
  *)
    deploy_plan "${to:0:12}" "deploy-plan: ${to:0:12} input error" "reason: input-error (deploy/aws/rollout/auto_input.py $from $to exited $rc without one AUTO or PLAN line)
commit: $to
run: $run_url

The only way on is a pull request that removes the cause."
    stop "auto_input.py exited $rc without one AUTO or PLAN line"
    ;;
esac
echo "AUTO $kind"
if [ -n "$notes" ]; then
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    [[ "$line" == "NOTE "* ]] && [[ "$line" =~ ^[[:print:]]+$ ]] || stop "auto_input.py printed an answer outside its AUTO and NOTE lines"
    echo "$line"
  done <<<"$notes"
fi

if [ "$kind" = page ] && [ ! -f "$root/deploy/aws/page-release.sh" ]; then
  say "AUTO page, but deploy/aws/page-release.sh is not in this checkout; $to goes through the stack path"
  kind=stack
fi
if [ "$kind" = page ]; then
  set +e
  (cd "$root" && bash check/ci_release_evidence.sh page "$to" "$from" "$page_commit") > /dev/null 2>&1
  rc=$?
  set -e
  case "$rc" in
    0) say "page evidence for $to: yes" ;;
    3) say "page evidence for $to: the change needs the full path; it deploys as a stack"; kind=stack ;;
    1) ci_wait_or_fail "page evidence" ;;
    *) stop "check/ci_release_evidence.sh page exited $rc" ;;
  esac
fi

second_red() {
  local red
  red="$(awk -v u="$runs_url" '$1 == "completed" && $2 != "success" { print "- " $2 ": " u "/" $4 }' <<<"$runs")"
  [ "$(wc -l <<<"$red")" -ge 2 ] || return 1
  echo "PLAN upgrade-check"
  deploy_plan "${to:0:12}" "deploy-plan: ${to:0:12} failed the upgrade check twice" "reason: upgrade-check (upgrade-snapshots did not end green on this head, nor did its one automatic second run; there is no third)
commit: $to (from $from)
runs, newest first:
$red

The way on is a pull request that removes the cause. If the runs show a fault of the runner or the network, start one more by hand on this head: gh workflow run upgrade-snapshots.yml --ref main. A green one lets the head deploy."
}
requests="$logs/upgrade-check-requests"
stack_evidence() {
  local unstarted asked listed line
  runs="$(api "$repo/actions/workflows/upgrade-snapshots.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    if r.get("head_branch") == "main" and r.get("event") in ("push", "workflow_dispatch"):
        print(r["status"], r.get("conclusion") or "none", r["event"], r["id"], r.get("updated_at") or "none", r.get("created_at") or "none")' 2>/dev/null)" || stop "the upgrade-snapshots runs answer has no workflow_runs list"
  unstarted="$(awk 'NF && $1 != "completed" && $1 != "in_progress" { r = $4 " " $6 } END { print r }' <<<"$runs")"
  [ -z "$unstarted" ] || late_check "$runs_url/${unstarted% *}" "${unstarted#* }"
  if grep -qvE '^(completed |$)' <<<"$runs"; then waiting "upgrade-snapshots running"; fi
  : >> "$requests"
  asked="$(awk -v t="$to" '$1 == t { print $2 }' "$requests")"
  listed="$(awk '$3 == "workflow_dispatch"' <<<"$runs")"
  if [ "$(grep -c . <<<"$asked")" -gt "$(grep -c . <<<"$listed")" ]; then
    late_check "none that GitHub lists, though it took the request" "$(tail -n 1 <<<"$asked")"
    waiting "upgrade-snapshots requested, not listed by GitHub yet"
  fi
  set +e
  needs="$(cd "$root" && python3 -I check/ci_release_evidence.py needs-snapshots "$from" "$to" 2>/dev/null)"
  rc=$?
  set -e
  [ "$rc" = 0 ] || stop "check/ci_release_evidence.py needs-snapshots exited $rc"
  case "$needs" in
    no | "no "*)
      say "snapshot evidence: no new run needed"
      if [[ "$runs" == "completed success "* ]] && grep -qvE '^completed success ' <<<"$runs"; then
        line="NOTE upgrade-check: the check on this commit ended red before it ended green: $(awk -v u="$runs_url" '{ s = $2 " " u "/" $4 (s ? ", then " s : "") } END { print s }' <<<"$runs")"
        echo "$line"
        notes="${notes:+$notes$'\n'}$line"
      fi
      ;;
    yes | "yes "*)
      if [ -n "$runs" ]; then
        read -r _ conclusion event run_id ended created <<<"$(head -n 1 <<<"$runs")"
        if [ "$conclusion" != success ]; then
          if second_red; then exit 0; fi
          say "upgrade-snapshots run $run_id ended $conclusion on $to; its one second run starts now"
        elif [ "$event" = workflow_dispatch ] && [[ ! "$created" < "$stack_at" ]]; then
          [ "$ended" != none ] || stop "upgrade-snapshots run $run_id, started for $to, succeeded with no end time; its age cannot be judged, so it is not started again"
          ended_at="$(date -u -d "$ended" +%s 2>/dev/null)" || stop "upgrade-snapshots run $run_id on $to has an unreadable end time; it is not started again"
          fresh="$(cd "$root" && python3 -I -B -c 'import sys; sys.path.insert(0, "check"); from ci_release_evidence import FRESH_S; print(FRESH_S)' 2>/dev/null)" || stop "could not read the snapshot freshness limit from check/ci_release_evidence.py"
          [[ "$fresh" =~ ^[0-9]+$ ]] || stop "check/ci_release_evidence.py gave no snapshot freshness limit"
          [ $(( $(date -u +%s) - ended_at )) -gt "$fresh" ] || stop "upgrade-snapshots run $run_id, started for $to, succeeded but needs-snapshots still says it does not cover the pilot's release $from; it is not started again"
        fi
      fi
      gh workflow run upgrade-snapshots.yml --ref main >/dev/null 2>&1 || stop "could not start upgrade-snapshots on main"
      echo "$to $(ago 0)" >> "$requests"
      waiting "upgrade-snapshots started"
      ;;
    *) stop "check/ci_release_evidence.py needs-snapshots answered neither yes nor no" ;;
  esac
  set +e
  (cd "$root" && FBX_PILOT_RELEASE="$from" bash check/ci_release_evidence.sh "$to") > /dev/null 2>&1
  rc=$?
  set -e
  case "$rc" in
    0) say "CI evidence for $to: yes" ;;
    1) ci_wait_or_fail "evidence gate" ;;
    *) stop "check/ci_release_evidence.sh exited $rc" ;;
  esac
}
if [ "$kind" = stack ]; then
  stack_evidence
  stack_images
elif [ "$kind" = page ]; then
  building="$(images_run)"
  images_fallback "$building" page-release.sh
fi

mkdir -p "$work/driver/deploy" || stop "could not make the runner's own deploy tools directory"
cp -a "$root/deploy/aws" "$work/driver/deploy/aws" || stop "could not copy the runner's own deploy tools"
git -C "$root" checkout -q --detach "$to" 2>/dev/null || stop "could not check out $to"
[ -z "$(git -C "$root" status --porcelain)" ] || stop "the checkout has changes; the rollout runs a clean checkout"

log="$logs/$id.log"
: > "$log"
chmod 600 "$log"
cp "$out" "$logs/$id.input.json"

record() {
  python3 -I -c '
import json, sys
to, rid, url, frm, notes, kind = sys.argv[1:]
stops = []
for line in notes.splitlines():
    if not line.strip():
        continue
    if line.startswith("NOTE "):
        name, _, why = line[5:].partition(": ")
        stops.append({"name": name, "why": why})
desc = f"{kind} rollout {rid}"
if stops:
    suffix = "" if len(stops) == 1 else "s"
    desc = f"{desc} ({len(stops)} reviewed stop{suffix})"
print(json.dumps({"ref": to, "environment": "pilot", "auto_merge": False, "required_contexts": [], "task": "deploy",
                  "transient_environment": False, "description": desc,
                  "payload": {"rollout": rid, "from": frm, "run": url, "reviewed_stops": stops}}))' \
    "$to" "$id" "$run_url" "$from" "$notes" "$kind" > "$work/deployment.json"
  dep="$(api -X POST "$repo/deployments" --input "$work/deployment.json" | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["id"])' 2>/dev/null)" || stop "GitHub did not record a deployment for $to"
  status in_progress "running $id"
  say "deployment $dep for $to is in progress as rollout $id; the full log stays on the deploy runner at $shown_logs/$id.log"
}
status() {
  python3 -I -c '
import json, sys
state, text, url = sys.argv[1:]
s = {"state": state, "description": text[:140], "environment": "pilot", "auto_inactive": False}
if url.startswith("http"):
    s["log_url"] = url
print(json.dumps(s))' "$1" "$2" "$run_url" > "$work/status.json"
  api -X POST "$repo/deployments/$dep/statuses" --input "$work/status.json" >/dev/null
}
if [ "$kind" = stack ]; then late_reading now; fi
record
trap 'say "interrupted; the failure is recorded when the step ends"' INT TERM

log_failed=no
logged() {
  local st
  set +e
  (cd "$root" && env -u SSH_AUTH_SOCK "$@") 2>&1 | tee -a "$log" | steps_only
  st=("${PIPESTATUS[@]}")
  set -e
  rc="${st[0]}"
  if [ "${st[1]}" != 0 ] || [ "${st[2]}" != 0 ]; then log_failed=yes; fi
}
logged_close() {
  (cd "$work/driver" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$id" close) 2>&1 | tee -a "$log" | steps_only || true
}
export FBX_PILOT_RELEASE="$from"
rc=0
if [ "$kind" = page ]; then
  say "AUTO page: deploy/aws/page-release.sh $to"
  logged bash deploy/aws/page-release.sh "$to"
  if [ "$rc" = 3 ] && [ "$log_failed" = no ]; then
    status inactive "page $id is not safe as a page; the full rollout follows in this run"
    say "page-release.sh exited 3: $to goes through the stack path's evidence before any stack rollout"
    kind=stack
    stack_evidence
    stack_images
    late_reading now
    rc=0
    record
  fi
fi
if [ "$kind" = stack ]; then
  say "AUTO stack: deploy/aws/pilot-rollout.sh $id all $to <input> --wait"
  logged bash deploy/aws/pilot-rollout.sh "$id" all "$to" "$out" --wait
fi
if [ "$kind" = tooling ]; then
  say "AUTO tooling: the range changes no running service, so nothing on the host is touched; $to is recorded as release $id"
fi

if [ "$rc" = 0 ] && [ "$log_failed" = no ]; then
  status success "$kind $id"
  if [ "$kind" = tooling ]; then say "PASS: tooling release $id recorded for $to; the exchange, its database and the page were not touched"; else say "PASS: $kind rollout $id deployed $to to the pilot"; fi
  exit 0
fi
if [ "$kind" = stack ] && [ "$log_failed" = no ] && [ "$rc" != 130 ] && [ "$rc" != 143 ] && declined="$(decline_of "$log" "$rc")"; then
  read -r declined_step declined_code <<<"$declined"
  status inactive "declined $id at $declined_step: $declined_code"
  count=$((declined_in_a_row + 1))
  say "rollout $id declined at $declined_step ($declined_code) before the play and dropped its host lock; no halt, a later run tries again after the back-off ($count in a row for $to)"
  if [ "$count" -ge 3 ]; then
    decline_notice "deploy-plan: ${to:0:12} declined three times" "reason: declined (the rollout stopped before the play and dropped its own host lock, $count runs in a row for this head)
commit: $to (from $from)
declines in a row: $count
last decline: rollout $id at $declined_step ($declined_code)
run: $run_url
log on the deploy runner: $shown_logs/$id.log

Nothing waits on this issue: runs try this head again, the next one at once, then after a back-off that doubles from $decline_wait_s s to at most $decline_wait_max_s s, and the first run that passes the play deploys it."
  fi
  exit 0
fi
failed_step="$(grep -oE '^FAIL [A-Za-z0-9-]{1,20}:' "$log" | tail -n 1 | sed -E 's/^FAIL //; s/:$//')" || true
[ -n "$failed_step" ] || failed_step="$(grep -oE '^(STOP|CLOSED) [A-Za-z0-9-]{1,20}:' "$log" | tail -n 1 | sed -E 's/^[A-Z]+ //; s/:$//')" || true
[ -n "$failed_step" ] || failed_step="unknown"
case "$log_failed:$kind:$rc" in
  yes:*) reason="log-write-failed" ;;
  *:*:130 | *:*:143) reason=interrupted ;;
  *:stack:46) reason="snapshot-breach" ;;
  *:page:2) reason="page-lock-held" ;;
  *:page:*) reason="page-failed" ;;
  *) reason="rollout-failed" ;;
esac
rollout_record="$config/pilot-rollout-$id.jsonl"
failure="rollout: $id ($kind)
commit: $to (from $from)
failing step: $failed_step
reason: $reason (exit $rc)
run: $run_url
log on the deploy runner: $shown_logs/$id.log (input $shown_logs/$id.input.json, rollout record ~/.config/fbx/pilot-rollout-$id.jsonl)"
if [ "$kind" = stack ] && grep -qsE '"step":"W8","event":"end",.*"exit":0\}' "$rollout_record"; then
  if ! grep -qE '"step":"all","event":"live-closed"|"step":"U12","event":"end",.*"exit":0\}' "$rollout_record"; then
    say "W8 passed and the rollout did not close; this runner's own copy of the rollout script drops its host lock"
    logged_close
  fi
  if grep -qE '"step":"all","event":"live-closed"|"step":"U12","event":"end",.*"exit":0\}' "$rollout_record"; then
    status success "stack $id"
    finding="$(grep -m1 '^FAIL writer-stops:' "$log" || true)"
    issue_title="deploy-plan: stack rollout $id is live with a health finding"
    [ -z "$finding" ] || issue_title="deploy-plan: stack rollout $id is live, writer stopped during the rollout"
    decline_notice "$issue_title" "$failure${finding:+
finding: $finding}

W8 passed, the pilot runs $to, and the rollout released its host lock. The run failed at $failed_step. Nothing waits on this issue."
  else
    halt "deploy-halt (lock unconfirmed): stack rollout $id is live [rollout $id]" "$failure

W8 passed and the pilot runs $to. The rollout could not confirm that it released its host lock. Check the host lock before closing this issue."
    status success "stack $id"
  fi
  stop "stack rollout $id is live but exited $rc at $failed_step ($reason)"
fi
status failure "failed $id ($reason)" || say "could not record the failure status of deployment $dep"
title="deploy-halt (failed): $kind rollout exited $rc at $failed_step [rollout $id]"
[ "$reason" != page-lock-held ] || title="deploy-halt (failed, a person now): page rollout left the host lock held [rollout $id]"
halt "$title" "$failure

Nothing was rolled back; the host is as the step left it. Every automatic deploy waits until a person closes this issue."
stop "$kind rollout $id exited $rc at $failed_step ($reason)"

#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in awk bash chmod cp cut date dirname env gh git grep head mkdir mktemp paste python3 rm sed tail tee tr; do command -v "$tool" >/dev/null || { echo "auto-deploy: $tool is required" >&2; exit 1; }; done
[ "$#" = 0 ] || { echo "usage: deploy/aws/auto-deploy.sh (no arguments; FBX_DEPLOY_ACCEPT names the stops a person accepts, comma-separated)" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
logs="${FBX_DEPLOY_LOGS:-$HOME/.local/state/fbx-deploy}"
accept="${FBX_DEPLOY_ACCEPT:-}"
[[ "$accept" != *$'\n'* ]] || { echo "auto-deploy: FBX_DEPLOY_ACCEPT holds a line break" >&2; exit 2; }
if [ -n "${GITHUB_RUN_ID:-}" ]; then run_url="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/actions/runs/$GITHUB_RUN_ID"; else run_url="no GitHub Actions run"; fi
shown_logs="${logs/#$HOME/\~}"
repo="repos/{owner}/{repo}"
step_lines='^(PASS|FAIL|STOP|SKIP|OUTAGE|CLOSED|BREACH) '
name_rule='^[A-Za-z0-9 _.:/=+@()-]+$'

say() { echo "auto-deploy: $*"; }
stop() { echo "auto-deploy: STOP: $*" >&2; exit 1; }
api() { gh api "$@" || stop "gh api $* failed"; }
scrub() {
  sed -u -E 's/arn:aws[a-z-]*:[^ ]*/<arn>/g; s/(AKIA|ASIA)[A-Z0-9]{16}/<key>/g; s/gh[pousr]_[A-Za-z0-9]+/<token>/g; s/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/<address>/g; s/([0-9]{1,3}\.){3}[0-9]{1,3}/<address>/g; s/([0-9a-fA-F]{1,4}:){2,7}[0-9a-fA-F]{1,4}/<address>/g; s/(^|[^0-9a-fA-F])[0-9]{12}([^0-9a-fA-F]|$)/\1<account>\2/g; s/(^|[^0-9a-zA-Z])i-[0-9a-f]{8,17}/\1<instance>/g; s/^(.{400}).*/\1/'
}
halt() {
  local file
  file="$(mktemp)"
  printf '%s\n' "$2" > "$file"
  gh issue create --label deploy-halt --title "$1" --body-file "$file" >/dev/null || { rm -f "$file"; stop "could not open the deploy-halt issue '$1'"; }
  rm -f "$file"
  say "opened a deploy-halt issue: $1"
}

issues="$(gh issue list --label deploy-halt --state all --json number,title,state,body --limit 1000 | python3 -I -c '
import json, re, sys
for i in json.load(sys.stdin):
    rollout = re.search(r"\[rollout ([a-z0-9-]+)\]", i["title"])
    stops = re.search(r"^stops: (.*)$", i.get("body") or "", re.M)
    kind = "plan" if i["title"].startswith("deploy-halt (plan):") else "other"
    print("\t".join([i["state"].upper(), str(i["number"]), kind, rollout.group(1) if rollout else "-", stops.group(1) if stops else "-"]))')" || stop "could not list the deploy-halt issues"
issue_of() { awk -F'\t' -v r="$1" '$4 == r { print $1 " " $2; exit }' <<<"$issues"; }

page=1
newest=yes
any=no
last_any=""
last_stack=""
while :; do
  listed="$(api "$repo/deployments?environment=pilot&per_page=100&page=$page" | python3 -I -c '
import json, sys
for d in json.load(sys.stdin):
    p = d.get("payload") if isinstance(d.get("payload"), dict) else {}
    print(d["id"], d["sha"], p.get("rollout") or "unnamed")')" || stop "the pilot deployments answer is not a list of deployments"
  [ -n "$listed" ] || break
  any=yes
  while read -r dep sha rollout <&3; do
    states="$(api "$repo/deployments/$dep/statuses?per_page=100" | python3 -I -c '
import json, sys
s = json.load(sys.stdin)
print(s[0]["state"] if s else "none")
for x in s:
    if x["state"] == "success":
        print("success " + ((x.get("description") or "").split(" ") + [""])[0])')" || stop "the statuses of deployment $dep are not a list"
    if [ "$newest" = yes ]; then
      newest=no
      latest="$(head -n 1 <<<"$states")"
      case "$latest" in
        failure | error | queued | pending | in_progress | none)
          read -r held number <<<"$(issue_of "$rollout")" || true
          case "${held:-}" in
            OPEN) say "deploy-halt #$number for rollout $rollout ($latest) is open; every automatic deploy waits until a person closes it"; exit 0 ;;
            CLOSED) say "the newest deployment, rollout $rollout, ended $latest, and a person closed deploy-halt #$number; going on" ;;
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
    if [ -z "$last_any" ] && grep -q '^success' <<<"$states"; then last_any="$sha"; fi
    if [ -z "$last_stack" ] && grep -qx 'success stack' <<<"$states"; then last_stack="$sha"; fi
    if [ -n "$last_stack" ] && [ -n "$last_any" ]; then break 2; fi
  done 3<<<"$listed"
  page=$((page + 1))
done

others="$(awk -F'\t' '$1 == "OPEN" && $3 == "other" { print $2 }' <<<"$issues" | paste -sd' ' -)"
plan_rows="$(awk -F'\t' '$1 == "OPEN" && $3 == "plan"' <<<"$issues")"
plans="$(awk -F'\t' '{ print $2 }' <<<"$plan_rows" | paste -sd' ' -)"
if [ -n "$others" ]; then
  [ -z "$accept" ] || stop "accept passes only a plan halt whose stops it names exactly, and deploy-halt #${others// / #} is open"
  say "the open deploy-halt issue #${others// / #} stops every automatic deploy until a person closes it"
  exit 0
fi
if [ -n "$plans" ]; then
  if [ -z "$accept" ]; then say "the open deploy-halt issue #${plans// / #} waits for a person to accept its stops (gh workflow run deploy-pilot.yml -f accept=<names>)"; exit 0; fi
  unmatched="$(awk -F'\t' -v a="$accept" '$5 != a { print $2 }' <<<"$plan_rows" | paste -sd' ' -)"
  [ -z "$unmatched" ] || stop "accept '$accept' is not exactly the stops of deploy-halt #${unmatched// / #}"
fi

git -C "$root" fetch -q origin main || stop "git fetch origin main failed"
to="$(git -C "$root" rev-parse refs/remotes/origin/main)"
if [ -z "$last_stack" ]; then
  if [ "$any" = yes ]; then
    halt "deploy-halt (no release): no successful stack deployment is recorded in environment pilot" "reason: no-stack-release (pilot deployments exist, but none has a success status whose description starts with stack)
run: $run_url

A person records the release the host runs (docs/pilot-runbook.md, automatic deploys) and closes this issue."
    stop "pilot deployments exist, but none is a successful stack deployment"
  fi
  last_stack="$(git -C "$root" show refs/remotes/origin/main:deploy/aws/pilot-release 2>/dev/null | tr -d '\n')" || true
  [[ "$last_stack" =~ ^[0-9a-f]{40}$ ]] || stop "no pilot deployment is recorded and deploy/aws/pilot-release on main holds no commit"
  say "no pilot deployment is recorded yet; the release is deploy/aws/pilot-release's $last_stack"
fi
from="$last_stack"
[ -n "$last_any" ] || last_any="$from"
if [ "$to" = "$last_any" ] || [ "$to" = "$from" ]; then say "nothing to deploy: the pilot runs $to, main's head"; exit 0; fi
if ! git -C "$root" cat-file -e "$from^{commit}" 2>/dev/null || ! git -C "$root" merge-base --is-ancestor "$from" "$to"; then
  halt "deploy-halt (not on main): the pilot's release ${from:0:12} is not an ancestor of main" "reason: not-on-main (the release $from, from the last successful stack deployment, is not an ancestor of main's head $to)
run: $run_url

A person decides what the pilot runs, records it (docs/pilot-runbook.md, automatic deploys) and closes this issue."
  stop "$from is not an ancestor of $to"
fi
say "the pilot runs $from (last deployed $last_any); main's head is $to"

set +e
needs="$(cd "$root" && python3 -I check/ci_release_evidence.py needs-snapshots "$from" "$to")"
rc=$?
set -e
[ "$rc" = 0 ] || stop "check/ci_release_evidence.py needs-snapshots exited $rc"
[[ "$needs" != *$'\n'* ]] || stop "check/ci_release_evidence.py needs-snapshots answered more than one line"
case "$needs" in
  yes | "yes "*)
    runs="$(api "$repo/actions/workflows/upgrade-snapshots.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    print(r["status"], r.get("conclusion") or "none", r["id"])')" || stop "the upgrade-snapshots runs answer has no workflow_runs list"
    done_run="$(grep -E '^completed success ' <<<"$runs" | head -n 1 | sed 's/.* //')" || true
    if [ -n "$done_run" ]; then
      say "snapshot evidence is needed; upgrade-snapshots run $done_run succeeded on $to"
    else
      going="$(grep -E '^(queued|in_progress|waiting|requested|pending) ' <<<"$runs" | head -n 1 | sed 's/.* //')" || true
      if [ -n "$going" ]; then echo "WAIT upgrade-snapshots run $going for $to is queued or running; its end starts this workflow again"; exit 0; fi
      ended="$(grep -E '^completed ' <<<"$runs" | head -n 1)" || true
      [ -z "$ended" ] || stop "upgrade-snapshots run ${ended##* } on $to ended $(cut -d' ' -f2 <<<"$ended"); it is never started twice for one commit, so a later commit or a person's rerun goes on"
      gh workflow run upgrade-snapshots.yml --ref main >/dev/null || stop "could not start upgrade-snapshots on main"
      echo "WAIT started upgrade-snapshots on main for $to, as a journal or snapshot format path moved; its end starts this workflow again"
      exit 0
    fi
    ;;
  no | "no "*) say "snapshot evidence: $(scrub <<<"$needs")" ;;
  *) stop "check/ci_release_evidence.py needs-snapshots answered '$(scrub <<<"$needs")', not a yes or no line" ;;
esac

set +e
answer="$(cd "$root" && bash check/ci_release_evidence.sh "$to" 2>&1)"
rc=$?
set -e
case "$rc" in
  0) say "CI evidence for $to: $(head -c 300 <<<"$answer" | scrub)" ;;
  1)
    ci="$(api "$repo/actions/workflows/ci.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    if r.get("head_branch") == "main" and r.get("event") in ("push", "schedule", "workflow_dispatch"):
        print(r["status"], r.get("conclusion") or "none", r["id"])')" || stop "the ci runs answer has no workflow_runs list"
    going="$(grep -vE '^completed ' <<<"$ci" | grep . | head -n 1 | sed 's/.* //')" || true
    if [ -n "$going" ]; then echo "WAIT CI run $going on $to is still running; its end starts this workflow again"; exit 0; fi
    if [ -z "$ci" ]; then echo "WAIT no CI run on main has started for $to yet"; exit 0; fi
    green="$(grep -E '^completed success ' <<<"$ci" | head -n 1 | sed 's/.* //')" || true
    [ -n "$green" ] || stop "CI run $(head -n 1 <<<"$ci" | sed 's/.* //') on $to ended $(head -n 1 <<<"$ci" | cut -d' ' -f2); nothing is deployed, and a later green commit may deploy"
    stop "CI run $green on $to succeeded, but the evidence gate says no: $(head -c 300 <<<"$answer" | scrub)"
    ;;
  *) stop "check/ci_release_evidence.sh exited $rc: $(head -c 300 <<<"$answer" | scrub)" ;;
esac

work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fbx-auto-deploy.XXXXXX")"
trap 'rm -rf "$work"' EXIT
case "$work/" in "$root"/*) stop "the input file would be inside the checkout ($work)" ;; esac
out="$work/input.json"
args=("$from" "$to" "$out")
[ -z "$accept" ] || args+=(--accept "$accept")
set +e
said="$(cd "$root" && python3 -I deploy/aws/rollout/auto_input.py "${args[@]}" 2>/dev/null)"
rc=$?
set -e
case "$rc:$said" in
  "0:AUTO page") kind=page ;;
  "0:AUTO stack") kind=stack ;;
  "3:PLAN "*)
    [ -z "$accept" ] || stop "the accepted stops '$accept' do not clear $to; auto_input.py still needs a person"
    names=""
    valid=yes
    while IFS= read -r name; do
      [[ "$name" =~ $name_rule ]] || valid=no
      names="${names:+$names,}$name"
    done < <(sed 's/; /\n/g' <<<"${said#PLAN }")
    if [ "$valid" = yes ] && [[ "$said" != *$'\n'* ]] && [ -n "$names" ]; then
      halt "deploy-halt (plan): ${to:0:12} needs a person to accept its stops" "stops: $names
commit: $to (the pilot runs $from)
reason: plan (a class that needs a person)
run: $run_url

To deploy it as it is, a person runs:

    gh workflow run deploy-pilot.yml --ref main -f accept='$names'

That run passes this issue only while no other deploy-halt issue is open, and closes it when the deploy succeeds."
      echo "PLAN $names"
      exit 1
    fi
    halt "deploy-halt (input): auto_input.py named stops this script cannot quote, on ${to:0:12}" "reason: input-error (auto_input.py exited 3 with a stop name outside $name_rule)
commit: $to
run: $run_url

A person reads the input builder's answer on the deploy runner and closes this issue."
    stop "auto_input.py named stops outside $name_rule"
    ;;
  *)
    halt "deploy-halt (input): auto_input.py exited $rc on ${to:0:12}" "reason: input-error (deploy/aws/rollout/auto_input.py $from $to exited $rc without one AUTO or PLAN line)
commit: $to
run: $run_url

A person fixes the input builder or its inputs and closes this issue."
    stop "auto_input.py exited $rc without one AUTO or PLAN line"
    ;;
esac
echo "AUTO $kind"

id="auto-$(date -u +%Y%m%d-%H%M%S)-${to:0:8}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || stop "the rollout id $id breaks the rollout script's id rule"
[ ! -e "$config/pilot-rollout-$id.jsonl" ] || stop "a rollout record for $id already exists"

export AWS_PROFILE="${AWS_PROFILE:-fbx-pilot}"
set +e
idle="$(cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$id" idle 2>/dev/null)"
rc=$?
set -e
case "$rc:$(head -n 1 <<<"$idle")" in
  "0:IDLE "*) say "$(head -n 1 <<<"$idle" | scrub)" ;;
  "3:WAIT "*) head -n 1 <<<"$idle" | scrub; exit 0 ;;
  *) stop "pilot-rollout.sh $id idle exited $rc without an IDLE or WAIT line" ;;
esac

git -C "$root" fetch -q origin main || stop "git fetch origin main failed"
now="$(git -C "$root" rev-parse refs/remotes/origin/main)"
if [ "$now" != "$to" ]; then say "main moved from $to to $now while this run prepared; nothing was deployed, and the next run deploys the newer head"; exit 0; fi
git -C "$root" checkout -q --detach "$to" || stop "could not check out $to"
[ -z "$(git -C "$root" status --porcelain)" ] || stop "the checkout has changes; the rollout runs a clean checkout"

mkdir -p "$logs"
chmod 700 "$logs"
log="$logs/$id.log"
: > "$log"
chmod 600 "$log"
cp "$out" "$logs/$id.input.json"

python3 -I -c '
import json, sys
to, rid, url, frm = sys.argv[1:]
print(json.dumps({"ref": to, "environment": "pilot", "auto_merge": False, "required_contexts": [], "task": "deploy",
                  "transient_environment": False, "description": f"rollout {rid}", "payload": {"rollout": rid, "from": frm, "run": url}}))' \
  "$to" "$id" "$run_url" "$from" > "$work/deployment.json"
dep="$(api -X POST "$repo/deployments" --input "$work/deployment.json" | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["id"])')" || stop "GitHub did not record a deployment for $to"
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
status in_progress "running $id"
say "deployment $dep for $to is in progress as rollout $id; the full log stays on the deploy runner at $shown_logs/$id.log"
trap 'say "interrupted; the failure is recorded when the step ends"' INT TERM

log_failed=no
logged() {
  local st
  set +e
  (cd "$root" && env -u SSH_AUTH_SOCK "$@") 2>&1 | tee -a "$log" | { grep --line-buffered -E "$step_lines" || [ "$?" = 1 ]; } | scrub
  st=("${PIPESTATUS[@]}")
  set -e
  rc="${st[0]}"
  if [ "${st[1]}" != 0 ] || [ "${st[2]}" != 0 ] || [ "${st[3]}" != 0 ]; then log_failed=yes; fi
}
export FBX_PILOT_RELEASE="$from"
rc=0
if [ "$kind" = page ]; then
  if [ -f "$root/deploy/aws/page-release.sh" ]; then
    say "AUTO page: deploy/aws/page-release.sh $to"
    logged bash deploy/aws/page-release.sh "$to"
    if [ "$rc" = 3 ] && [ "$log_failed" = no ]; then say "page-release.sh exited 3: the full rollout ships $to"; kind=stack; rc=0; fi
  else
    say "AUTO page, but deploy/aws/page-release.sh is not in this checkout; the full rollout ships $to"
    kind=stack
  fi
fi
if [ "$kind" = stack ]; then
  say "AUTO stack: deploy/aws/pilot-rollout.sh $id all $to <input> --wait"
  logged bash deploy/aws/pilot-rollout.sh "$id" all "$to" "$out" --wait
fi

if [ "$rc" = 0 ] && [ "$log_failed" = no ]; then
  status success "$kind $id"
  for n in $plans; do gh issue close "$n" --comment "Accepted by $run_url: $kind rollout $id deployed $to." >/dev/null || say "could not close deploy-halt #$n"; done
  say "PASS: $kind rollout $id deployed $to to the pilot"
  exit 0
fi
failed_step="$(grep -oE '^FAIL [A-Za-z0-9-]{1,20}:' "$log" | tail -n 1 | sed -E 's/^FAIL //; s/:$//')" || true
[ -n "$failed_step" ] || failed_step="$(grep -oE '^(STOP|CLOSED) [A-Za-z0-9-]{1,20}:' "$log" | tail -n 1 | sed -E 's/^[A-Z]+ //; s/:$//')" || true
[ -n "$failed_step" ] || failed_step="unknown"
case "$log_failed:$kind:$rc" in
  yes:*) reason=log-write-failed ;;
  *:*:130 | *:*:143) reason=interrupted ;;
  *:stack:46) reason=snapshot-breach ;;
  *:page:2) reason=page-lock-held ;;
  *:page:*) reason=page-failed ;;
  *) reason=rollout-failed ;;
esac
status failure "failed $id ($reason)" || say "could not record the failure status of deployment $dep"
title="deploy-halt (failed): $kind rollout exited $rc at $failed_step [rollout $id]"
[ "$reason" != page-lock-held ] || title="deploy-halt (failed, a person now): page rollout left the host lock held [rollout $id]"
halt "$title" "rollout: $id ($kind)
commit: $to (from $from)
failing step: $failed_step
reason: $reason (exit $rc)
run: $run_url
log on the deploy runner: $shown_logs/$id.log (input $shown_logs/$id.input.json, rollout record ~/.config/fbx/pilot-rollout-$id.jsonl)

Nothing was rolled back; the host is as the step left it. Every automatic deploy waits until a person closes this issue; accept does not pass it."
stop "$kind rollout $id exited $rc at $failed_step ($reason)"

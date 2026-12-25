#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in bash cp cut date dirname env gh git grep head mkdir mktemp paste pgrep python3 rm sed sleep tail tee tr; do command -v "$tool" >/dev/null || { echo "auto-deploy: $tool is required" >&2; exit 1; }; done
[ "$#" = 0 ] || { echo "usage: deploy/aws/auto-deploy.sh (no arguments; FBX_DEPLOY_ACCEPT names the stops a person accepts, comma-separated)" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
logs="${FBX_DEPLOY_LOGS:-$HOME/.local/state/fbx-deploy}"
every="${FBX_DEPLOY_WAIT_EVERY:-60}"
accept="${FBX_DEPLOY_ACCEPT:-}"
[[ "$every" =~ ^[1-9][0-9]*$ ]] || { echo "auto-deploy: FBX_DEPLOY_WAIT_EVERY must be a positive whole number of seconds, not '$every'" >&2; exit 2; }
[[ "$accept" != *$'\n'* ]] || { echo "auto-deploy: FBX_DEPLOY_ACCEPT holds a line break" >&2; exit 2; }
if [ -n "${GITHUB_RUN_ID:-}" ]; then run_url="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/actions/runs/$GITHUB_RUN_ID"; else run_url="no GitHub Actions run"; fi
shown_logs="${logs/#$HOME/\~}"
plan_title="deploy-halt (plan):"
repo="repos/{owner}/{repo}"

say() { echo "auto-deploy: $*"; }
stop() { echo "auto-deploy: STOP: $*" >&2; exit 1; }
api() { gh api "$@" || stop "gh api $* failed"; }
scrub() {
  sed -E 's/arn:aws[a-z-]*:[^ ]*/<arn>/g; s/gh[pousr]_[A-Za-z0-9]+/<token>/g; s/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/<address>/g; s/([0-9]{1,3}\.){3}[0-9]{1,3}/<address>/g; s/(^|[^0-9a-fA-F])[0-9]{12}([^0-9a-fA-F]|$)/\1<account>\2/g; s/(^|[^0-9a-zA-Z])i-[0-9a-f]{8,17}/\1<instance>/g' | cut -c1-400
}
halt() {
  local file
  file="$(mktemp)"
  printf '%s\n' "$2" > "$file"
  gh issue create --label deploy-halt --title "$1" --body-file "$file" >/dev/null || { rm -f "$file"; stop "could not open the deploy-halt issue '$1'"; }
  rm -f "$file"
  say "opened a deploy-halt issue: $1"
}

halts="$(gh issue list --label deploy-halt --state open --json number,title --limit 100 | python3 -I -c '
import json, sys
for i in json.load(sys.stdin):
    print(("plan " if i["title"].startswith(sys.argv[1]) else "other ") + str(i["number"]))' "$plan_title")" || stop "could not list the open deploy-halt issues"
others="$(sed -n 's/^other //p' <<<"$halts" | paste -sd' ' -)"
plans="$(sed -n 's/^plan //p' <<<"$halts" | paste -sd' ' -)"
if [ -n "$others" ]; then say "the open deploy-halt issue #${others// / #} stops every automatic deploy until a person closes it"; exit 0; fi
if [ -n "$plans" ] && [ -z "$accept" ]; then say "the open deploy-halt issue #${plans// / #} waits for a person to accept its stops (gh workflow run deploy-pilot.yml -f accept=<names>)"; exit 0; fi

git -C "$root" fetch -q origin main || stop "git fetch origin main failed"
to="$(git -C "$root" rev-parse refs/remotes/origin/main)"

deployments="$(api "$repo/deployments?environment=pilot&per_page=100")"
listed="$(python3 -I -c '
import json, sys
for d in json.load(sys.stdin):
    p = d.get("payload") if isinstance(d.get("payload"), dict) else {}
    print(d["id"], d["sha"], p.get("rollout") or "unnamed")' <<<"$deployments")" || stop "the pilot deployments answer is not a list of deployments"
newest=yes
last_any=""
last_stack=""
while read -r dep sha rollout <&3; do
  [ -n "$dep" ] || continue
  states="$(api "$repo/deployments/$dep/statuses?per_page=100" | python3 -I -c '
import json, sys
s = json.load(sys.stdin)
print(s[0]["state"] if s else "none")
for x in s:
    if x["state"] == "success":
        print("success " + ((x.get("description") or "").split(" ") + [""])[0])')" || stop "the statuses of deployment $dep are not a list"
  if [ "$newest" = yes ]; then
    newest=no
    case "$(head -n 1 <<<"$states")" in
      queued | pending | in_progress | none)
        halt "deploy-halt (host unknown): rollout $rollout is still recorded in progress" "The newest pilot deployment, $dep for $sha (rollout $rollout), is recorded as in progress, and no deploy run is finishing it: deploys run one at a time, so the run that recorded it ended without recording its end. What the host runs is unknown.

A person checks the host (\`deploy/aws/pilot-rollout.sh <new id> probe\`), records the deployment's real end (docs/pilot-runbook.md, automatic deploys), and closes this issue. Seen by $run_url."
        stop "deployment $dep (rollout $rollout) is recorded in progress; the host is unknown"
        ;;
    esac
  fi
  if [ -z "$last_any" ] && grep -q '^success' <<<"$states"; then last_any="$sha"; fi
  if [ -z "$last_stack" ] && grep -qx 'success stack' <<<"$states"; then last_stack="$sha"; fi
  if [ -n "$last_any" ] && [ -n "$last_stack" ]; then break; fi
done 3<<<"$listed"
if [ -z "$last_stack" ]; then
  last_stack="$(git -C "$root" show refs/remotes/origin/main:deploy/aws/pilot-release 2>/dev/null | tr -d '\n')" || true
  [[ "$last_stack" =~ ^[0-9a-f]{40}$ ]] || stop "no successful stack deployment is recorded in environment pilot and deploy/aws/pilot-release on main holds no commit"
  say "no successful stack deployment is recorded in environment pilot; the release is deploy/aws/pilot-release's $last_stack"
fi
from="$last_stack"
[ -n "$last_any" ] || last_any="$from"
if [ "$to" = "$last_any" ] || [ "$to" = "$from" ]; then say "nothing to deploy: the pilot runs $to, main's head"; exit 0; fi
if ! git -C "$root" cat-file -e "$from^{commit}" 2>/dev/null || ! git -C "$root" merge-base --is-ancestor "$from" "$to"; then
  halt "deploy-halt (not on main): the pilot's release ${from:0:12} is not an ancestor of main" "The pilot's release $from, from the last successful stack deployment in environment pilot (or deploy/aws/pilot-release), is not an ancestor of main's head $to, so no diff from it can be trusted. A person decides what the pilot runs, records it (docs/pilot-runbook.md, automatic deploys) and closes this issue. Seen by $run_url."
  stop "$from is not an ancestor of $to"
fi
say "the pilot runs $from (last deployed ${last_any}); main's head is $to"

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
    done_run="$(grep -E '^completed success ' <<<"$runs" | head -n 1 | cut -d' ' -f3)" || true
    if [ -n "$done_run" ]; then
      say "snapshot evidence is needed ($needs); upgrade-snapshots run $done_run succeeded on $to"
    else
      going="$(grep -E '^(queued|in_progress|waiting|requested|pending) ' <<<"$runs" | head -n 1 | cut -d' ' -f3)" || true
      if [ -n "$going" ]; then say "upgrade-snapshots run $going for $to is queued or running; its end starts this workflow again"; exit 0; fi
      failed="$(grep -E '^completed (failure|timed_out|startup_failure|action_required) ' <<<"$runs" | head -n 1)" || true
      if [ -n "$failed" ]; then
        halt "deploy-halt (snapshots): upgrade-snapshots failed on ${to:0:12}" "Main's head $to needs snapshot evidence ($needs), and upgrade-snapshots run ${failed##* } on it ended ${failed#completed }. It is not started again by itself. A person reads that run, reruns it or merges a fix, and closes this issue. Seen by $run_url."
        stop "upgrade-snapshots run ${failed##* } on $to did not succeed"
      fi
      gh workflow run upgrade-snapshots.yml --ref main >/dev/null || stop "could not start upgrade-snapshots on main"
      say "snapshot evidence is needed ($needs); started upgrade-snapshots on main for $to; its end starts this workflow again"
      exit 0
    fi
    ;;
  no | "no "*) say "snapshot evidence: $needs" ;;
  *) stop "check/ci_release_evidence.py needs-snapshots answered '$needs', not a yes or no line" ;;
esac

set +e
answer="$(cd "$root" && bash check/ci_release_evidence.sh "$to" 2>&1)"
rc=$?
set -e
case "$rc" in
  0) say "CI evidence for $to: $(head -c 300 <<<"$answer")" ;;
  1) say "no CI evidence for $to yet; a later run deploys it once its evidence is green: $(head -c 300 <<<"$answer")"; exit 0 ;;
  *) stop "check/ci_release_evidence.sh exited $rc: $(head -c 300 <<<"$answer" | scrub)" ;;
esac

mkdir -p "$logs"
work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fbx-auto-deploy.XXXXXX")"
trap 'rm -rf "$work"' EXIT
case "$work/" in "$root"/*) stop "the input file would be inside the checkout ($work)" ;; esac
out="$work/input.json"
args=("$from" "$to" "$out")
[ -z "$accept" ] || args+=(--accept "$accept")
set +e
said="$(cd "$root" && python3 -I deploy/aws/rollout/auto_input.py "${args[@]}" 2>"$work/auto_input.err")"
rc=$?
set -e
case "$rc:$said" in
  "0:AUTO page") kind=page ;;
  "0:AUTO stack") kind=stack ;;
  "3:PLAN "*)
    [[ "$said" != *$'\n'* ]] || stop "auto_input.py exited 3 with more than one line"
    if [ -n "$plans" ]; then stop "the accepted stops '$accept' do not clear $to: $said; deploy-halt #${plans// / #} stays open"; fi
    names="$(sed 's/; /,/g' <<<"${said#PLAN }")"
    halt "$plan_title ${to:0:12} needs a person to accept its stops" "Main's head $to (the pilot runs $from) falls in a class that needs a person:

    $said

To deploy it as it is, a person runs:

    gh workflow run deploy-pilot.yml --ref main -f accept='$names'

That run proceeds while this issue is open and closes it when the deploy succeeds. Seen by $run_url."
    stop "$said"
    ;;
  *)
    halt "deploy-halt (input): auto_input.py could not class ${to:0:12}" "deploy/aws/rollout/auto_input.py $from $to exited $rc and said:

    $(head -n 3 <<<"$said" | scrub)
    $(tail -n 3 "$work/auto_input.err" | scrub)

A person fixes the input builder or its inputs and closes this issue. Seen by $run_url."
    stop "auto_input.py exited $rc: $(head -n 1 <<<"$said" | scrub)"
    ;;
esac

id="auto-$(date -u +%Y%m%d-%H%M%S)-${to:0:8}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || stop "the rollout id $id breaks the rollout script's id rule"
[ ! -e "$config/pilot-rollout-$id.jsonl" ] || stop "a rollout record for $id already exists"

while :; do
  rc=0
  pgrep -x timeshift >/dev/null || rc=$?
  case "$rc" in
    0) say "timeshift is taking a disk snapshot on this box; waiting $every s" ;;
    1) break ;;
    *) stop "pgrep -x timeshift exited $rc" ;;
  esac
  sleep "$every"
done

git -C "$root" fetch -q origin main || stop "git fetch origin main failed"
now="$(git -C "$root" rev-parse refs/remotes/origin/main)"
if [ "$now" != "$to" ]; then say "main moved from $to to $now while this run prepared; nothing was deployed, and the next run deploys the newer head"; exit 0; fi
git -C "$root" checkout -q --detach "$to" || stop "could not check out $to"
[ -z "$(git -C "$root" status --porcelain)" ] || stop "the checkout has changes; the rollout runs a clean checkout"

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
say "deployment $dep for $to is in progress as rollout $id"
trap 'say "interrupted; the failure is recorded when the step ends"' INT TERM

log="$logs/$id.log"
cp "$out" "$logs/$id.input.json"
export AWS_PROFILE="${AWS_PROFILE:-fbx-pilot}"
export FBX_PILOT_RELEASE="$from"
rc=0
if [ "$kind" = page ]; then
  if [ -f "$root/deploy/aws/page-release.sh" ]; then
    say "AUTO page: deploy/aws/page-release.sh $to"
    set +e
    (cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/page-release.sh "$to") 2>&1 | tee -a "$log"
    rc="${PIPESTATUS[0]}"
    set -e
    if [ "$rc" = 3 ]; then say "page-release.sh exited 3: the full rollout ships $to"; kind=stack; rc=0; fi
  else
    say "AUTO page, but deploy/aws/page-release.sh is not in this checkout; the full rollout ships $to"
    kind=stack
  fi
fi
if [ "$kind" = stack ]; then
  say "AUTO stack: deploy/aws/pilot-rollout.sh $id all $to <input> --wait"
  set +e
  (cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$id" all "$to" "$out" --wait) 2>&1 | tee -a "$log"
  rc="${PIPESTATUS[0]}"
  set -e
fi

if [ "$rc" = 0 ]; then
  status success "$kind $id"
  for n in $plans; do gh issue close "$n" --comment "Accepted by $run_url: $kind rollout $id deployed $to." >/dev/null || say "could not close deploy-halt #$n"; done
  say "PASS: $kind rollout $id deployed $to to the pilot"
  exit 0
fi
line="$(grep -E '^FAIL ' "$log" | tail -n 1 | scrub)" || true
[ -n "$line" ] || line="$(grep -E '^(STOP|CLOSED) ' "$log" | tail -n 1 | scrub)" || true
[ -n "$line" ] || line="(no FAIL, STOP or CLOSED line; read the log)"
status failure "failed $id (exit $rc)" || say "could not record the failure status of deployment $dep"
title="deploy-halt (failed): $kind rollout $id exited $rc"
now_note=""
if [ "$kind:$rc" = page:2 ]; then
  title="deploy-halt (failed, a person now): page rollout $id left the host lock held"
  now_note="
The previous page was put back but did not prove, and the host lock is still held: a person is needed now."
fi
halt "$title" "Rollout $id ($kind) of $to, from $from, exited $rc. Nothing was rolled back; the host is as the step left it.${now_note}

The failing step line (addresses, account numbers and keys removed):

    $line

Logs: the run log at $run_url; on the deploy runner, $shown_logs/$id.log, its input $shown_logs/$id.input.json and the rollout record ~/.config/fbx/pilot-rollout-$id.jsonl.

Every automatic deploy waits until a person closes this issue; a dispatch with accept does not clear it."
stop "$kind rollout $id exited $rc: $line"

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
name_rule='^[A-Za-z0-9_.:/=+@()-]+$'
stops_rule='^[A-Za-z0-9:,._-]+$'
if [ -n "$accept" ] && [[ ! "$accept" =~ $stops_rule ]]; then echo "auto-deploy: FBX_DEPLOY_ACCEPT is not a stops value" >&2; exit 2; fi
step_ids=" W1 W2 W3 W4 W5 W6 W7 W8 W8R superseded W9 rollback probe idle runs page-state all U1 U2 U3 C1 C2 U4 U5 U6 U7 U8 U9 U10 F1 F2 F3 U12 page-release "

say() { echo "auto-deploy: $*"; }
stop() { echo "auto-deploy: STOP: $*" >&2; exit 1; }
api() { gh api "$@" 2>/dev/null || stop "gh api ${*: -1} failed"; }
steps_only() {
  local line
  sed -u -n -E 's/^(PASS|FAIL|SKIP) ([A-Za-z0-9-]{1,20}):.*/\2 \1/p; s/^STOP ([A-Za-z0-9-]{1,20}): exit ([0-9]{1,3})([^0-9].*)?$/\1 STOP exit \2/p; s/^STOP ([A-Za-z0-9-]{1,20}):.*/\1 STOP/p; s/^CLOSED ([A-Za-z0-9-]{1,20}):.*\(exit ([0-9]{1,3})\).*/\1 STOP exit \2/p' | while IFS= read -r line; do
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
ci_wait_or_fail() {
  local ci going green
  ci="$(api "$repo/actions/workflows/ci.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    if r.get("head_branch") == "main" and r.get("event") in ("push", "schedule", "workflow_dispatch"):
        print(r["status"], r.get("conclusion") or "none", r["id"])' 2>/dev/null)" || stop "the ci runs answer has no workflow_runs list"
  going="$(grep -vE '^completed ' <<<"$ci" | grep . | head -n 1 | sed 's/.* //')" || true
  if [ -n "$going" ]; then echo "WAIT CI run $going on $to is still running; its end starts this workflow again"; exit 0; fi
  if [ -z "$ci" ]; then echo "WAIT no CI run on main has started for $to yet"; exit 0; fi
  green="$(grep -E '^completed success ' <<<"$ci" | head -n 1 | sed 's/.* //')" || true
  [ -n "$green" ] || stop "CI run $(head -n 1 <<<"$ci" | sed 's/.* //') on $to ended $(head -n 1 <<<"$ci" | cut -d' ' -f2); nothing is deployed, and a later green commit may deploy"
  stop "CI run $green on $to succeeded, but the $1 says no; its answer is in the run of check/ci_release_evidence.sh on this runner"
}

actor="${FBX_DEPLOY_ACTOR:-github-actions[bot]}"
accept_env=plan-acceptance
issues="$(gh issue list --label deploy-halt --state all --json number,title,state,body,labels --limit 1000 2>/dev/null | python3 -I -c '
import json, re, sys
name_rule = re.compile(r"^[A-Za-z0-9:,._-]+$")
rows = []
for i in json.load(sys.stdin):
    title = i.get("title") or ""
    body = i.get("body") or ""
    kind = "plan" if title.startswith("deploy-halt (plan):") else "other"
    rollout = re.search(r"\[rollout ([a-z0-9-]+)\]", title)
    labels = [label.get("name") if isinstance(label, dict) else label for label in (i.get("labels") or [])]
    m = re.search(r"^stops: (.*)$", body, re.M)
    body_stops = m.group(1) if m and name_rule.fullmatch(m.group(1)) else None
    rows.append({"state": (i.get("state") or "").upper(), "number": i["number"], "kind": kind,
                 "rollout": rollout.group(1) if rollout else "-", "label": "yes" if "deploy-accepted" in labels else "no",
                 "accepted": False, "stops": body_stops})
print(json.dumps(rows))')" || stop "could not list the deploy-halt issues"
issue_of() {
  python3 -I -c '
import json, sys
for i in json.load(sys.stdin):
    if i["rollout"] == sys.argv[1]:
        print(i["state"], i["number"])
        break' "$1" <<<"$issues"
}

page=1
newest=yes
any=no
last_any=""
last_stack=""
live_kind=""
resolved=no
while :; do
  listed="$(api "$repo/deployments?environment=pilot&per_page=100&page=$page" | python3 -I -c '
import json, sys
for d in json.load(sys.stdin):
    p = d.get("payload") if isinstance(d.get("payload"), dict) else {}
    print(d["id"], d["sha"], p.get("rollout") or "unnamed")' 2>/dev/null)" || stop "the pilot deployments answer is not a list of deployments"
  [ -n "$listed" ] || break
  any=yes
  while read -r dep sha rollout <&3; do
    states="$(api "$repo/deployments/$dep/statuses?per_page=100" | python3 -I -c '
import json, sys
s = json.load(sys.stdin)
print(s[0]["state"] if s else "none")
for x in s:
    if x["state"] == "success":
        print("success " + ((x.get("description") or "").split(" ") + [""])[0])' 2>/dev/null)" || stop "the statuses of deployment $dep are not a list"
    if [ "$newest" = yes ]; then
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
    if [ -z "$last_any" ] && grep -q '^success' <<<"$states"; then
      last_any="$sha"
      if grep -qx 'success stack' <<<"$states"; then live_kind=stack; else live_kind=page; fi
    fi
    if [ -z "$last_stack" ] && grep -qx 'success stack' <<<"$states"; then last_stack="$sha"; fi
    if [ -n "$last_stack" ] && [ -n "$last_any" ]; then break 2; fi
  done 3<<<"$listed"
  page=$((page + 1))
done

open_plans="$(python3 -I -c '
import json, sys
print(" ".join(str(r["number"]) for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]) if r["state"] == "OPEN" and r["kind"] == "plan"))
' <<<"$issues")" || stop "could not read the open plan halts"
if [ -n "$open_plans" ]; then
  accept_rows=""
  adpage=1
  while :; do
    listed="$(api "$repo/deployments?environment=$accept_env&per_page=100&page=$adpage" | python3 -I -c '
import json, sys
for d in json.load(sys.stdin):
    p = d.get("payload")
    if isinstance(p, str):
        try:
            p = json.loads(p)
        except ValueError:
            p = {}
    if not isinstance(p, dict):
        p = {}
    print(json.dumps({"plan": p.get("plan"), "stops": p.get("stops"), "head": p.get("head")}))' 2>/dev/null)" || stop "the plan-acceptance deployments answer is not a list of deployments"
    [ -n "$listed" ] || break
    accept_rows="$accept_rows$listed"$'\n'
    adpage=$((adpage + 1))
  done
  plan_updates=()
  for n in $open_plans; do
    comments_raw="$(gh api "$repo/issues/$n/comments" --paginate 2>/dev/null)" || stop "could not read the comments of deploy-halt #$n"
    parsed="$(python3 -I -c '
import json, re, sys
actor = sys.argv[1]
raw = sys.stdin.read()
decoder = json.JSONDecoder()
pos, comments = 0, []
while True:
    while pos < len(raw) and raw[pos].isspace():
        pos += 1
    if pos >= len(raw):
        break
    page, pos = decoder.raw_decode(raw, pos)
    if not isinstance(page, list):
        raise ValueError
    comments.extend(page)
accepted_line = re.compile(r"accepted-stops: ([^\n]*) head: ([0-9a-f]{40})")
name_rule = re.compile(r"^[A-Za-z0-9:,._-]+$")
ordered = sorted(enumerate(comments), key=lambda x: ((x[1].get("created_at") or x[1].get("createdAt") or ""), x[0]))
acc = None
for _, c in ordered:
    user = c.get("user") or {}
    if user.get("type") != "Bot" or user.get("login") != actor:
        continue
    m = accepted_line.fullmatch((c.get("body") or "").strip())
    if m:
        acc = m
acc_stops, acc_head = None, None
if acc is not None and name_rule.fullmatch(acc.group(1)):
    acc_stops, acc_head = acc.group(1), acc.group(2)
print(json.dumps({"has_acc": acc is not None, "acc_stops": acc_stops, "acc_head": acc_head}))' "$actor" <<<"$comments_raw" 2>/dev/null)" || stop "could not read the comments of deploy-halt #$n"
    row="$(python3 -I -c '
import json, sys
number, comment = int(sys.argv[1]), json.loads(sys.argv[2])
records = [json.loads(line) for line in sys.stdin if line.strip()]
ok = comment["has_acc"] and comment["acc_stops"] is not None and any(
    r.get("plan") == number and r.get("stops") == comment["acc_stops"] and r.get("head") == comment["acc_head"] for r in records)
print(json.dumps({"has_acc": comment["has_acc"], "acc_stops": comment["acc_stops"] if ok else None}))' "$n" "$parsed" <<<"$accept_rows" 2>/dev/null)" || stop "could not match the acceptance record of deploy-halt #$n"
    plan_updates+=("$n" "$row")
  done
  issues="$(python3 -I -c '
import json, sys
args = sys.argv[1:]
updates = {int(args[i]): json.loads(args[i + 1]) for i in range(0, len(args), 2)}
rows = json.load(sys.stdin)
for r in rows:
    u = updates.get(r["number"])
    if u is None:
        continue
    if u["has_acc"]:
        r["stops"] = u["acc_stops"]
    r["accepted"] = r["label"] == "yes" and u["acc_stops"] is not None
print(json.dumps(rows))' "${plan_updates[@]}" <<<"$issues")" || stop "could not apply the plan comments"
fi
plan_list=()
[ -z "$open_plans" ] || read -r -a plan_list <<<"$open_plans"
if [ "${#plan_list[@]}" -gt 1 ]; then
  newest_plan="${plan_list[${#plan_list[@]}-1]}"
  closed_plans=""
  for n in "${plan_list[@]}"; do
    if [ "$n" != "$newest_plan" ]; then
      gh issue close "$n" --comment "superseded by $newest_plan" >/dev/null 2>&1 || stop "could not close deploy-halt #$n"
      say "closed deploy-halt #$n as superseded by the newer plan halt #$newest_plan"
      closed_plans="$closed_plans $n"
    fi
  done
  issues="$(python3 -I -c '
import json, sys
closed = set(sys.argv[1].split())
rows = json.load(sys.stdin)
for r in rows:
    if str(r["number"]) in closed:
        r["state"] = "CLOSED"
print(json.dumps(rows))' "$closed_plans" <<<"$issues")" || stop "could not update the deploy-halt issues"
fi
others="$(python3 -I -c '
import json, sys
print(" ".join(str(r["number"]) for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]) if r["state"] == "OPEN" and r["kind"] == "other"))
' <<<"$issues")"
plans="$(python3 -I -c '
import json, sys
print(" ".join(str(r["number"]) for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]) if r["state"] == "OPEN" and r["kind"] == "plan"))
' <<<"$issues")"
if [ -n "$others" ]; then
  [ -z "$accept" ] || stop "accept passes only a plan halt whose stops it names exactly, and deploy-halt #${others// / #} is open"
  say "the open deploy-halt issue #${others// / #} stops every automatic deploy until a person closes it"
  exit 0
fi
sticky=no
if [ -n "$plans" ]; then
  if [ -z "$accept" ]; then
    waiting="$(python3 -I -c '
import json, sys
print(" ".join(str(r["number"]) for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]) if r["state"] == "OPEN" and r["kind"] == "plan" and not r["accepted"]))
' <<<"$issues")"
    if [ -n "$waiting" ]; then say "the open deploy-halt issue #${waiting// / #} waits for a person to accept its stops (gh workflow run deploy-pilot.yml -f accept=<names>)"; exit 0; fi
    accept="$(python3 -I -c '
import json, sys
for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]):
    if r["state"] == "OPEN" and r["kind"] == "plan" and r["accepted"]:
        print(r["stops"] or "")
        break
' <<<"$issues")"
    [ -n "$accept" ] || stop "the accepted plan halt has no accepted stops"
    sticky=yes
    say "deploy-halt #${plans// / #} carries deploy-accepted; this run goes on with its accepted stops"
  else
    unmatched="$(python3 -I -c '
import json, sys
accept = sys.argv[1]
print(" ".join(str(r["number"]) for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]) if r["state"] == "OPEN" and r["kind"] == "plan" and r["stops"] != accept))
' "$accept" <<<"$issues")"
    [ -z "$unmatched" ] || stop "accept is not exactly the stops of deploy-halt #${unmatched// / #}"
  fi
fi

git -C "$root" fetch -q origin main 2>/dev/null || stop "git fetch origin main failed"
to="$(git -C "$root" rev-parse refs/remotes/origin/main)"
work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fbx-auto-deploy.XXXXXX")"
trap 'rm -rf "$work"' EXIT
case "$work/" in "$root"/*) stop "the input file would be inside the checkout ($work)" ;; esac
if [ "$sticky" = no ] && [ -n "$accept" ] && [ -n "$plans" ]; then
  labelled_plans="$(python3 -I -c '
import json, sys
print(" ".join(str(r["number"]) for r in sorted(json.load(sys.stdin), key=lambda r: r["number"]) if r["state"] == "OPEN" and r["kind"] == "plan" and r["label"] == "yes"))
' <<<"$issues")"
  for n in $plans; do
    if [[ " $labelled_plans " == *" $n "* ]]; then
      gh issue edit "$n" --remove-label deploy-accepted >/dev/null 2>&1 || stop "could not remove deploy-halt #$n deploy-accepted"
    fi
  done
  for n in $plans; do
    gh issue comment "$n" --body "accepted-stops: $accept head: $to" >/dev/null 2>&1 || stop "could not record the accepted stops on deploy-halt #$n"
  done
  for n in $plans; do
    python3 -I -c '
import json, sys
n, stops, head, env = sys.argv[1:]
print(json.dumps({"ref": head, "environment": env, "auto_merge": False, "required_contexts": [],
                  "task": env, "transient_environment": False,
                  "description": f"accepted-stops: {stops} head: {head}",
                  "payload": {"plan": int(n), "stops": stops, "head": head}}))' "$n" "$accept" "$to" "$accept_env" > "$work/accept.json" || stop "could not build the acceptance record of deploy-halt #$n"
    gh api -X POST "$repo/deployments" --input "$work/accept.json" >/dev/null 2>&1 || stop "could not record the accepted stops of deploy-halt #$n"
  done
  gh label create deploy-accepted --force --color 0E8A16 --description "A person accepted this plan halt's stops" >/dev/null 2>&1 || stop "could not create the deploy-accepted label"
  for n in $plans; do
    gh issue edit "$n" --add-label deploy-accepted >/dev/null 2>&1 || stop "could not label deploy-halt #$n deploy-accepted"
    say "labelled deploy-halt #$n deploy-accepted; later runs go on with its stops accepted"
  done
fi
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
if [ "$to" = "$last_any" ] || [ "$to" = "$from" ]; then say "nothing to deploy: the pilot runs $to, main's head"; exit 0; fi
if ! git -C "$root" cat-file -e "$from^{commit}" 2>/dev/null || ! git -C "$root" merge-base --is-ancestor "$from" "$to" 2>/dev/null; then
  halt "deploy-halt (not on main): the pilot's release ${from:0:12} is not an ancestor of main" "reason: not-on-main (the release $from, from the last successful stack deployment, is not an ancestor of main's head $to)
run: $run_url

A person decides what the pilot runs, records it (docs/pilot-runbook.md, automatic deploys) and closes this issue."
  stop "$from is not an ancestor of $to"
fi

id="auto-$(date -u +%Y%m%d-%H%M%S)-${to:0:8}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || stop "the rollout id $id breaks the rollout script's id rule"
[ ! -e "$config/pilot-rollout-$id.jsonl" ] || stop "a rollout record for $id already exists"
mkdir -p "$logs"
chmod 700 "$logs"
export AWS_PROFILE="${AWS_PROFILE:-fbx-pilot}"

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
say "the pilot runs $from (last deployed $last_any${live_kind:+, a $live_kind release live}); main's head is $to"

out="$work/input.json"
args=("$from" "$to" "$out")
[ -z "$accept" ] || args+=(--accept "$accept")
[ "$live_kind" != page ] || args+=(--page-live)
set +e
said="$(cd "$root" && python3 -I deploy/aws/rollout/auto_input.py "${args[@]}" 2>/dev/null)"
rc=$?
set -e
first="$(head -n 1 <<<"$said")"
case "$rc:$first" in
  "0:AUTO page") kind=page ;;
  "0:AUTO stack") kind=stack ;;
  "3:PLAN "*)
    names="${first#PLAN }"
    if [ "$sticky" = yes ]; then
      if [ "$names" != "$accept" ]; then
        for n in $plans; do gh issue close "$n" --comment "superseded by the next plan halt: the stops accepted here do not clear main's head $to (run $run_url). The next run classes $to again and opens a new plan halt if it needs a person." >/dev/null 2>&1 || stop "could not close deploy-halt #$n"; done
        say "the accepted stops of deploy-halt #${plans// / #} do not clear $to; closed it as superseded, and the next run classes $to again"
        exit 0
      fi
      stop "the accepted stops do not clear $to; auto_input.py still needs a person"
    fi
    if [ -n "$accept" ]; then
      if [ "$names" != "$accept" ] && [ -n "$plans" ]; then
        for n in $plans; do gh issue close "$n" --comment "superseded by the next plan halt: the stops accepted here do not clear main's head $to (run $run_url). The next run classes $to again and opens a new plan halt if it needs a person." >/dev/null 2>&1 || stop "could not close deploy-halt #$n"; done
        say "the accepted stops of deploy-halt #${plans// / #} do not clear $to; closed it as superseded, and the next run classes $to again"
      fi
      stop "the accepted stops do not clear $to; auto_input.py still needs a person"
    fi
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
      why="$why
    ${line:0:300}"
      count=$((count + 1))
    done
    if [ "$valid" = yes ]; then
      halt "deploy-halt (plan): ${to:0:12} needs a person to accept its stops" "stops: $names
commit: $to (the pilot runs $from)
reason: plan (a class that needs a person)
run: $run_url

Why each stop (from deploy/aws/rollout/auto_input.py):
$why

To deploy it as it is, a person runs:

    gh workflow run deploy-pilot.yml --ref main -f accept='$names'

One dispatch is enough. That run labels this issue deploy-accepted, which shows it was accepted, and every later run goes on with these stops accepted, after a WAIT or a snapshot run too. It passes this issue only while no other deploy-halt issue is open, and closes it when the deploy succeeds."
      echo "PLAN $names"
      exit 1
    fi
    halt "deploy-halt (input): auto_input.py answered PLAN outside its names-line contract, on ${to:0:12}" "reason: input-error (auto_input.py exited 3 without a PLAN line of bare names matching $name_rule and one '<name>: <why>' line per name)
commit: $to
run: $run_url

A person reads the input builder's answer on the deploy runner and closes this issue."
    stop "auto_input.py answered PLAN outside its names-line contract"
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

stack_evidence() {
  set +e
  needs="$(cd "$root" && python3 -I check/ci_release_evidence.py needs-snapshots "$from" "$to" 2>/dev/null)"
  rc=$?
  set -e
  [ "$rc" = 0 ] || stop "check/ci_release_evidence.py needs-snapshots exited $rc"
  case "$needs" in
    no | "no "*) say "snapshot evidence: no new run needed" ;;
    yes | "yes "*)
      runs="$(api "$repo/actions/workflows/upgrade-snapshots.yml/runs?head_sha=$to&per_page=100" | python3 -I -c '
import json, sys
for r in json.load(sys.stdin)["workflow_runs"]:
    print(r["status"], r.get("conclusion") or "none", r.get("event") or "none", r["id"])' 2>/dev/null)" || stop "the upgrade-snapshots runs answer has no workflow_runs list"
      if grep -qE '^(queued|in_progress|waiting|requested|pending) ' <<<"$runs"; then echo "WAIT upgrade-snapshots running"; exit 0; fi
      newest="$(grep -E '^completed ' <<<"$runs" | head -n 1)" || true
      if [ -n "$newest" ]; then
        read -r _ conclusion event run_id <<<"$newest"
        [ "$conclusion" = success ] || stop "upgrade-snapshots ended $conclusion on $to (run $run_id); it is not started again for this commit"
        [ "$event" != workflow_dispatch ] || stop "upgrade-snapshots run $run_id, started for $to, succeeded but needs-snapshots still says it does not cover the pilot's release $from; it is not started again"
      fi
      gh workflow run upgrade-snapshots.yml --ref main >/dev/null 2>&1 || stop "could not start upgrade-snapshots on main"
      echo "WAIT upgrade-snapshots started"
      exit 0
      ;;
    *) stop "check/ci_release_evidence.py needs-snapshots answered neither yes nor no" ;;
  esac
  set +e
  (cd "$root" && bash check/ci_release_evidence.sh "$to") > /dev/null 2>&1
  rc=$?
  set -e
  case "$rc" in
    0) say "CI evidence for $to: yes" ;;
    1) ci_wait_or_fail "evidence gate" ;;
    *) stop "check/ci_release_evidence.sh exited $rc" ;;
  esac
}
[ "$kind" != stack ] || stack_evidence

set +e
idle="$(cd "$root" && env -u SSH_AUTH_SOCK bash deploy/aws/pilot-rollout.sh "$id" idle 2>/dev/null)"
rc=$?
set -e
printf '%s\n' "$idle" > "$logs/$id.idle.log"
case "$rc:$(head -n 1 <<<"$idle")" in
  "0:IDLE "*) say "the box is idle" ;;
  "3:WAIT "*)
    case "$(head -n 1 <<<"$idle")" in
      *"longest path"*) code=horizon ;;
      *" in Sydney, between "*) code=timeshift-window ;;
      *"timeshift process"*) code=timeshift ;;
      *"io pressure"*) code=io-pressure ;;
      *"containers are running"*) code=containers ;;
      *) code=busy ;;
    esac
    echo "WAIT idle $code"
    exit 0
    ;;
  *) stop "pilot-rollout.sh $id idle exited $rc without an IDLE or WAIT line" ;;
esac

git -C "$root" fetch -q origin main 2>/dev/null || stop "git fetch origin main failed"
now="$(git -C "$root" rev-parse refs/remotes/origin/main)"
if [ "$now" != "$to" ]; then say "main moved from $to to $now while this run prepared; nothing was deployed, and the next run deploys the newer head"; exit 0; fi
git -C "$root" checkout -q --detach "$to" 2>/dev/null || stop "could not check out $to"
[ -z "$(git -C "$root" status --porcelain)" ] || stop "the checkout has changes; the rollout runs a clean checkout"

log="$logs/$id.log"
: > "$log"
chmod 600 "$log"
cp "$out" "$logs/$id.input.json"

record() {
  python3 -I -c '
import json, sys
to, rid, url, frm = sys.argv[1:]
print(json.dumps({"ref": to, "environment": "pilot", "auto_merge": False, "required_contexts": [], "task": "deploy",
                  "transient_environment": False, "description": f"rollout {rid}", "payload": {"rollout": rid, "from": frm, "run": url}}))' \
    "$to" "$id" "$run_url" "$from" > "$work/deployment.json"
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
export FBX_PILOT_RELEASE="$from"
rc=0
if [ "$kind" = page ]; then
  say "AUTO page: deploy/aws/page-release.sh $to"
  logged bash deploy/aws/page-release.sh "$to"
  if [ "$rc" = 3 ] && [ "$log_failed" = no ]; then
    status inactive "declined $id: page-release.sh asks for the full rollout"
    say "page-release.sh exited 3: $to goes through the stack path's evidence before any stack rollout"
    stack_evidence
    kind=stack
    rc=0
    record
  fi
fi
if [ "$kind" = stack ]; then
  say "AUTO stack: deploy/aws/pilot-rollout.sh $id all $to <input> --wait"
  logged bash deploy/aws/pilot-rollout.sh "$id" all "$to" "$out" --wait
fi

if [ "$rc" = 0 ] && [ "$log_failed" = no ]; then
  status success "$kind $id"
  for n in $plans; do gh issue close "$n" --comment "Accepted by $run_url: $kind rollout $id deployed $to." >/dev/null 2>&1 || say "could not close deploy-halt #$n"; done
  say "PASS: $kind rollout $id deployed $to to the pilot"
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

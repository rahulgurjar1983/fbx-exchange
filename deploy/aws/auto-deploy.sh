#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in awk bash chmod cp cut date dirname env gh git grep head mkdir mktemp mv paste python3 rm sed tail tee tr; do command -v "$tool" >/dev/null || { echo "auto-deploy: $tool is required" >&2; exit 1; }; done
[ "$#" = 0 ] || { echo "usage: deploy/aws/auto-deploy.sh (no arguments; FBX_DEPLOY_ACCEPT is <sha40>:<names>, the candidate commit and the stops a person accepts)" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
root="${FBX_AUTO_DEPLOY_ROOT:-$(cd "$here/../.." && pwd)}"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
state="${FBX_DEPLOY_STATE:-${FBX_DEPLOY_LOGS:-$HOME/.local/state/fbx-deploy}}"
logs="$state"
accepted="$logs/accepted"
accept_raw="${FBX_DEPLOY_ACCEPT:-}"
accept=""
requested_commit=""
accepted_mode=no
accepted_time=""
open_halts=""
notices=""
to_notices=""
run_id="${GITHUB_RUN_ID:-local}"
[[ "$accept_raw" != *$'\n'* ]] || { echo "auto-deploy: FBX_DEPLOY_ACCEPT holds a line break" >&2; exit 2; }
if [ -n "${GITHUB_RUN_ID:-}" ]; then run_url="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/actions/runs/$GITHUB_RUN_ID"; else run_url="no GitHub Actions run"; fi
shown_logs="${logs/#$HOME/\~}"
repo="repos/{owner}/{repo}"
name_rule='^[A-Za-z0-9_.:/=+@()-]+$'
step_ids=" W1 W2 W3 W4 W5 W6 W7 W8 W8R superseded W9 rollback probe idle runs page-state all U1 U2 U3 C1 C2 U4 U5 U6 U7 U8 U9 U10 F1 F2 F3 U12 page-release "

say() { echo "auto-deploy: $*"; }
stop() { echo "auto-deploy: STOP: $*" >&2; exit 1; }
hashes() { sed 's/^/#/; s/ / #/g' <<<"$1"; }
self_snapshot="${FBX_AUTO_DEPLOY_SELF:-}"
trap '[ -z "${work:-}" ] || rm -rf "$work"; [ -z "${self_snapshot:-}" ] || rm -f "$self_snapshot"' EXIT
if [ -z "${FBX_AUTO_DEPLOY_ROOT:-}" ]; then
  self_snapshot="$(mktemp "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fbx-auto-deploy-self.XXXXXX" 2>/dev/null)" || stop "could not copy the deploy script outside the checkout"
  case "$self_snapshot/" in "$root"/*) rm -f "$self_snapshot"; stop "the script copy would be inside the checkout ($self_snapshot)" ;; esac
  cp "$here/${0##*/}" "$self_snapshot" 2>/dev/null || { rm -f "$self_snapshot"; stop "could not copy the deploy script outside the checkout"; }
  chmod 600 "$self_snapshot" 2>/dev/null || { rm -f "$self_snapshot"; stop "could not secure the deploy script copy"; }
  FBX_AUTO_DEPLOY_ROOT="$root" FBX_AUTO_DEPLOY_SELF="$self_snapshot" exec bash "$self_snapshot"
fi
unset FBX_AUTO_DEPLOY_ROOT FBX_AUTO_DEPLOY_SELF
api() { gh api "$@" 2>/dev/null || stop "gh api ${*: -1} failed"; }
read_accepted() {
  python3 -I - "$logs" "$accepted" "$1" <<'PY'
import os, re, stat, sys
logs, accepted, sha = sys.argv[1], sys.argv[2], sys.argv[3]
p = os.path.join(accepted, sha)
def unsafe(msg):
    print("unsafe " + msg)
    sys.exit(0)
def inspect(path, role, want_dir):
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return None
    except OSError:
        unsafe(f"{role} {path} could not be inspected")
    if want_dir and not stat.S_ISDIR(st.st_mode):
        unsafe(f"{role} {path} is not a directory")
    if not want_dir and not stat.S_ISREG(st.st_mode):
        unsafe(f"{role} {path} is not a regular file")
    if st.st_uid != os.geteuid():
        unsafe(f"{role} {path} is not owned by the user running the deploy")
    if st.st_mode & 0o022:
        unsafe(f"{role} {path} is writable by group or others")
    return st
try:
    os.lstat(p)
except FileNotFoundError:
    print("missing")
    sys.exit(0)
except OSError:
    unsafe(f"the acceptance file {p} could not be inspected")
if inspect(logs, "the deploy state directory", True) is None or inspect(accepted, "the acceptance directory", True) is None or inspect(p, "the acceptance file", False) is None:
    print("missing")
    sys.exit(0)
def drop():
    try:
        os.unlink(p)
    except OSError:
        pass
    print("invalid")
    sys.exit(0)
try:
    with open(p, "rb") as f:
        raw = f.read()
except OSError:
    drop()
try:
    text = raw.decode("ascii")
except UnicodeDecodeError:
    drop()
lines = text.splitlines()
if len(lines) != 1:
    drop()
fields = lines[0].split(" ")
if len(fields) != 3 or not all(fields):
    drop()
names, runid, when = fields
if not all(re.fullmatch(r"[A-Za-z0-9_.:/=+@()-]+", part) for part in names.split(",")) or not re.fullmatch(r"[A-Za-z0-9_.:+-]+", runid) or not re.fullmatch(r"[A-Za-z0-9:._+-]+", when):
    drop()
print(names, runid, when)
PY
}
prune_accepted() {
  python3 -I - "$1" "$2" "$3" <<'PY'
import os, stat, sys
logs, d, keep = sys.argv[1], sys.argv[2], sys.argv[3]
def inspect(path, role):
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return False
    except OSError:
        sys.exit(f"auto-deploy: STOP: {role} {path} could not be inspected")
    if not stat.S_ISDIR(st.st_mode):
        sys.exit(f"auto-deploy: STOP: {role} {path} is not a directory")
    if st.st_uid != os.geteuid():
        sys.exit(f"auto-deploy: STOP: {role} {path} is not owned by the user running the deploy")
    if st.st_mode & 0o022:
        sys.exit(f"auto-deploy: STOP: {role} {path} is writable by group or others")
    return True
if not inspect(logs, "the deploy state directory") or not inspect(d, "the acceptance directory"):
    sys.exit(0)
try:
    names = os.listdir(d)
except OSError:
    names = []
for name in names:
    if name == keep:
        continue
    try:
        os.unlink(os.path.join(d, name))
    except FileNotFoundError:
        pass
    except OSError:
        sys.exit("auto-deploy: STOP: could not remove a stale acceptance file from the deploy state directory")
PY
}
write_accepted() {
  local sha="$1" names="$2" rid="$3" tmp
  mkdir -p "$logs" 2>/dev/null || stop "could not create the deploy state directory for the acceptance"
  chmod 700 "$logs" 2>/dev/null || stop "could not make the deploy state directory owner-only"
  mkdir -p "$accepted" 2>/dev/null || stop "could not create the acceptance directory"
  chmod 700 "$accepted" 2>/dev/null || stop "could not make the acceptance directory owner-only"
  tmp="$(mktemp "$accepted/.tmp.XXXXXX" 2>/dev/null)" || stop "could not write the acceptance for $sha; nothing is deployed"
  if ! printf '%s %s %s\n' "$names" "$rid" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$tmp" 2>/dev/null; then
    rm -f "$tmp"
    stop "could not write the acceptance for $sha; nothing is deployed"
  fi
  if ! chmod 600 "$tmp" 2>/dev/null; then
    rm -f "$tmp"
    stop "could not secure the acceptance for $sha; nothing is deployed"
  fi
  if ! mv -fT "$tmp" "$accepted/$sha" 2>/dev/null; then
    rm -f "$tmp"
    stop "could not store the acceptance for $sha; nothing is deployed"
  fi
}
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
plan_notice() {
  local names="$1" why="$2" file
  file="$(mktemp)"
  printf 'stops: %s\ncommit: %s (the pilot runs %s)\nreason: plan (a class that needs a person)\nrun: %s\n\nWhy each stop (from deploy/aws/rollout/auto_input.py):\n%s\n\nTo deploy it as it is, a person runs:\n\n    gh workflow run deploy-pilot.yml --ref main -f accept='\''%s:%s'\''\n\nThat one dispatch names this commit and is enough: the deploy runner remembers this acceptance in %s/accepted/%s across waits, so later runs without accept go on while main'\''s head is still %s and needs these stops; deleting that file revokes it. This notice blocks nothing; an open deploy-halt issue blocks every deploy until a person closes it. When main'\''s head moves past %s, the acceptance is removed, this notice is closed as superseded by the new head, and a new notice opens for the new head if it still needs one, even when the stops are the same. Comments and other edits do not affect the acceptance.\n' "$names" "$to" "$from" "$run_url" "$why" "$to" "$names" "$shown_logs" "$to" "$to" "$to" > "$file"
  gh label create deploy-plan --force --color 0E8A16 --description "Main's head needs a person to accept its stops" >/dev/null 2>&1 || true
  gh issue create --label deploy-plan --title "deploy-plan (plan): ${to:0:12} needs a person to accept its stops" --body-file "$file" >/dev/null 2>&1 || { rm -f "$file"; stop "could not open the deploy-plan notice for ${to:0:12}"; }
  rm -f "$file"
  say "opened a deploy-plan notice for ${to:0:12}"
}
fetch_open_halts() {
  local rc raw count nums
  open_halts=""
  rc=0
  raw="$(api "$repo/issues?labels=deploy-halt&state=open&per_page=100" | python3 -I -c '
import json, sys
items = json.load(sys.stdin)
if not isinstance(items, list):
    sys.exit(2)
nums = [str(i["number"]) for i in items if "pull_request" not in i]
print(len(items))
print(" ".join(nums))' 2>/dev/null)" || rc=$?
  [ "$rc" = 0 ] || return 1
  count="$(head -n 1 <<<"$raw")"
  nums="$(sed -n 2p <<<"$raw")"
  [[ "$count" =~ ^[0-9]+$ ]] || return 1
  [ "$count" -lt 100 ] || return 2
  open_halts="$nums"
  return 0
}
fetch_notices() {
  local rc raw
  notices=""
  rc=0
  raw="$(api "$repo/issues?labels=deploy-plan&state=open&per_page=100" | python3 -I -c '
import json, re, sys
items = json.load(sys.stdin)
if not isinstance(items, list):
    sys.exit(2)
if len(items) >= 100:
    sys.exit(3)
for i in items:
    if "pull_request" in i:
        continue
    labels = [(x.get("name") if isinstance(x, dict) else x) for x in (i.get("labels") or [])]
    if "deploy-plan" not in labels:
        continue
    body = i.get("body") or ""
    m = re.search(r"^commit: ([0-9a-f]{40})\b", body, re.M)
    s = re.search(r"^stops: (.*)$", body, re.M)
    halt = 1 if "deploy-halt" in labels else 0
    print("\t".join([str(i["number"]), str(halt), m.group(1) if m else "-", s.group(1).strip() if s else "-"]))' 2>/dev/null)" || rc=$?
  [ "$rc" = 0 ] || return 1
  notices="$raw"
  return 0
}
closed_halt_of() {
  local rollout="$1" page=1 rc got count found
  while :; do
    rc=0
    got="$(api "$repo/issues?labels=deploy-halt&state=closed&per_page=100&page=$page" | python3 -I -c '
import json, re, sys
rollout = sys.argv[1]
items = json.load(sys.stdin)
if not isinstance(items, list):
    sys.exit(2)
print(len(items))
for i in items:
    if "pull_request" in i:
        continue
    m = re.search(r"\[rollout ([a-z0-9-]+)\]", i["title"])
    if m and m.group(1) == rollout:
        print(i["number"])' "$rollout" 2>/dev/null)" || rc=$?
    [ "$rc" = 0 ] || stop "could not look up the closed deploy-halt issues"
    count="$(head -n 1 <<<"$got")"
    [[ "$count" =~ ^[0-9]+$ ]] || stop "could not read the closed deploy-halt listing"
    found="$(sed -n 2p <<<"$got")"
    if [ -n "$found" ]; then printf '%s\n' "$found"; return 0; fi
    [ "$count" -ge 100 ] || return 0
    page=$((page + 1))
  done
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

rc=0
fetch_open_halts || rc=$?
case "$rc" in
  0) ;;
  2) stop "the open deploy-halt listing returned 100 results; refusing to continue" ;;
  *) stop "could not list the deploy-halt issues" ;;
esac
if [ -n "$open_halts" ]; then
  say "the open deploy-halt issue $(hashes "$open_halts") stops every automatic deploy until a person closes it"
  exit 0
fi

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
          number="$(closed_halt_of "$rollout")"
          if [ -n "$number" ]; then
            say "the newest deployment, rollout $rollout, ended $latest, and a person closed deploy-halt #$number; going on"
            resolved=yes
          else
            halt "deploy-halt (host unknown): the newest deployment ended $latest with no halt issue [rollout $rollout]" "rollout: $rollout
deployment: $dep for $sha
reason: host-unknown (the newest pilot deployment's latest status is $latest, and no deploy-halt issue names this rollout)
run: $run_url
log on the deploy runner: $shown_logs/$rollout.log

What the host runs is unknown. A person checks it (\`deploy/aws/pilot-rollout.sh <new id> probe\`), records the deployment's real end (docs/pilot-runbook.md, automatic deploys), and closes this issue."
            stop "the newest deployment, rollout $rollout, ended $latest with no halt issue; the host is unknown"
          fi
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

git -C "$root" fetch -q origin main 2>/dev/null || stop "git fetch origin main failed"
to="$(git -C "$root" rev-parse refs/remotes/origin/main)"
[[ "$to" =~ ^[0-9a-f]{40}$ ]] || stop "main's head is not a full commit id: $to"
pin_check() {
  local head
  head="$(git -C "$root" rev-parse HEAD 2>/dev/null)" || stop "could not read the checkout's commit"
  [ "$head" = "$to" ] || stop "the checkout moved to $head while this run prepares $to; nothing is deployed"
}
git -C "$root" checkout -q --detach "$to" 2>/dev/null || stop "could not check out $to"
pin_check
[ -z "$(git -C "$root" status --porcelain)" ] || stop "the checkout has changes; the rollout runs a clean checkout"

prune_accepted "$logs" "$accepted" "$to"

rc=0
fetch_notices || rc=$?
[ "$rc" = 0 ] || stop "could not list the deploy-plan notices"
while IFS=$'\t' read -r n is_halt old stops; do
  [ -n "$n" ] || continue
  [ "$is_halt" = 0 ] || continue
  if [ "$old" = "$to" ]; then
    to_notices="$to_notices $n"
  else
    if [ "$old" = "-" ]; then old_why="it named no commit"; else old_why="it was for $old"; fi
    gh issue close "$n" --comment "superseded by main's head $to; $old_why" >/dev/null 2>&1 || say "could not close deploy-plan #$n as superseded"
  fi
done <<<"$notices"

if [ -n "$accept_raw" ]; then
  if [[ "$accept_raw" =~ ^([0-9a-f]{40}):(.+)$ ]]; then
    requested_commit="${BASH_REMATCH[1]}"
    accept="${BASH_REMATCH[2]}"
  elif [[ "$accept_raw" =~ ^[A-Za-z0-9_.:/=+@(),-]+$ ]]; then
    suggested=""
    while IFS=$'\t' read -r n is_halt old stops; do
      [ -n "$n" ] || continue
      [ "$is_halt" = 0 ] || continue
      if [ "$old" = "$to" ] && [ "$stops" = "$accept_raw" ]; then suggested="$stops"; break; fi
    done <<<"$notices"
    if [ -n "$suggested" ]; then
      stop "accept must name the commit and its stops as <sha40>:<names>; run: gh workflow run deploy-pilot.yml --ref main -f accept='$to:$suggested'"
    fi
    stop "accept must name the commit and its stops as <sha40>:<names>; run: gh workflow run deploy-pilot.yml --ref main -f accept='<sha40>:<names>'"
  else
    stop "accept must name the commit and its stops as <sha40>:<names>; run: gh workflow run deploy-pilot.yml --ref main -f accept='<sha40>:<names>'"
  fi
  if [ "$requested_commit" != "$to" ]; then
    suggested=""
    while IFS=$'\t' read -r n is_halt old stops; do
      [ -n "$n" ] || continue
      [ "$is_halt" = 0 ] || continue
      if [ "$old" = "$to" ] && [ "$stops" = "$accept" ]; then suggested="$stops"; break; fi
    done <<<"$notices"
    if [ -n "$suggested" ]; then
      stop "accept is for commit $requested_commit, not main's head $to; run: gh workflow run deploy-pilot.yml --ref main -f accept='$to:$suggested'"
    fi
    stop "accept is for commit $requested_commit, not main's head $to; run: gh workflow run deploy-pilot.yml --ref main -f accept='$to:<names>'"
  fi
fi

if [ -z "$accept" ]; then
  record="$(read_accepted "$to")"
  case "$record" in
    unsafe\ *) stop "${record#unsafe }" ;;
    missing | invalid) ;;
    *)
      read -r accept _ accepted_time <<<"$record"
      accepted_mode=yes
      ;;
  esac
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
work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fbx-auto-deploy.XXXXXX")"
case "$work/" in "$root"/*) stop "the input file would be inside the checkout ($work)" ;; esac
out="$work/input.json"
[ "$accepted_mode" = no ] || say "accepted earlier on $accepted_time"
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
  pin_check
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
  pin_check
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

args=("$from" "$to" "$out")
[ -z "$accept" ] || args+=(--accept "$accept")
[ "$live_kind" != page ] || args+=(--page-live)
pin_check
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
      if [ "$accepted_mode" = yes ] && [ "$names" != "$accept" ]; then
        rm -f "$accepted/$to"
        [ -n "$to_notices" ] || plan_notice "$names" "$why"
        say "the open deploy-plan notice for ${to:0:12} waits for a person to accept its stops (gh workflow run deploy-pilot.yml --ref main -f accept='$to:$names')"
        exit 0
      fi
      if [ "$accepted_mode" = yes ]; then rm -f "$accepted/$to"; fi
      if [ -n "$accept" ]; then
        [ -n "$to_notices" ] || plan_notice "$names" "$why"
        stop "the accepted stops do not clear $to; auto_input.py still needs a person"
      fi
      [ -n "$to_notices" ] || plan_notice "$names" "$why"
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
if [ -n "$accept" ] && [ "$accepted_mode" = no ]; then
  write_accepted "$to" "$accept" "$run_id"
fi
echo "AUTO $kind"

if [ "$kind" = page ] && [ ! -f "$root/deploy/aws/page-release.sh" ]; then
  say "AUTO page, but deploy/aws/page-release.sh is not in this checkout; $to goes through the stack path"
  kind=stack
fi
if [ "$kind" = page ]; then
  pin_check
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
  pin_check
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
        read -r _ conclusion event snap_run <<<"$newest"
        [ "$conclusion" = success ] || stop "upgrade-snapshots ended $conclusion on $to (run $snap_run); it is not started again for this commit"
        [ "$event" != workflow_dispatch ] || stop "upgrade-snapshots run $snap_run, started for $to, succeeded but needs-snapshots still says it does not cover the pilot's release $from; it is not started again"
      fi
      gh workflow run upgrade-snapshots.yml --ref main >/dev/null 2>&1 || stop "could not start upgrade-snapshots on main"
      echo "WAIT upgrade-snapshots started"
      exit 0
      ;;
    *) stop "check/ci_release_evidence.py needs-snapshots answered neither yes nor no" ;;
  esac
  pin_check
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

pin_check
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

pin_check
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
stop_before_launch() {
  if [ -n "${dep:-}" ]; then
    status inactive "stopped before launch $id" >/dev/null 2>&1 || say "could not mark deployment ${dep} inactive"
  fi
  stop "$1"
}
last_look() {
  local now rc
  git -C "$root" fetch -q origin main 2>/dev/null || stop_before_launch "git fetch origin main failed"
  now="$(git -C "$root" rev-parse refs/remotes/origin/main 2>/dev/null)" || stop_before_launch "could not read main's head"
  [ "$now" = "$to" ] || stop_before_launch "main moved from $to to $now while this run prepared; nothing is deployed"
  if [ -n "$accept" ]; then
    [ -f "$accepted/$to" ] || stop_before_launch "the acceptance $shown_logs/accepted/$to is gone; nothing is deployed"
  fi
  rc=0
  fetch_open_halts || rc=$?
  case "$rc" in
    0) ;;
    2) stop_before_launch "the open deploy-halt listing returned 100 results; refusing to launch" ;;
    *) stop_before_launch "could not list the deploy-halt issues" ;;
  esac
  [ -z "$open_halts" ] || stop_before_launch "the deploy-halt issue $(hashes "$open_halts") is open; nothing is deployed"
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
  last_look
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
  last_look
  logged bash deploy/aws/pilot-rollout.sh "$id" all "$to" "$out" --wait
fi

if [ "$rc" = 0 ] && [ "$log_failed" = no ]; then
  status success "$kind $id"
  for n in $to_notices; do
    gh issue close "$n" --comment "Deployed by $run_url: $kind rollout $id deployed $to." >/dev/null 2>&1 || say "could not close deploy-plan #$n after the $kind rollout deployed $to"
  done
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

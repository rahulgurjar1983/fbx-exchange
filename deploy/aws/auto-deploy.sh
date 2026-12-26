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
accepted_stops=""
accepted_commit=""
accepted_time=""
accepted_n=""
[[ "$accept_raw" != *$'\n'* ]] || { echo "auto-deploy: FBX_DEPLOY_ACCEPT holds a line break" >&2; exit 2; }
if [ -n "${GITHUB_RUN_ID:-}" ]; then run_url="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/actions/runs/$GITHUB_RUN_ID"; else run_url="no GitHub Actions run"; fi
shown_logs="${logs/#$HOME/\~}"
repo="repos/{owner}/{repo}"
name_rule='^[A-Za-z0-9_.:/=+@()-]+$'
step_ids=" W1 W2 W3 W4 W5 W6 W7 W8 W8R superseded W9 rollback probe idle runs page-state all U1 U2 U3 C1 C2 U4 U5 U6 U7 U8 U9 U10 F1 F2 F3 U12 page-release "

say() { echo "auto-deploy: $*"; }
stop() { echo "auto-deploy: STOP: $*" >&2; exit 1; }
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
logs, accepted, n = sys.argv[1], sys.argv[2], sys.argv[3]
p = os.path.join(accepted, n)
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
    unsafe(f"the accepted plan halt file {p} could not be inspected")
if inspect(logs, "the deploy state directory", True) is None or inspect(accepted, "the accepted-stops directory", True) is None or inspect(p, "the accepted plan halt file", False) is None:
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
if len(fields) not in (3, 4) or not all(fields):
    drop()
if len(fields) == 4 and not re.fullmatch(r"[A-Za-z0-9:._+-]+", fields[3]):
    drop()
stops, commit, when = fields[:3]
if not all(re.fullmatch(r"[A-Za-z0-9_.:/=+@()-]+", part) for part in stops.split(",")) or not re.fullmatch(r"[0-9a-f]{40}", commit) or not re.fullmatch(r"[A-Za-z0-9:._+-]+", when):
    drop()
print(stops, commit, when)
PY
}
prune_accepted() {
  python3 -I - "$1" "$2" "$3" <<'PY'
import os, re, stat, sys
logs, d, open_nums = sys.argv[1], sys.argv[2], set(sys.argv[3].split())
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
if not inspect(logs, "the deploy state directory") or not inspect(d, "the accepted-stops directory"):
    sys.exit(0)
try:
    names = os.listdir(d)
except OSError:
    names = []
for name in names:
    if re.fullmatch(r"[0-9]+", name) and name not in open_nums:
        try:
            os.unlink(os.path.join(d, name))
        except FileNotFoundError:
            pass
        except OSError:
            sys.exit("auto-deploy: STOP: could not remove a stale accepted file from the deploy state directory")
PY
}
write_accepted() {
  local n="$1" stops="$2" commit="$3" tmp
  mkdir -p "$logs" 2>/dev/null || stop "could not create the deploy state directory for the accepted stops"
  chmod 700 "$logs" 2>/dev/null || stop "could not make the deploy state directory owner-only"
  mkdir -p "$accepted" 2>/dev/null || stop "could not create the accepted-stops directory for deploy-halt #$n"
  chmod 700 "$accepted" 2>/dev/null || stop "could not make the accepted-stops directory owner-only"
  tmp="$(mktemp "$accepted/.tmp.XXXXXX" 2>/dev/null)" || stop "could not write the accepted stops for deploy-halt #$n; nothing is deployed"
  if ! printf '%s %s %s\n' "$stops" "$commit" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$tmp" 2>/dev/null; then
    rm -f "$tmp"
    stop "could not write the accepted stops for deploy-halt #$n; nothing is deployed"
  fi
  if ! chmod 600 "$tmp" 2>/dev/null; then
    rm -f "$tmp"
    stop "could not secure the accepted stops for deploy-halt #$n; nothing is deployed"
  fi
  if ! mv -fT "$tmp" "$accepted/$n" 2>/dev/null; then
    rm -f "$tmp"
    stop "could not store the accepted stops for deploy-halt #$n; nothing is deployed"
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

issues=""
page=1
while :; do
  got="$(api "$repo/issues?labels=deploy-halt&state=all&per_page=100&page=$page" | python3 -I -c '
import json, re, sys
items = json.load(sys.stdin)
print("count", len(items), sep="\t")
for i in items:
    if "pull_request" in i:
        continue
    rollout = re.search(r"\[rollout ([a-z0-9-]+)\]", i["title"])
    stops = re.search(r"^stops: (.*)$", i.get("body") or "", re.M)
    commit = re.search(r"^commit: ([0-9a-f]{40})\b", i.get("body") or "", re.M)
    kind = "plan" if i["title"].startswith("deploy-halt (plan):") else "other"
    print("\t".join([i["state"].upper(), str(i["number"]), kind, rollout.group(1) if rollout else "-", stops.group(1) if stops else "-", i.get("state_reason") or "-", commit.group(1) if commit else "-"]))' 2>/dev/null)" || stop "could not list the deploy-halt issues"
  raw_count="$(awk -F'\t' 'NR == 1 { print $2 }' <<<"$got")"
  [ "$raw_count" -gt 0 ] || break
  rows="$(awk -F'\t' 'NR > 1' <<<"$got")"
  if [ -n "$rows" ]; then
    if [ -n "$issues" ]; then
      issues="$issues
$rows"
    else
      issues="$rows"
    fi
  fi
  if [ "$raw_count" -lt 100 ]; then break; fi
  page=$((page + 1))
done
issue_of() { awk -F'\t' -v r="$1" '$4 == r { print $1 " " $2; exit }' <<<"$issues"; }
open_numbers="$(awk -F'\t' '$1 == "OPEN" { print $2 }' <<<"$issues" | paste -sd' ' -)"
prune_accepted "$logs" "$accepted" "$open_numbers"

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

others="$(awk -F'\t' '$1 == "OPEN" && $3 == "other" { print $2 }' <<<"$issues" | paste -sd' ' -)"
if [ -n "$others" ]; then
  [ -z "$accept_raw" ] || stop "accept passes only a plan halt whose stops it names exactly, and deploy-halt #${others// / #} is open"
  say "the open deploy-halt issue #${others// / #} stops every automatic deploy until a person closes it"
  exit 0
fi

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

if [ -n "$accept_raw" ]; then
  if [[ "$accept_raw" =~ ^([0-9a-f]{40}):(.+)$ ]]; then
    requested_commit="${BASH_REMATCH[1]}"
    accept="${BASH_REMATCH[2]}"
  elif [[ "$accept_raw" =~ ^[A-Za-z0-9_.:/=+@(),-]+$ ]]; then
    safe_names="$(awk -F'\t' -v c="$to" -v s="$accept_raw" '$1 == "OPEN" && $3 == "plan" && $7 == c && $5 == s { print $5; exit }' <<<"$issues")"
    if [ -n "$safe_names" ]; then
      stop "accept must name the commit and its stops as <sha40>:<names>; run: gh workflow run deploy-pilot.yml --ref main -f accept='$to:$safe_names'"
    fi
    stop "accept must name the commit and its stops as <sha40>:<names>; run: gh workflow run deploy-pilot.yml --ref main -f accept='<sha40>:<names>'"
  else
    stop "accept must name the commit and its stops as <sha40>:<names>; run: gh workflow run deploy-pilot.yml --ref main -f accept='<sha40>:<names>'"
  fi
  if [ "$requested_commit" != "$to" ]; then
    safe_names="$(awk -F'\t' -v c="$to" -v s="$accept" '$1 == "OPEN" && $3 == "plan" && $7 == c && $5 == s { print $5; exit }' <<<"$issues")"
    if [ -n "$safe_names" ]; then
      stop "accept is for commit $requested_commit, not main's head $to; run: gh workflow run deploy-pilot.yml --ref main -f accept='$to:$safe_names'"
    fi
    stop "accept is for commit $requested_commit, not main's head $to; run: gh workflow run deploy-pilot.yml --ref main -f accept='$to:<names>'"
  fi
fi

plan_rows="$(awk -F'\t' '$1 == "OPEN" && $3 == "plan"' <<<"$issues")"
stale_rows="$(awk -F'\t' -v c="$to" '$7 != c' <<<"$plan_rows")"
if [ -n "$stale_rows" ]; then
  while IFS= read -r n; do
    [ -n "$n" ] || continue
    record="$(read_accepted "$n")"
    case "$record" in
      unsafe\ *) stop "${record#unsafe }" ;;
    esac
    rm -f "$accepted/$n"
    old="$(awk -F'\t' -v num="$n" '$2 == num { print $7; exit }' <<<"$stale_rows")"
    gh issue close "$n" --comment "superseded by main's head $to; this plan was for $old" >/dev/null 2>&1 || stop "could not close deploy-halt #$n as superseded"
  done < <(awk -F'\t' '{ print $2 }' <<<"$stale_rows")
fi
plan_rows="$(awk -F'\t' -v c="$to" '$7 == c' <<<"$plan_rows")"
plans="$(awk -F'\t' '{ print $2 }' <<<"$plan_rows" | paste -sd' ' -)"
reopened="$(awk -F'\t' '$6 == "reopened" { print $2 }' <<<"$plan_rows" | paste -sd' ' -)"
if [ -n "$plans" ]; then
  if [ -n "$reopened" ]; then
    while IFS= read -r n; do
      [ -n "$n" ] || continue
      record="$(read_accepted "$n")"
      case "$record" in
        unsafe\ *) stop "${record#unsafe }" ;;
      esac
      rm -f "$accepted/$n"
    done < <(awk -F'\t' '$6 == "reopened" { print $2 }' <<<"$plan_rows")
    if [ -n "$accept" ]; then
      stop "deploy-halt #${reopened// / #} is reopened and is never accepted; close it and let the pipeline open a fresh one"
    fi
    say "the open deploy-halt issue #${reopened// / #} was reopened and is never accepted; close it and let the pipeline open a fresh one"
    exit 0
  fi
  if [ -z "$accept" ]; then
    while IFS= read -r n; do
      [ -n "$n" ] || continue
      record="$(read_accepted "$n")"
      case "$record" in
        missing | invalid) ;;
        unsafe\ *) stop "${record#unsafe }" ;;
        *)
          read -r accepted_stops accepted_commit accepted_time <<<"$record"
          if [ "$accepted_commit" = "$to" ]; then
            accepted_n="$n"
            accept="$accepted_stops"
            accepted_mode=yes
            break
          fi
          rm -f "$accepted/$n"
          ;;
      esac
    done < <(awk -F'\t' '{ print $2 }' <<<"$plan_rows")
    if [ "$accepted_mode" = no ]; then say "the open deploy-halt issue #${plans// / #} waits for a person to accept its stops (gh workflow run deploy-pilot.yml --ref main -f accept='$to:<names>')"; exit 0; fi
  fi
  unmatched="$(awk -F'\t' -v a="$accept" '$5 != a { print $2 }' <<<"$plan_rows" | paste -sd' ' -)"
  [ -z "$unmatched" ] || stop "accept is not exactly the stops of deploy-halt #${unmatched// / #}"
fi
if [ -n "$accept" ] && [ -z "$plans" ]; then
  stop "accept passes only a plan halt whose stops it names exactly, and no plan halt for main's head $to is open"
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
    if [ "$accepted_mode" = yes ] && [ "$names" != "$accept" ]; then
      rm -f "$accepted/$accepted_n"
      say "the open deploy-halt issue #${plans// / #} waits for a person to accept its stops (gh workflow run deploy-pilot.yml --ref main -f accept='$to:$names')"
      exit 0
    fi
    if [ "$accepted_mode" = yes ]; then rm -f "$accepted/$accepted_n"; fi
    [ -z "$accept" ] || stop "the accepted stops do not clear $to; auto_input.py still needs a person"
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

    gh workflow run deploy-pilot.yml --ref main -f accept='$to:$names'

That one dispatch names this commit and is enough: the deploy runner remembers this acceptance in $shown_logs/accepted/ for this issue across waits, so later runs without accept go on while main's head is still $to and needs these stops; closing this issue or deleting that file revokes it. When main's head moves past $to, the acceptance is removed, this issue is closed as superseded by the new head, and a new plan issue opens for the new head if it still needs one, even when the stops are the same. A reopened issue is never accepted: close it and let the pipeline open a fresh one, and a dispatch with accept on it is refused. Comments and other edits do not affect the acceptance. It passes this issue only while no other deploy-halt issue is open, and closes it when the deploy succeeds."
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
  while IFS= read -r n; do
    [ -n "$n" ] || continue
    write_accepted "$n" "$accept" "$to"
  done < <(awk -F'\t' '{ print $2 }' <<<"$plan_rows")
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

git -C "$root" fetch -q origin main 2>/dev/null || stop "git fetch origin main failed"
now="$(git -C "$root" rev-parse refs/remotes/origin/main)"
if [ "$now" != "$to" ]; then say "main moved from $to to $now while this run prepared; nothing was deployed, and the next run deploys the newer head"; exit 0; fi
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
  for n in $plans; do gh issue close "$n" --comment "Accepted by $run_url: $kind rollout $id deployed $to." >/dev/null 2>&1 || stop "could not close deploy-halt #$n after the $kind rollout deployed $to"; done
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

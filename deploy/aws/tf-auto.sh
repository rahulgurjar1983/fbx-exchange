#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/aws/tf-auto.sh plan|apply|halt|drift <summary file>"
[ "$#" = 2 ] || { echo "$usage" >&2; exit 2; }
command="$1"
summary="$2"
need() { for tool in "$@"; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done; }
need bash python3 sha256sum cut tail
case "$command" in apply | halt | drift) need gh ;; esac
here="$(cd "$(dirname "$0")" && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
saved="$config/pilot.plan"
private="$config/pilot-auto"
umask 077
mkdir -p "$private"
chmod 700 "$private"
export AWS_PROFILE="${AWS_PROFILE:-fbx-pilot}"
verdict_file="$private/verdict"
run_url="${GITHUB_SERVER_URL:-}/${GITHUB_REPOSITORY:-}/actions/runs/${GITHUB_RUN_ID:-}"
digest() { sha256sum "$1" | cut -d' ' -f1; }
verdict_of() { tail -n 1 "$1"; }

plan() {
  local rc=0 crc=0 verdict
  rm -f "$verdict_file" "$private/plan.json" "$summary"
  bash "$here/pilot-tf.sh" plan -detailed-exitcode > "$private/plan.log" 2>&1 || rc=$?
  case "$rc" in 0 | 2) ;; *) echo "refused: terraform plan failed (exit $rc); its output is in $private/plan.log on the runner, not in this log" >&2; return 2 ;; esac
  bash "$here/pilot-tf.sh" show -json > "$private/plan.json" 2>> "$private/plan.log" || { echo "refused: terraform show -json of the saved plan failed; see $private/plan.log on the runner" >&2; return 2; }
  python3 -I "$here/pilot-plan-class.py" "$private/plan.json" > "$private/summary.txt" 2>> "$private/plan.log" || crc=$?
  case "$crc" in 0 | 3) ;; *) echo "refused: the plan classifier failed (exit $crc); see $private/plan.log on the runner" >&2; return 2 ;; esac
  verdict="$(verdict_of "$private/summary.txt")"
  if { [ "$rc" = 0 ] && [ "$verdict" != none ]; } || { [ "$rc" = 2 ] && [ "$verdict" = none ]; }; then
    echo "refused: terraform's detailed exit code $rc and the classifier's '${verdict%% *}' disagree" >&2
    return 2
  fi
  printf '%s %s\n' "$(digest "$saved")" "${verdict%% *}" > "$verdict_file"
  cp "$private/summary.txt" "$summary"
  cat "$summary"
  [ "${verdict%% *}" != stop ] || return 3
}

open_issue() {
  gh issue list --label "$1" --state open --json number --jq '.[].number' | head -n 1
}

apply() {
  local halted recorded word rc=0
  halted="$(open_issue deploy-halt)" || { echo "refused: GitHub did not say whether a deploy-halt issue is open" >&2; return 2; }
  [ -z "$halted" ] || { echo "refused: deploy-halt issue #$halted is open; it stops every automatic apply until it is closed" >&2; return 1; }
  [ -s "$verdict_file" ] && [ -f "$saved" ] || { echo "refused: no judged saved plan; run deploy/aws/tf-auto.sh plan first" >&2; return 2; }
  read -r recorded word < "$verdict_file"
  rm -f "$verdict_file"
  case "$word" in
    none) echo "nothing to apply: the plan is empty"; return 0 ;;
    safe) ;;
    *) echo "refused: the plan was judged '$word', not safe; a person applies it" >&2; return 1 ;;
  esac
  [ "$(digest "$saved")" = "$recorded" ] || { echo "refused: the saved plan changed after it was judged; plan again" >&2; return 2; }
  bash "$here/pilot-tf.sh" apply > "$private/apply.log" 2>&1 || { echo "refused: terraform apply of the saved plan failed; see $private/apply.log on the runner" >&2; return 2; }
  plan > /dev/null || rc=$?
  rm -f "$verdict_file"
  if [ "$rc" = 0 ] && [ "$(verdict_of "$summary")" = none ]; then
    echo "applied the saved plan; the plan after it is empty"
    return 0
  fi
  [ ! -f "$summary" ] || cat "$summary"
  echo "refused: the plan after the apply is not empty (exit $rc); a person looks" >&2
  return 2
}

fence="$(printf '\140\140\140')"
body() {
  if [ -s "$summary" ]; then
    printf '%s\n\n%s\n%s\n%s\n\nRun: %s\n' "$1" "$fence" "$(cat "$summary")" "$fence" "$run_url"
  else
    printf '%s\n\nThe plan or apply failed before a summary existed; the run says where it stopped.\n\nRun: %s\n' "$1" "$run_url"
  fi
}

halt() {
  local number text="$private/halt.md"
  body "The pilot's Terraform did not apply itself; a person decides. Close this issue to let automatic deploys run again." > "$text"
  number="$(open_issue deploy-halt)"
  if [ -n "$number" ]; then
    gh issue comment "$number" --body-file "$text" > /dev/null
    echo "commented on deploy-halt issue #$number"
  else
    gh label create deploy-halt --force --color B60205 --description "Stops every automatic deploy until closed" > /dev/null
    gh issue create --title "Pilot Terraform needs a person" --label deploy-halt --body-file "$text"
  fi
}

drift() {
  local rc=0 number text="$private/drift.md"
  plan || rc=$?
  case "$rc" in 0 | 3) ;; *) return "$rc" ;; esac
  number="$(open_issue infra-drift)"
  if [ "$(verdict_of "$summary")" = none ]; then
    [ -z "$number" ] || { gh issue close "$number" --comment "The daily plan is empty again: $run_url" > /dev/null; echo "closed infra-drift issue #$number"; }
    return 0
  fi
  body "The pilot's live AWS differs from deploy/aws/terraform/pilot at main. The daily run never applies; a push to main touching the module does, when the plan is safe." > "$text"
  if [ -n "$number" ]; then
    gh issue edit "$number" --body-file "$text" > /dev/null
    echo "updated infra-drift issue #$number"
  else
    gh label create infra-drift --force --color FBCA04 --description "Terraform drift on the pilot" > /dev/null
    gh issue create --title "Pilot Terraform drift" --label infra-drift --body-file "$text"
  fi
}

case "$command" in
  plan) plan ;;
  apply) apply ;;
  halt) halt ;;
  drift) drift ;;
  *) echo "$usage" >&2; exit 2 ;;
esac

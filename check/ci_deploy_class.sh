#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

[ "$#" = 2 ] || { echo "usage: ci_deploy_class.sh <base sha> <head sha>" >&2; exit 2; }
base="$1"
head="$2"
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"
command -v python3 >/dev/null || { echo "FAIL: python3 is required" >&2; exit 1; }
for name in base head; do
  sha="${!name}"
  [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || { echo "FAIL: the $name '$sha' is not a full commit SHA" >&2; exit 1; }
  git -C "$root" cat-file -e "$sha^{commit}" 2>/dev/null \
    || { echo "FAIL: the $name commit $sha is not in this checkout" >&2; exit 1; }
done
set +e
merge_base="$(git -C "$root" merge-base "$base" "$head")"
status=$?
set -e
[ "$status" = 0 ] && [[ "$merge_base" =~ ^[0-9a-f]{40}$ ]] || { echo "FAIL: git merge-base $base $head exited $status" >&2; exit 1; }

out="$(mktemp)"
err="$(mktemp)"
trap 'rm -f "$out" "$err"' EXIT
reported=""

classify() {
  local flag="${1:-}" rc said
  : > "$out"
  set +e
  said="$(python3 -I "$root/deploy/aws/rollout/auto_input.py" "$merge_base" "$head" "$out" ${flag:+"$flag"} 2>"$err")"
  rc=$?
  set -e
  case "$rc" in
    0)
      if [ -n "$said" ] && [ "$said" != "$reported" ]; then
        printf '%s\n' "$said"
        if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
          printf '%s\n' "$said" >> "$GITHUB_STEP_SUMMARY"
        fi
        reported="$said"
      fi
      ;;
    3)
      [ ! -s "$err" ] || cat "$err" >&2
      [ -z "$said" ] || printf '%s\n' "$said"
      echo "ci_deploy_class: auto_input.py answered PLAN for the range $merge_base..$head" >&2
      exit 3
      ;;
    *)
      [ ! -s "$err" ] || cat "$err" >&2
      [ -z "$said" ] || printf '%s\n' "$said" >&2
      echo "FAIL: auto_input.py exited $rc for the range $merge_base..$head" >&2
      exit 1
      ;;
  esac
}

classify
classify --page-live

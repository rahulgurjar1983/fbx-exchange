#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

[ "$#" = 3 ] || { echo "usage: ci_changes.sh <event> <base sha> <head sha>" >&2; exit 2; }
event="$1"
base="$2"
head="$3"
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"
command -v python3 >/dev/null || { echo "FAIL: python3 is required" >&2; exit 1; }

answer() {
  local out
  out="$(python3 -I "$here/ci_classes.py" decide "$1")"
  [[ "$out" =~ ^skip=\[.*\]$ ]] || { echo "FAIL: ci_classes.py answered '$out', not one skip=[...] line" >&2; exit 1; }
  echo "$out"
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    echo "$out" >> "$GITHUB_OUTPUT"
  fi
  echo "ci_changes: $2" >&2
}

if [ "$event" != pull_request ]; then
  answer "$event" "a $event event is decided by its event alone" </dev/null
  exit 0
fi

for name in base head; do
  sha="${!name}"
  [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || { echo "FAIL: the $name '$sha' is not a full commit SHA" >&2; exit 1; }
  git -C "$root" cat-file -e "$sha^{commit}" 2>/dev/null \
    || { echo "FAIL: the $name commit $sha is not in this checkout, so the changed files cannot be listed" >&2; exit 1; }
done

set +e
merge_base="$(git -C "$root" merge-base "$base" "$head")"
status=$?
set -e
if [ "$status" = 1 ] && [ -z "$merge_base" ]; then
  answer pull_request "the head $head shares no history with the base $base" </dev/null
  exit 0
fi
[ "$status" = 0 ] || { echo "FAIL: git merge-base $base $head exited $status" >&2; exit 1; }

list="$(mktemp)"
trap 'rm -f "$list"' EXIT
git -C "$root" diff --no-renames --name-only -z "$merge_base" "$head" > "$list"
answer pull_request "$(tr -cd '\0' < "$list" | wc -c) changed file(s) from the merge base $merge_base" < "$list"

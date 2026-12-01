#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

[ "$#" = 3 ] || { echo "usage: ci_changes.sh <event> <base sha> <head sha>" >&2; exit 2; }
event="$1"
base="$2"
head="$3"
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"
list="$here/ci_deploy_paths.txt"

answer() {
  echo "deploy=$1"
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    echo "deploy=$1" >> "$GITHUB_OUTPUT"
  fi
  echo "ci_changes: deploy=$1: $2" >&2
}

[ -f "$list" ] || { echo "FAIL: the path list $list is missing" >&2; exit 1; }
specs=()
while IFS= read -r line || [ -n "$line" ]; do
  [ -n "$line" ] || continue
  case "$line" in
    *[\*\?\[\]\\]* | :* | /* | ../* | */../* | .. | */..)
      echo "FAIL: $list: '$line' is not a literal path inside the tree" >&2
      exit 1
      ;;
  esac
  specs+=(":(top,literal)$line")
done < "$list"
[ "${#specs[@]}" -gt 0 ] || { echo "FAIL: the path list $list is empty" >&2; exit 1; }

if [ "$event" != pull_request ]; then
  answer run "a $event event always runs everything"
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
  answer run "the head $head shares no history with the base $base"
  exit 0
fi
[ "$status" = 0 ] || { echo "FAIL: git merge-base $base $head exited $status" >&2; exit 1; }

changed="$(git -C "$root" diff --no-renames --name-only -z "$merge_base" "$head" | tr '\0' '\n' | wc -l)"
if [ "$changed" = 0 ]; then
  answer run "the pull request changes no file"
  exit 0
fi
hits="$(git -C "$root" diff --no-renames --name-only "$merge_base" "$head" -- "${specs[@]}")"
if [ -n "$hits" ]; then
  answer run "$(wc -l <<<"$hits") of $changed changed files are under a listed path, first $(head -n 1 <<<"$hits")"
  exit 0
fi
answer skip "none of $changed changed files is under a path in check/ci_deploy_paths.txt"

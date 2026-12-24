#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

die() { echo "FAIL $*" >&2; exit 1; }

[ "$#" -eq 2 ] || die "usage: export/export.sh <commit> <out-dir>"
for tool in git tar find sort comm uniq grep xargs mktemp rm python3; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is not installed; the export needs it"
done

commit="$(git rev-parse --verify --quiet "$1^{commit}")" || die "$1 is not a commit in $(pwd)"
out="$2"
if [ -e "$out" ]; then
  [ -d "$out" ] || die "$out is not a directory"
  [ -z "$(find "$out" -mindepth 1 -maxdepth 1 -print -quit)" ] || die "$out is not empty"
else
  mkdir -p "$out"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git show "$commit:export/public-paths.txt" > "$work/paths" 2>/dev/null || die "$commit has no export/public-paths.txt"
bad="$(grep -vxE '[A-Za-z0-9._/+-]+' "$work/paths" || true)"
[ -z "$bad" ] || die "export/public-paths.txt holds a line that is not a plain path: $bad"
sort -c "$work/paths" 2>/dev/null || die "export/public-paths.txt is not sorted"
[ -z "$(uniq -d "$work/paths")" ] || die "export/public-paths.txt lists a path twice"
private="$(grep -E '^export/' "$work/paths" || true)"
[ -z "$private" ] || die "export/ is private and cannot be allowlisted: $private"
git ls-tree -r --name-only "$commit" | sort > "$work/tracked"
missing="$(comm -23 "$work/paths" "$work/tracked")"
[ -z "$missing" ] || die "the allowlist names paths that $commit does not hold: $missing"

xargs -d '\n' git archive --format=tar "$commit" -- < "$work/paths" | tar -x -C "$out" --no-same-owner
while IFS= read -r path; do
  [ -e "$out/$path" ] || [ -L "$out/$path" ] || die "$path is allowlisted but the archive did not write it"
done < "$work/paths"

if git cat-file -e "$commit:export/overlay" 2>/dev/null; then
  mkdir "$work/overlay"
  git archive --format=tar "$commit:export/overlay" | tar -x -C "$work/overlay" --no-same-owner
  rm -f "$work/overlay/.gitkeep" "$work/overlay/SETTINGS.md"
  (cd "$work/overlay" && tar -c --sort=name .) | tar -x -C "$out" --no-same-owner
fi

[ -f "$out/check/repodocs.py" ] || die "the exported tree has no check/repodocs.py to generate its README with"
(cd "$out" && PYTHONDONTWRITEBYTECODE=1 python3 check/repodocs.py gen) >&2 || die "repodocs.py gen failed in the exported tree"
rm -rf "$out/target"
leftover="$(cd "$out" && find . -name __pycache__ -print -quit)"
[ -z "$leftover" ] || die "repodocs.py gen left $leftover in the exported tree"

export GIT_INDEX_FILE="$work/index"
git --git-dir="$work/tree.git" init -q --bare
git --git-dir="$work/tree.git" --work-tree="$out" add -A -f
git --git-dir="$work/tree.git" write-tree

#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

die() { echo "FAIL $*" >&2; exit 1; }

[ "$#" -eq 2 ] || die "usage: export/export.sh <commit> <out-dir>"
for tool in git tar find sort comm uniq grep xargs mktemp rm python3 awk sed mv rmdir; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is not installed; the export needs it"
done

commit="$(git rev-parse --verify --quiet "$1^{commit}")" || die "$1 is not a commit in $(pwd)"
out="$2"
if [ -e "$out" ]; then
  existed=1
  [ -d "$out" ] || die "$out is not a directory"
  [ -z "$(find "$out" -mindepth 1 -maxdepth 1 -print -quit)" ] || die "$out is not empty"
else
  existed=0
  mkdir -p "$out"
fi

out="$(cd -- "$out" && pwd -P)" || die "cannot enter output directory $2"
out_id="$(find "$out" -maxdepth 0 -printf '%D:%i')"
work=""
stage=""
moved=()
cleanup() {
  local status=$? m
  if [ -n "$work" ]; then
    rm -rf "$work"
  fi
  if [ -d "$out" ] && [ "$(find "$out" -maxdepth 0 -printf '%D:%i' 2>/dev/null || true)" = "$out_id" ]; then
    if [ "$status" -ne 0 ] && [ "${#moved[@]}" -gt 0 ]; then
      for m in "${moved[@]}"; do
        rm -rf -- "$out/$m"
      done
    fi
    if [ -n "$stage" ] && [ -e "$stage" ]; then
      rm -rf -- "$stage"
    fi
    if [ "$status" -ne 0 ] && [ "$existed" = 0 ]; then
      rmdir -- "$out" 2>/dev/null || true
    fi
  fi
}
trap cleanup EXIT
work="$(mktemp -d)"
stage="$(mktemp -d "$out/.export.XXXXXX")"
generated=()

git show "$commit:export/public-paths.txt" > "$work/paths" 2>/dev/null || die "$commit has no export/public-paths.txt"
bad="$(grep -vxE '[A-Za-z0-9._/+-]+' "$work/paths" || true)"
[ -z "$bad" ] || die "export/public-paths.txt holds a line that is not a plain path: $bad"
sort -c "$work/paths" 2>/dev/null || die "export/public-paths.txt is not sorted"
[ -z "$(uniq -d "$work/paths")" ] || die "export/public-paths.txt lists a path twice"
private="$(grep -E '^export/' "$work/paths" || true)"
[ -z "$private" ] || die "export/ is private and cannot be allowlisted: $private"
git show "$commit:export/private-paths.txt" > "$work/private" 2>/dev/null || die "$commit has no export/private-paths.txt"
bad="$(grep -vxE '[A-Za-z0-9._@/+-]+' "$work/private" || true)"
[ -z "$bad" ] || die "export/private-paths.txt holds a line that is not a plain path: $bad"
sort -c "$work/private" 2>/dev/null || die "export/private-paths.txt is not sorted"
[ -z "$(uniq -d "$work/private")" ] || die "export/private-paths.txt lists a path twice"
git ls-tree -r --name-only "$commit" | sort > "$work/tracked"
missing="$(comm -23 "$work/paths" "$work/tracked")"
[ -z "$missing" ] || die "the allowlist names paths that $commit does not hold: $missing"
missing="$(comm -23 "$work/private" "$work/tracked")"
[ -z "$missing" ] || die "the private list names paths that $commit does not hold: $missing"
both="$(comm -12 "$work/paths" "$work/private")"
[ -z "$both" ] || die "paths are in both export/public-paths.txt and export/private-paths.txt: $both"
sort -u "$work/paths" "$work/private" > "$work/classified"
unclassed="$(comm -23 "$work/tracked" "$work/classified")"
[ -z "$unclassed" ] || die "paths are in neither export/public-paths.txt nor export/private-paths.txt: $unclassed"
not_regular() { awk -F'\t' '{split($1, m, " "); if (m[1] != "100644" && m[1] != "100755") print $2 " (mode " m[1] ")"}'; }
xargs -d '\n' git ls-tree -r "$commit" -- < "$work/paths" | not_regular > "$work/badmodes"
[ ! -s "$work/badmodes" ] || die "allowlisted entries that are not regular files (a symlink or a gitlink): $(tr '\n' ' ' < "$work/badmodes")"

: > "$work/overlay.list"
if git cat-file -e "$commit:export/overlay" 2>/dev/null; then
  git ls-tree -r "$commit" export/overlay | not_regular > "$work/badmodes"
  [ ! -s "$work/badmodes" ] || die "overlay entries that are not regular files (a symlink or a gitlink): $(tr '\n' ' ' < "$work/badmodes")"
  git ls-tree -r --name-only "$commit" export/overlay | sed 's#^export/overlay/##' | { grep -vxE '\.gitkeep|SETTINGS\.md' || true; } | sort > "$work/overlay.list"
fi

xargs -d '\n' git archive --format=tar "$commit" -- < "$work/paths" | tar -x -C "$stage" --no-same-owner
if [ -s "$work/overlay.list" ]; then
  mkdir "$work/overlay"
  git archive --format=tar "$commit:export/overlay" | tar -x -C "$work/overlay" --no-same-owner
  (cd "$work/overlay" && xargs -d '\n' tar -c --sort=name -- < "$work/overlay.list") | tar -x -C "$stage" --no-same-owner
fi

[ -f "$stage/check/repodocs.py" ] || die "the exported tree has no check/repodocs.py to generate its README with"
(cd "$stage" && PYTHONDONTWRITEBYTECODE=1 python3 check/repodocs.py gen) >&2 || die "repodocs.py gen failed in the exported tree"
rm -rf "$stage/target"

normalise() {
  local when
  when="$(git show -s --format=%ct "$commit")"
  find "$1" -type d -exec chmod 755 {} +
  find "$1" -type f -perm -u+x -exec chmod 755 {} +
  find "$1" -type f ! -perm -u+x -exec chmod 644 {} +
  find "$1" -exec touch -h -d "@$when" {} +
}
normalise "$stage"

{ cat "$work/paths" "$work/overlay.list"; for g in "${generated[@]}"; do echo "$g"; done; } | sort -u > "$work/expected"
(cd "$stage" && find . -mindepth 1 ! -type f ! -type d -printf '%P\n') | sort > "$work/odd"
[ ! -s "$work/odd" ] || die "the exported tree holds entries that are neither files nor directories: $(tr '\n' ' ' < "$work/odd")"
(cd "$stage" && find . -type f -printf '%P\n') | sort > "$work/files"
extra="$(comm -13 "$work/expected" "$work/files")"
[ -z "$extra" ] || die "the exported tree holds files that are not allowlisted, overlay or generated: $extra"
gone="$(comm -23 "$work/expected" "$work/files")"
[ -z "$gone" ] || die "the exported tree lacks permitted files: $gone"
awk -F/ '{p = ""; for (i = 1; i < NF; i++) {p = (i == 1 ? $1 : p "/" $i); print p}}' "$work/expected" | sort -u > "$work/dirs.expected"
(cd "$stage" && find . -mindepth 1 -type d -printf '%P\n') | sort > "$work/dirs"
strays="$(comm -13 "$work/dirs.expected" "$work/dirs")"
[ -z "$strays" ] || die "the exported tree holds directories with no permitted file: $strays"

export GIT_INDEX_FILE="$work/index"
git --git-dir="$work/tree.git" init -q --bare
git --git-dir="$work/tree.git" --work-tree="$stage" add -A -f
hash="$(git --git-dir="$work/tree.git" write-tree)"
added="$(find "$out" -mindepth 1 -maxdepth 1 ! -name "${stage##*/}" -print -quit)"
[ -z "$added" ] || die "$out gained entries while the export ran: $added"
while IFS= read -r -d '' entry; do
  name="${entry#./}"
  [ ! -e "$out/$name" ] && [ ! -L "$out/$name" ] || die "$out gained entries while the export ran: $name"
  mv -n -T -- "$stage/$name" "$out/$name" || die "cannot move $name into $out"
  moved+=("$name")
done < <(cd "$stage" && find . -mindepth 1 -maxdepth 1 -print0)
rmdir -- "$stage"
when="$(git show -s --format=%ct "$commit")"
chmod 755 "$out"
touch -h -d "@$when" "$out"
echo "export: git tree hash $hash is the one to compare; file times and modes are fixed to the commit's time and 644 or 755" >&2
echo "$hash"

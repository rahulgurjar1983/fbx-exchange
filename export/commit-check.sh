#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

die() { echo "FAIL $*" >&2; exit 1; }

[ "$#" -eq 2 ] || die "usage: export/commit-check.sh <repo dir> <exported git tree hash>"
command -v git >/dev/null 2>&1 || die "git is not installed; the commit check needs it"
login="rahulgurjar"
address="6424678+rahulgurjar@users.noreply.github.com"
repo="$1"
want="$2"
head="$(git -C "$repo" rev-parse --verify --quiet 'HEAD^{commit}')" || die "$repo has no commit to push"
fails=()
[ "$(git -C "$repo" rev-list --count HEAD)" = 1 ] || fails+=("the commit has history; the first public commit has no parent")
[ -z "$(git -C "$repo" log -1 --format=%P HEAD)" ] || fails+=("the commit has a parent")
[ "$(git -C "$repo" log -1 --format=%an HEAD)" = "$login" ] || fails+=("the author name is not the account login $login")
[ "$(git -C "$repo" log -1 --format=%ae HEAD)" = "$address" ] || fails+=("the author address is not the account's no-reply address")
[ "$(git -C "$repo" log -1 --format=%cn HEAD)" = "$login" ] || fails+=("the committer name is not the account login $login")
[ "$(git -C "$repo" log -1 --format=%ce HEAD)" = "$address" ] || fails+=("the committer address is not the account's no-reply address")
[ "$(git -C "$repo" rev-parse 'HEAD^{tree}')" = "$want" ] || fails+=("the commit's tree is not the exported tree $want")
message="$(git -C "$repo" log -1 --format=%B HEAD)"
if grep -qiE '^[[:space:]]*claude-session[[:space:]]*:|https?://claude\.ai' <<<"$message"; then fails+=("the message names a session"); fi
while IFS= read -r line; do
  grep -qiE 'noreply' <<<"$line" || fails+=("a co-author trailer names a personal address")
done < <(grep -iE '^[[:space:]]*co-authored-by[[:space:]]*:' <<<"$message" || true)
grep -qiE '@gmail\.com' <<<"$message" && fails+=("the message names a personal address")
if [ "${#fails[@]}" -gt 0 ]; then
  printf 'FAIL %s\n' "${fails[@]}"
  exit 1
fi
echo "PASS commit $head: one commit with no parent, author and committer $login <no-reply>, no session or personal trailer, tree $want"

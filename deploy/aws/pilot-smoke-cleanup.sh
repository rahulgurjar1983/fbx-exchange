#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
usage="usage: pilot-smoke-cleanup.sh <run id> | <smoke address> | --sweep | --count <run id>"
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/pilot-kratos-admin.sh"
mode=delete
case "$#:${1:-}" in
  1:--sweep) mode=sweep ;;
  2:--count) mode=count; shift ;;
  1:*) ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
target="${1:-}"
pattern=""
case "$mode:$target" in
  sweep:*) pattern="$smoke_address" ;;
  *@*) [[ "$target" =~ $smoke_address ]] || { echo "refused: $target is not a smoke address" >&2; exit 1; }; pattern="^${target//./\\.}$" ;;
  *) [[ "$target" =~ $smoke_run ]] || { echo "refused: $target is not a smoke run id" >&2; exit 1; }; pattern="^smoke-$target-[ab]@pilot\\.fbatchex\\.com$" ;;
esac
live="$invites_dir/invites"
[ -f "$live" ] || { echo "$live is missing" >&2; exit 1; }
matching() { grep -E "$pattern" || true; }
if [ "$mode" != count ]; then
  for address in $(identity_emails | matching); do
    [[ "$address" =~ $smoke_address ]] || { echo "refused: $address" >&2; exit 1; }
    for id in $(identity_ids "$address"); do
      [ "$(admin DELETE "/admin/identities/$id" | head -1)" = 204 ] || { echo "FAIL: deleting an identity of $address did not answer 204" >&2; exit 1; }
    done
  done
  if grep -qE "$pattern" "$live"; then
    { grep -vE "$pattern" "$live" || true; } | replace_invites
  fi
fi
identities="$(identity_emails | matching | grep -c . || true)"
invites="$(matching < "$live" | grep -c . || true)"
echo "$identities identities and $invites invites match ${target:-the smoke pattern}"
[ "$mode" = count ] || [ "$identities$invites" = 00 ] || { echo "FAIL: $identities identities and $invites invites are left" >&2; exit 1; }

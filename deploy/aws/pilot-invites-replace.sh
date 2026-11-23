#!/usr/bin/env bash
set -euo pipefail
dir="${1:?usage: pilot-invites-replace.sh <invite directory>}"
next="$dir/invites.new"
live="$dir/invites"
[ -f "$next" ] || { echo "$next is missing" >&2; exit 1; }
if [ -f "$live" ] && cmp -s "$next" "$live"; then exit 0; fi
staged="$(mktemp "$dir/.invites.XXXXXX")"
trap 'rm -f "$staged"' EXIT
cp "$next" "$staged"
chown --reference="$next" "$staged"
chmod --reference="$next" "$staged"
mv -fT "$staged" "$live"
trap - EXIT
echo replaced

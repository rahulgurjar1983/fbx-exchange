#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
usage="usage: pilot-smoke-invite.sh add <run id>"
[ "$#" = 2 ] && [ "$1" = add ] || { echo "$usage" >&2; exit 1; }
run="$2"
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/pilot-kratos-admin.sh"
[[ "$run" =~ $smoke_run ]] || { echo "refused: $run is not a smoke run id" >&2; exit 1; }
a="smoke-$run-a@pilot.fbatchex.com"
b="smoke-$run-b@pilot.fbatchex.com"
for address in "$a" "$b"; do [[ "$address" =~ $smoke_address ]] || { echo "refused: $address" >&2; exit 1; }; done
live="$invites_dir/invites"
[ -f "$live" ] || { echo "$live is missing" >&2; exit 1; }
{ grep -vxF -e "$a" -e "$b" "$live" || true; printf '%s\n%s\n' "$a" "$b"; } | replace_invites
if ! grep -qxF "$a" "$live" || ! grep -qxF "$b" "$live"; then echo "FAIL: the invite list lacks run $run's addresses" >&2; exit 1; fi
echo "invited the two addresses of run $run"

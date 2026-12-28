#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: pilot-feedback.sh [all]. A run marks the new feedback as listed before it prints it, so if a run is cut short, run it again with all to read everything."
case "$#:${1-}" in
  0:) flag=() ;;
  1:all) flag=(--all) ;;
  1:-h | 1:--help) echo "$usage"; exit 0 ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/pilot-kratos-admin.sh"
exchange="$(container exchange)"
rows="$(mktemp)"
trap 'rm -f "$rows"' EXIT
docker exec -i "$exchange" fbx-exchange feedback "${flag[@]}" > "$rows"
[ -s "$rows" ] || { echo "no new feedback"; exit 0; }
field() { python3 -I -c 'import json, sys; v = json.loads(sys.argv[1]).get(sys.argv[2]); print("" if v is None else v)' "$1" "$2"; }
while IFS= read -r line; do
  email=""
  identity="$(field "$line" identity)"
  if [ "$(field "$line" may_reply)" = True ] && [ -n "$identity" ]; then
    [[ "$identity" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || { echo "FAIL: the exchange gave an identity that is not a UUID" >&2; exit 1; }
    answer="$(admin GET "/admin/identities/$identity")"
    if [ "$(head -1 <<<"$answer")" = 200 ]; then
      email="$(tail -n +2 <<<"$answer" | python3 -I -c 'import json, sys; import re; print(re.sub(r"[\x00-\x1f\x7f-\x9f]", "", str((json.load(sys.stdin).get("traits") or {}).get("email", ""))))')"
    fi
  fi
  python3 -I -c '
import json, sys
row = json.loads(sys.argv[1])
who = "signed in, account " + row["account"] if row["account"] else ("signed in, no account yet" if row["identity"] else "not signed in")
reply = "may reply" + (": " + sys.argv[2] if sys.argv[2] else " (address not found)") if row["may_reply"] else "no reply wanted" if row["identity"] else "no account address: an answer goes to an address in the message, if it gives one"
print("#%d  %s  %s  view %s  %s" % (row["id"], row["received_at"], who, row["view"], reply))
print("  browser: " + row["agent"])
for text in row["message"].split("\n"):
    print("  | " + text)
print()
' "$line" "$email"
done < "$rows"

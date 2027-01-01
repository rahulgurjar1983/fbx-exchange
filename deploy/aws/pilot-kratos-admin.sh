#!/usr/bin/env bash
for tool in docker python3; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
project="${FBX_PROJECT:-fbx}"
[[ "$project" =~ ^fbx(-test-[0-9]{8}t[0-9]{6}z-[0-9a-f]{8})?$ ]] || { echo "FBX_PROJECT is fbx or fbx-test-<run id>, not $project" >&2; exit 1; }
socat_image=alpine/socat@sha256:7f9a06753033f2b7de18edc2353f2c15153413d95a039163c6db270fc7a6c3b0
smoke_address='^smoke-[0-9]{8}t[0-9]{6}z-[0-9a-f]{8}-[ab]@pilot\.fbatchex\.com$'
operator_address='^operator-[a-z0-9-]{3,24}-1@pilot\.fbatchex\.com$'
smoke_run='^[0-9]{8}t[0-9]{6}z-[0-9a-f]{8}$'

admin() {
  local method="$1" path="$2" body="${3-}" length
  length="$(printf '%s' "$body" | wc -c)"
  {
    printf '%s %s HTTP/1.0\r\nHost: kratos-admin:4434\r\nAccept: application/json\r\n' "$method" "$path"
    if [ -n "$body" ]; then printf 'Content-Type: application/json\r\nContent-Length: %s\r\n' "$length"; fi
    printf '\r\n%s' "$body"
  } | docker run --rm -i --network "${project}_identity-admin" --entrypoint socat "$socat_image" -t 30 -T 30 - TCP:kratos-admin:4434,shut-none \
    | python3 -I -c '
import sys
head, _, body = sys.stdin.buffer.read().partition(b"\r\n\r\n")
words = head.split(b" ")
if len(words) < 2 or not words[1].isdigit():
    sys.exit("kratos-admin gave no HTTP answer")
sys.stdout.write(words[1].decode() + "\n" + body.decode())
'
}

json_get() {
  python3 -I -c '
import json, sys
value = json.load(sys.stdin)
for key in sys.argv[1:]:
    value = value[int(key)] if isinstance(value, list) else value.get(key)
print("" if value is None else (value if isinstance(value, str) else json.dumps(value)))
' "$@"
}

quote() { python3 -I -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"; }

identity_ids() {
  local answer status
  answer="$(admin GET "/admin/identities?credentials_identifier=$(quote "$1")")"
  status="$(head -1 <<<"$answer")"
  [ "$status" = 200 ] || { echo "listing identities for an address answered $status" >&2; return 1; }
  tail -n +2 <<<"$answer" | python3 -I -c '
import json, sys
for identity in json.load(sys.stdin):
    print(identity["id"])
'
}

identity_emails() {
  local answer status
  answer="$(admin GET "/admin/identities?page_size=1000")"
  status="$(head -1 <<<"$answer")"
  [ "$status" = 200 ] || { echo "listing identities answered $status" >&2; return 1; }
  tail -n +2 <<<"$answer" | python3 -I -c '
import json, sys
identities = json.load(sys.stdin)
if len(identities) >= 1000:
    sys.exit("1000 identities or more: the listing may be cut")
for identity in identities:
    print((identity.get("traits") or {}).get("email", "").lower())
'
}

container() {
  local id
  id="$(docker ps -q --filter "label=com.docker.compose.project=$project" --filter "label=com.docker.compose.service=$1")"
  [ "$(wc -w <<<"$id")" = 1 ] || { echo "not one running $1 container in project $project" >&2; return 1; }
  echo "$id"
}

invites_dir="${FBX_INVITES_DIR:-/opt/fbx/invites}"

replace_invites() {
  local next="$invites_dir/invites.new"
  cat > "$next"
  chown --reference="$invites_dir/invites" "$next"
  chmod --reference="$invites_dir/invites" "$next"
  bash "$(dirname "${BASH_SOURCE[0]}")/pilot-invites-replace.sh" "$invites_dir" >/dev/null
}

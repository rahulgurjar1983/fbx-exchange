#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: pilot-reset-identity.sh totp|password|revoke|abandon <address>"
[ "$#" = 2 ] || { echo "$usage" >&2; exit 1; }
mode="$1"
address="$2"
case "$mode" in totp | password | revoke | abandon) ;; *) echo "$usage" >&2; exit 1 ;; esac
[[ "$address" =~ ^[A-Za-z0-9._+-]+@[A-Za-z0-9.-]+$ ]] || { echo "refused: $address is not a plain address" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/pilot-kratos-admin.sh"
ids="$(identity_ids "$address")"
[ "$(wc -w <<<"$ids")" = 1 ] || { echo "FAIL: $(wc -w <<<"$ids") identities hold $address, not one" >&2; exit 1; }
id="$ids"
[[ "$id" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || { echo "FAIL: Kratos gave an identity id that is not a UUID" >&2; exit 1; }
expect() { local got; got="$(head -1 <<<"$1")"; [ "$got" = "$2" ] || { echo "FAIL: $3 answered $got, not $2" >&2; exit 1; }; }
held() {
  local postgres found
  postgres="$(container postgres)"
  found="$(docker exec -i "$postgres" psql -q -U postgres -d identity -tA -v ON_ERROR_STOP=1 -c "SELECT encode(account, 'hex') FROM account WHERE identity = '$id'")"
  [ -z "$found" ] || [[ "$found" =~ ^[0-9a-f]{32}$ ]] || { echo "FAIL: the key store gave an account that is not 32 hex" >&2; exit 1; }
  echo "$found"
}

case "$mode" in
  totp)
    account="$(held)"
    if [ -n "$account" ]; then
      echo "refused: $id holds exchange account $account; a lost TOTP device on it means a new account: the tester cancels open orders and the operator runs pilot-reset-identity.sh abandon $address" >&2
      exit 1
    fi
    expect "$(admin DELETE "/admin/identities/$id/credentials/totp")" 204 "removing the TOTP credential"
    echo "TOTP removed from $id, which holds no exchange account; the password stays; the tester signs in and enrols a new device"
    ;;
  revoke)
    expect "$(admin DELETE "/admin/identities/$id/sessions")" 204 "revoking the sessions"
    echo "every session of $id is revoked"
    ;;
  password)
    answer="$(admin GET "/admin/identities/$id")"
    expect "$answer" 200 "reading the identity"
    pair="$(tail -n +2 <<<"$answer" | python3 -I -c '
import json, secrets, sys
identity = json.load(sys.stdin)
word = secrets.token_urlsafe(18)
body = {"schema_id": identity["schema_id"], "state": identity["state"], "traits": identity["traits"],
        "credentials": {"password": {"config": {"password": word}}}}
print(word)
print(json.dumps(body))
')"
    expect "$(admin PUT "/admin/identities/$id" "$(tail -n +2 <<<"$pair")")" 200 "setting the one-time password"
    expect "$(admin DELETE "/admin/identities/$id/sessions")" 204 "revoking the sessions"
    echo "one-time password for $address: $(head -1 <<<"$pair")"
    ;;
  abandon)
    account="$(held)"
    if [ -n "$account" ]; then
      api="${FBX_API_URL:-$(sed -n 's/^FBX_PAGE_ORIGIN=//p' /opt/fbx/host.env 2>/dev/null)}"
      [ -n "$api" ] || { echo "set FBX_API_URL; /opt/fbx/host.env has no FBX_PAGE_ORIGIN" >&2; exit 1; }
      request="$here/fbx_request.py"
      [ -f "$request" ] || request="$here/../../check/fbx_request.py"
      exchange="$(container exchange)"
      key="$(mktemp)"
      trap 'shred -u "$key" 2>/dev/null || rm -f "$key"' EXIT
      docker exec "$exchange" fbx-exchange key create --account "$account" --scope read > "$key"
      open="$(python3 -I -c '
import json, sys
sys.path.insert(0, sys.argv[1])
import fbx_request
status, answer = fbx_request.signed(sys.argv[2].rstrip("/"), sys.argv[3], "GET", "/v1/orders/open")
if status != 200:
    sys.exit(f"GET /v1/orders/open answered {status}")
print(len(answer["orders"]))
' "$(dirname "$request")" "$api" "$key")"
      docker exec "$exchange" fbx-exchange key revoke "$(json_get id < "$key")" >/dev/null
      [ "$open" = 0 ] || { echo "FAIL: account $account has $open open orders; the tester sends DELETE /v1/orders first" >&2; exit 1; }
    fi
    expect "$(admin DELETE "/admin/identities/$id")" 204 "deleting the identity"
    docker exec -i "$(container postgres)" psql -q -U postgres -d identity -v ON_ERROR_STOP=1 -c "DELETE FROM competition_mail WHERE identity = '$id'" >/dev/null
    echo "identity $id deleted; ${account:+account $account keeps its balance with no open order; }the address stays invited and registers a new account"
    ;;
esac

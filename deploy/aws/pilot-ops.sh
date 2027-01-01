#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
ops_source="${BASH_SOURCE[0]:-}"
usage="usage: pilot-ops.sh who | stop <account> | start <account> | operator <account> | clear-link <account> | restore-link <account> | pause-sign-up | resume-sign-up | health | backup-list | funnel [hours] | agents [hours] | visitors [hours] | errors [hours] | format2-file <file> | journal-dump --out <name>.copy.gz [--rate <bytes a second>] [--apply]   (<account> is 32 lower-case hex digits, as who prints it; hours is 1 to 720, default 24)"
house_usage="usage: pilot-ops.sh house-account <name> --out <path> [--resume] [--key --key-out <path> [--replace-key]] [--apply] | <name> --key --credentials <path> --key-out <path> [--replace-key] [--apply] | <name> --unmark [--apply] | --list"
dump_usage="usage: pilot-ops.sh journal-dump --out <name>.copy.gz [--rate <bytes a second, with K or M>] [--apply]   (a dry run without --apply; the rate is 4M, 4 MiB a second, unless given)"
dump_rate=4M
dump_lock_timeout=2s
dump_origin="${FBX_PILOT_ORIGIN:-https://pilot.fbatchex.com}"
release_lock="${FBX_RELEASE_LOCK:-/opt/fbx/release.lock}"
sign_ups_a_day=200
codes_a_day=1000
faucet_claims_a_day=500
book_open_max=10000
paused_count=1000000000
paused_days=3650
today="(now() AT TIME ZONE 'UTC')::date"
backup_dir="${FBX_BACKUP_DIR:-/var/backups}"
host_env="${FBX_HOST_ENV:-/opt/fbx/host.env}"
archive_prefix=host-backups
aws_cli_image="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0}"

known_command() {
  case "$#:${1-}" in
    1:who | 1:pause-sign-up | 1:resume-sign-up | 1:health | 1:backup-list | 1:funnel | 1:agents | 1:errors | 1:visitors) ;;
    2:stop | 2:start | 2:operator | 2:clear-link | 2:restore-link) [[ "$2" =~ ^[0-9a-f]{32}$ ]] ;;
    2:funnel | 2:agents | 2:errors | 2:visitors) [[ "$2" =~ ^[1-9][0-9]{0,2}$ ]] && [ "$2" -le 720 ] ;;
    2:visitor-day) [[ "$2" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] && date -u -d "$2" +%s >/dev/null 2>&1 ;;
    2:format2-file-bytes) [[ "$2" =~ ^[A-Za-z0-9+/]+={0,2}$ ]] ;;
    *) return 1 ;;
  esac
}

host_transport() {
  local config known ip
  command -v ssh >/dev/null || { echo "ssh is required" >&2; exit 1; }
  config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
  known="$config/pilot-exchange-known_hosts"
  [ -s "$known" ] || { echo "$known is missing: it pins the pilot host's address and key" >&2; exit 1; }
  ip="$(awk '{print $1}' "$known" | sort -u)"
  [[ "$ip" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || { echo "$known does not name one IPv4 address" >&2; exit 1; }
  transport=(ssh -o UserKnownHostsFile="$known" -o StrictHostKeyChecking=yes -o BatchMode=yes -o IdentitiesOnly=yes -o ConnectTimeout=10
    -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -i "$config/try-host-ssh" "admin@$ip" sudo -n bash -s -- "$@")
}

to_host() {
  local rc=0
  local -a transport
  host_transport "$@"
  "${transport[@]}" < "$ops_source" || rc=$?
  if [ "$rc" = 255 ]; then
    case "$1" in
      house-*) echo "FAIL: the connection to the pilot host failed or was lost during house-account" >&2 ;;
      journal-dump-*) echo "FAIL: the connection to the pilot host ended during the journal dump; nothing was written on the host; run it again" >&2 ;;
      *) echo "FAIL: the connection to the pilot host failed or was lost; every command here is safe to run again" >&2 ;;
    esac
  fi
  return "$rc"
}

fail() { echo "FAIL: $*" >&2; exit 1; }
psql_in() { docker exec -i "$postgres" psql -X -q -U postgres -d "$1" -tA -F '|' -v ON_ERROR_STOP=1 "${@:2}"; }
read_only() { docker exec -i -e PGOPTIONS="-c default_transaction_read_only=on -c statement_timeout=60s" "$postgres" psql -X -q -U postgres -d "$1" -tA -F '|' -v ON_ERROR_STOP=1 -c "$2"; }
exchange_setting() { docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$exchange" | sed -n "s/^$1=//p"; }
status_of() { head -1 <<<"$1"; }

who() {
  local book open_registration
  book="$(exchange_setting FBX_BOOK_OPEN_MAX)"
  open_registration="$(exchange_setting FBX_OPEN_REGISTRATION)"
  read_only identity "SELECT kind, n FROM daily_count WHERE day = $today" > "$work/counts"
  read_only identity "SELECT encode(account, 'hex'), identity FROM account" > "$work/accounts"
  read_only identity "SELECT encode(account, 'hex'), count(*) FROM api_key WHERE state <> 'revoked' GROUP BY account" > "$work/keys"
  read_only kratos "SELECT id FROM identities WHERE state = 'inactive'" > "$work/locked"
  read_only journal "
    WITH begin_of_day AS (
      SELECT coalesce((SELECT seq FROM journal WHERE kind = 'snapshot' AND line::jsonb ->> 'time' < to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD') ORDER BY seq DESC LIMIT 1), 0) AS seq)
    SELECT line::jsonb ->> 'account', count(*) FILTER (WHERE kind <> 'fill'), count(*) FILTER (WHERE kind = 'fill')
    FROM journal
    WHERE kind IN ('order_accepted', 'order_replaced', 'fill') AND seq > (SELECT seq FROM begin_of_day)
      AND line::jsonb ->> 'time' >= to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD')
    GROUP BY 1" > "$work/today"
  read_only journal "SELECT line::jsonb ->> 'account', count(*) FROM journal WHERE kind = 'faucet_credit' GROUP BY 1" > "$work/faucet"
  read_only journal "
    WITH opened AS MATERIALIZED (SELECT line::jsonb ->> 'account' AS account FROM journal WHERE kind = 'account_opened'),
    held AS MATERIALIZED (
      SELECT o.account, min(coalesce(z.seq, 0)) AS seq
      FROM opened o CROSS JOIN (VALUES ('BTC'), ('USDT')) AS a(asset)
      CROSS JOIN LATERAL (
        SELECT line::jsonb -> 'body' ->> 'reserved' AS reserved FROM journal
        WHERE kind = 'balance' AND line::jsonb ->> 'account' = o.account AND line::jsonb -> 'body' ->> 'asset' = a.asset
        ORDER BY seq DESC LIMIT 1) AS l
      LEFT JOIN LATERAL (
        SELECT seq FROM journal
        WHERE kind = 'balance' AND line::jsonb ->> 'account' = o.account AND line::jsonb -> 'body' ->> 'asset' = a.asset
          AND line::jsonb -> 'body' ->> 'reserved' = '0'
        ORDER BY seq DESC LIMIT 1) AS z ON true
      WHERE l.reserved <> '0' GROUP BY o.account)
    SELECT h.account, j.seq, j.kind, j.line::jsonb -> 'body'
    FROM held h CROSS JOIN LATERAL (
      SELECT seq, kind, line FROM journal
      WHERE line::jsonb ->> 'account' = h.account AND seq > h.seq
        AND kind IN ('order_accepted', 'order_replaced', 'order_modified', 'order_cancelled', 'order_expired', 'cancel_all', 'fill')
      ORDER BY seq) AS j" > "$work/orders"
  python3 -I -c '
import collections, json, sys
work, book, open_registration, paused = sys.argv[1], int(sys.argv[2]), sys.argv[3], int(sys.argv[4])
limits = dict(zip(("registrations", "emails", "faucet"), map(int, sys.argv[5:8])))
def rows(name):
    with open(f"{work}/{name}") as f:
        return [line.rstrip("\n").split("|", 3) for line in f if line.strip()]
counts = {kind: int(n) for kind, n in rows("counts")}
people = dict(rows("accounts"))
keys = {a: int(n) for a, n in rows("keys")}
locked = {r[0] for r in rows("locked")}
today = {a: (int(o), int(f)) for a, o, f in rows("today")}
faucet = {a: int(n) for a, n in rows("faucet")}
live = collections.defaultdict(dict)
for account, seq, kind, body in rows("orders"):
    mine, body = live[account], json.loads(body)
    order = int(body["order"]) if "order" in body else None
    if kind == "order_accepted":
        mine[int(seq)] = int(body["lots"])
    elif kind == "order_replaced":
        mine.pop(order, None)
        mine[int(seq)] = int(body["lots"])
    elif kind == "order_modified" and order in mine:
        mine[order] = int(body["lots"])
    elif kind == "fill" and order in mine:
        mine[order] -= int(body["lots"])
        if mine[order] <= 0:
            del mine[order]
    elif kind in ("order_cancelled", "order_expired"):
        mine.pop(order, None)
    elif kind == "cancel_all":
        for gone in body["cancelled"]:
            mine.pop(int(gone), None)
open_now = {a: len(orders) for a, orders in live.items() if orders}
total = sum(open_now.values())
share = lambda n: f"{100 * n / book:.1f}%"
def used(kind):
    n = counts.get(kind, 0)
    if kind == "registrations" and n >= paused // 2:
        return "paused until resume-sign-up"
    return f"{n} of {limits[kind]}"
print(f"open orders          {total} of {book} ({share(total)})")
print("sign-ups today       " + used("registrations") + ("" if open_registration == "true" else "   (sign-up is by invitation)"))
print("codes today          " + used("emails"))
print("faucet claims today  " + used("faucet"))
print(f"accounts             {len(people)}")
print()
line = "{:<32}  {:>5}  {:>6}  {:>6}  {:>5}  {:>6}  {:>4}  {}"
print(line.format("account", "open", "share", "orders", "fills", "faucet", "keys", "state"))
shut = {a for a, identity in people.items() if identity in locked}
shown = sorted(set(open_now) | set(today) | set(faucet) | shut, key=lambda a: (-open_now.get(a, 0), -today.get(a, (0, 0))[0], a))
for a in shown:
    orders, fills = today.get(a, (0, 0))
    state = "LOCKED" if a in shut else "open" if a in people else "no sign-in"
    print(line.format(a, open_now.get(a, 0), share(open_now.get(a, 0)), orders, fills, faucet.get(a, 0), keys.get(a, 0), state))
print()
print("orders and fills are since 00:00 UTC; faucet is every claim so far; open orders are as of now")
' "$work" "${book:-$book_open_max}" "$open_registration" "$paused_count" "$sign_ups_a_day" "$codes_a_day" "$faucet_claims_a_day"
}

find_person() {
  identity="$(read_only identity "SELECT identity FROM account WHERE account = decode('$account', 'hex')")"
  [ -z "$identity" ] || [[ "$identity" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || fail "the key store gave an identity id that is not a UUID"
}

set_state() {
  local got
  got="$(status_of "$(admin PATCH "/admin/identities/$identity" "[{\"op\":\"replace\",\"path\":\"/state\",\"value\":\"$1\"}]")")"
  case "$got" in
    200) return 0 ;;
    404) return 1 ;;
    *) fail "setting the identity $1 answered $got" ;;
  esac
}

revoke_key() { docker exec "$exchange" fbx-exchange key revoke "$1" >/dev/null; }

account_keys() { read_only identity "SELECT encode(id, 'hex') FROM api_key WHERE account = decode('$account', 'hex') AND state <> 'revoked'"; }

cancel_orders() {
  python3 -I -c '
import sys, time
sys.path.insert(0, sys.argv[1])
import fbx_request
base, key = sys.argv[2].rstrip("/"), sys.argv[3]
def ask(method, target):
    why = ""
    for attempt in range(5):
        if attempt:
            time.sleep(2)
        try:
            status, answer = fbx_request.signed(base, key, method, target)
        except (OSError, ValueError) as e:
            why = f"got no answer ({type(e).__name__})"
            continue
        if status == 200:
            return answer
        why = f"answered {status}"
    sys.exit(f"FAIL: {method} {target} {why}")
def left():
    return len(ask("GET", "/v1/orders/open")["orders"])
found = left()
end = time.monotonic() + 30
now = found
while now:
    if time.monotonic() > end:
        sys.exit(f"FAIL: {now} orders are still open")
    ask("DELETE", "/v1/orders")
    time.sleep(1)
    now = left()
print(found)
' "$deploy" "$1" "$2"
}

stop() {
  local api got ids id n=0 made cancelled left
  api="${FBX_API_URL:-$(sed -n 's/^FBX_PAGE_ORIGIN=//p' /opt/fbx/host.env 2>/dev/null || true)}"
  [ -n "$api" ] || fail "/opt/fbx/host.env has no FBX_PAGE_ORIGIN"
  find_person
  ids="$(account_keys)"
  if [ -z "$identity" ] && [ -z "$ids" ]; then fail "no account $account is known here"; fi
  unfinished="stop $account did not finish; run it again, every step is safe to repeat"
  if [ -z "$identity" ]; then
    echo "1 no sign-in belongs to this account"
  elif set_state inactive; then
    echo "1 sign-in locked: neither the password nor a new code opens it"
    got="$(status_of "$(admin DELETE "/admin/identities/$identity/sessions")")"
    case "$got" in 204 | 404) ;; *) fail "ending the sessions answered $got" ;; esac
    echo "2 sessions ended"
  else
    echo "1 the sign-in of this account no longer exists"
  fi
  for id in $ids; do revoke_key "$id"; n=$((n + 1)); done
  echo "3 keys revoked: $n"
  docker exec "$exchange" fbx-exchange key create --account "$account" --scope trade > "$work/key"
  made="$(json_get id < "$work/key")"
  [[ "$made" =~ ^[0-9a-f]{32}$ ]] || fail "the exchange gave no key to cancel the orders with"
  own_key="$made"
  cancelled="$(cancel_orders "$api" "$work/key")"
  revoke_key "$made"
  own_key=""
  echo "4 $cancelled open orders cancelled"
  left="$(account_keys | wc -w)"
  [ "$left" = 0 ] || fail "$left keys of the account are live"
  unfinished=""
  echo "stopped $account; undo with: pilot-ops.sh start $account"
}

start() {
  find_person
  [ -n "$identity" ] || fail "no account $account with a sign-in is known here"
  set_state active || fail "the sign-in of this account no longer exists"
  echo "sign-in open again for $account, with the same password and second factor"
  echo "its revoked keys stay revoked and its cancelled orders stay cancelled"
}

leaderboard_account() {
  local action="$1" known
  known="$(read_only journal "SELECT 1 FROM journal WHERE kind = 'account_opened' AND line::jsonb ->> 'account' = '$account' LIMIT 1")"
  [ "$known" = 1 ] || fail "no open account $account is known here"
  case "$action" in
    operator)
      psql_in identity -c "INSERT INTO leaderboard_profile (account, operator, operator_since)
        VALUES (decode('$account', 'hex'), true, clock_timestamp())
        ON CONFLICT (account) DO UPDATE SET operator = true, operator_since = excluded.operator_since
        WHERE NOT leaderboard_profile.operator"
      echo "marked $account as an operator on the leaderboard"
      ;;
    clear-link)
      psql_in identity -c "INSERT INTO competition_link_override (account) VALUES (decode('$account', 'hex')) ON CONFLICT DO NOTHING"
      echo "cleared the automatic leaderboard links for $account"
      ;;
    restore-link)
      psql_in identity -c "DELETE FROM competition_link_override WHERE account = decode('$account', 'hex')"
      echo "restored automatic leaderboard linking for $account"
      ;;
  esac
}

house_name() {
  local LC_ALL=C
  [[ "$1" =~ ^[a-z0-9-]{3,24}$ ]] || fail "house-account name must be 3 to 24 lower-case letters, digits or hyphens"
}

house_private_target() {
  local dir
  dir="$(cd -- "$(dirname -- "$1")" 2>/dev/null && pwd -P)" || fail "the $2 directory must exist and have mode 700"
  [ "$(stat -c %a -- "$dir")" = 700 ] || fail "the $2 directory must have mode 700"
  printf '%s/%s\n' "$dir" "$(basename -- "$1")"
}

house_key() {
  local name="$1" credentials="$2" key_out="$3" replace="$4" account origin
  [ -f "$credentials" ] && [ ! -L "$credentials" ] && [ "$(stat -c %a -- "$credentials")" = 600 ] ||
    fail "house-account $name: the credentials file must be a regular file with mode 600"
  account="$(python3 -I -c '
import json, re, sys
try:
    with open(sys.argv[1], encoding="utf-8") as f:
        row = json.load(f)
    if set(row) != {"account", "email", "password", "totp"} or any(not isinstance(v, str) or not v for v in row.values()):
        raise ValueError
    if not re.fullmatch("[0-9a-f]{32}", row["account"]) or row["email"] != "operator-" + sys.argv[2] + "-1@pilot.fbatchex.com":
        raise ValueError
except (OSError, AttributeError, TypeError, ValueError):
    sys.exit("FAIL: the credentials file is not the one house-account wrote for this name")
print(row["account"])
' "$credentials" "$name")"
  origin="$(to_host house-key-check "$name" "$account")" || fail "house-account $name: the host did not confirm an operator account"
  [[ "$origin" =~ ^https?://[^/[:space:]]+$ ]] || fail "house-account $name: the host did not give the public origin"
  { house_py_common; cat <<'PY'
import os
import stat

origin, credentials, key_path, replace = sys.argv[1:]
origin = origin.rstrip("/")
stage = "reading the credentials"
client = None
out = None
written = False
made = None
write = {}
failure = None


def keys():
    return request(client, "/v1/keys")[1]["keys"]


def revoke(key_id):
    request(client, f"/v1/keys/{key_id}", method="DELETE", headers=write, allowed=(200, 202))


try:
    with open(credentials, encoding="utf-8") as f:
        row = json.load(f)
    account, email, password, secret = row["account"], row["email"], row["password"], row["totp"]
    totp_key(secret)
    stage = "password sign-in"
    client = password_login()
    stage = "TOTP sign-in"
    status, session = request(client, "/auth/sessions/whoami", allowed=(200, 403))
    if status == 403:
        if not re.fullmatch(uuid, session["flow"]):
            raise Refused("Kratos did not give a step-up flow UUID")
        flow = request(client, f"/auth/self-service/login/flows?id={session['flow']}")[1]
        code, _ = totp(secret)
        submit(client, "login", flow, {"method": "totp", "totp_code": code}, allowed=(200, 422))
        status, session = request(client, "/auth/sessions/whoami", allowed=(200, 403))
    if status != 200 or session.get("authenticator_assurance_level") != "aal2":
        raise Refused("the session did not reach AAL2")
    stage = "opening the session"
    _, session = request(client, "/v1/session")
    if session.get("guest") is not False or session.get("account") != account or not re.fullmatch("[0-9a-f]{64}", session.get("csrf", "")):
        raise Refused("the exchange did not return the signed-in account and its CSRF token")
    write = {"Origin": origin, "X-CSRF-Token": session["csrf"]}
    stage = "reading the keys"
    held = [k for k in keys() if k["state"] != "revoked" and (k.get("scope") == "trade" or "trade" in k.get("permissions", []))]
    if held and replace == "no":
        raise Refused("the account already holds a trade key; nothing was made, run again with --replace-key to revoke it first")
    stage = "preparing the key file"
    out = os.fdopen(os.open(key_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600), "w", encoding="utf-8")
    if held:
        stage = "revoking the old key"
        for key in held:
            if not re.fullmatch("[0-9a-f]{32}", key["id"]):
                raise Refused("the exchange gave a key id of the wrong form")
            revoke(key["id"])
        for _ in range(20):
            gone = {k["id"] for k in keys() if k["state"] != "revoked"}
            if not gone.intersection(k["id"] for k in held):
                break
            time.sleep(0.5)
        else:
            raise Refused("the old key is not revoked yet; no new key was made")
    stage = "making the key"
    _, answer = request(client, "/v1/keys", {"scope": "trade", "ranges": []}, method="POST", headers=write)
    made = answer["id"]
    if not re.fullmatch("[0-9a-f]{32}", made) or not re.fullmatch("[0-9a-f]{64}", answer["secret"]):
        raise Refused("the exchange gave a key of the wrong form")
    stage = "writing the key file"
    json.dump({"account": "0" * 32, "id": made, "scope": "trade", "secret": answer["secret"]}, out)
    out.close()
    written = True
except Refused as error:
    failure = f"FAIL: house-account {stage}: {error}"
except Exception:
    failure = f"FAIL: house-account {stage} did not finish"
finally:
    if out is not None and not written:
        try:
            out.close()
            os.unlink(key_path)
        except OSError:
            pass
        if made is not None:
            try:
                revoke(made)
            except Exception:
                failure = f"FAIL: house-account {stage} did not finish; revoke key {made} on the page"
    if client is not None:
        try:
            token = request(client, "/auth/self-service/logout/browser")[1]["logout_token"]
            request(client, "/auth/self-service/logout?token=" + urllib.parse.quote(token), allowed=(200, 204))
        except Exception:
            failure = failure or "FAIL: house-account the key was saved but the session could not be signed out"
if failure:
    sys.exit(failure)
print("house-account: one trade key saved")
PY
  } | python3 -I - "$origin" "$credentials" "$key_out" "$replace"
}

house_account() {
  local name out="" resume=no apply=no unmark=no key=no key_out="" credentials="" replace=no account staged
  if [ "$#" = 1 ] && [ "$1" = --list ]; then to_host house-list; return; fi
  [ "$#" -gt 0 ] || fail "$house_usage"
  name="$1"
  house_name "$name"
  shift
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --out) [ -z "$out" ] && [ "$#" -ge 2 ] && [ -n "$2" ] || fail "$house_usage"; out="$2"; shift ;;
      --resume) [ "$resume" = no ] || fail "$house_usage"; resume=yes ;;
      --apply) [ "$apply" = no ] || fail "$house_usage"; apply=yes ;;
      --unmark) [ "$unmark" = no ] || fail "$house_usage"; unmark=yes ;;
      --key) [ "$key" = no ] || fail "$house_usage"; key=yes ;;
      --key-out) [ -z "$key_out" ] && [ "$#" -ge 2 ] && [ -n "$2" ] || fail "$house_usage"; key_out="$2"; shift ;;
      --credentials) [ -z "$credentials" ] && [ "$#" -ge 2 ] && [ -n "$2" ] || fail "$house_usage"; credentials="$2"; shift ;;
      --replace-key) [ "$replace" = no ] || fail "$house_usage"; replace=yes ;;
      *) fail "$house_usage" ;;
    esac
    shift
  done
  if [ "$key" = no ]; then
    [ -z "$key_out" ] && [ -z "$credentials" ] && [ "$replace" = no ] || fail "$house_usage"
  else
    [ "$unmark" = no ] && [ -n "$key_out" ] && [[ "$key_out" != */ ]] || fail "$house_usage"
    if [ -n "$out" ]; then
      [ -z "$credentials" ] || fail "$house_usage"
    else
      [ -n "$credentials" ] && [ "$resume" = no ] || fail "$house_usage"
    fi
  fi
  if [ "$unmark" = yes ]; then
    [ -z "$out" ] && [ "$resume" = no ] || fail "$house_usage"
    if [ "$apply" = yes ]; then
      to_host house-unmark "$name"
    else
      echo "dry run $name: find its identity and account, then unmark it in a checked transaction"
    fi
    return
  fi
  ops_source="$(realpath -- "$ops_source")"
  FBX_PILOT_CONFIG="$(realpath -m -- "${FBX_PILOT_CONFIG:-$HOME/.config/fbx}")"
  if [ "$key" = yes ]; then
    key_out="$(house_private_target "$key_out" "key output")"
    [ ! -e "$key_out" ] && [ ! -L "$key_out" ] || fail "the key output already exists"
    if [ -n "$credentials" ]; then
      credentials="$(realpath -m -- "$credentials")"
      [ -f "$credentials" ] && [ ! -L "$credentials" ] && [ "$(stat -c %a -- "$credentials")" = 600 ] ||
        fail "house-account $name: the credentials file must be a regular file with mode 600"
    else
      credentials="$(realpath -m -- "$out")"
    fi
  fi
  if [ -n "$out" ]; then
    [[ "$out" != */ ]] || fail "$house_usage"
    cd -- "$(dirname -- "$out")" 2>/dev/null || fail "the credential directory must exist and have mode 700"
    [ "$(stat -c %a .)" = 700 ] || fail "the credential directory must have mode 700"
    out="./$(basename -- "$out")"
    [ ! -e "$out" ] && [ ! -L "$out" ] || fail "the credential output already exists"
  elif [ "$key" = no ]; then
    fail "$house_usage"
  fi
  if [ "$apply" = no ]; then
    if [ -n "$out" ]; then
      echo "dry run $name: look up the operator identity"
      if [ "$resume" = yes ]; then
        echo "dry run $name: sign up if absent or reset the password of the existing identity"
      else
        echo "dry run $name: refuse an existing identity, otherwise invite as needed and sign up"
      fi
      echo "dry run $name: verify through Kratos admin, enrol or reuse TOTP, and open the exchange account"
      echo "dry run $name: write credentials to the requested mode-600 file"
      echo "dry run $name: mark the account in a checked transaction"
    fi
    if [ "$key" = yes ]; then
      echo "dry run $name: confirm on the host that the account is a marked operator account"
      echo "dry run $name: sign in with the stored password and TOTP to aal2, and list the keys"
      if [ "$replace" = yes ]; then
        echo "dry run $name: revoke any existing trade key through the public route, then make one"
      else
        echo "dry run $name: refuse if the account already holds a trade key"
      fi
      echo "dry run $name: make one trade key through POST /v1/keys, write it to a new mode-600 file, and sign out"
    fi
    return
  fi
  if [ -n "$out" ]; then
    staged="$(mktemp .house-account.XXXXXX)"
    trap 'rm -f -- "$staged"' EXIT
    to_host house-create "$name" "$resume" > "$staged" || fail "house-account $name: credentials were not received"
    account="$(python3 -I -c '
import json, re, sys
try:
    row = json.load(sys.stdin)
    if set(row) != {"account", "email", "password", "totp"} or any(not isinstance(v, str) or not v for v in row.values()):
        raise ValueError
    if not re.fullmatch("[0-9a-f]{32}", row["account"]):
        raise ValueError
except (AttributeError, TypeError, ValueError):
    sys.exit("FAIL: invalid credential output from the host")
print(row["account"])
' < "$staged")"
    ln -T -- "$staged" "$out" 2>/dev/null || fail "could not publish the credential file without overwriting"
    rm -- "$staged"
    trap - EXIT
    echo "house-account $name: credentials saved"
    to_host house-mark "$name" "$account"
  fi
  if [ "$key" = yes ]; then house_key "$name" "$credentials" "$key_out" "$replace"; fi
}

house_identity() {
  local LC_ALL=C
  house_name "$1"
  address="operator-$1-1@pilot.fbatchex.com"
  [[ "$address" =~ $operator_address ]] || fail "house-account $1: refused operator address"
  identity="$(identity_ids "$address")"
  [ -z "$identity" ] || [[ "$identity" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] ||
    fail "house-account $1: expected one Kratos identity UUID"
}

house_py_common() {
  cat <<'PY'
import base64
import datetime
import hmac
import http.cookiejar
import json
import re
import secrets
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

uuid = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"


class Refused(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def browser():
    return urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()), NoRedirect())


def request(client, path, body=None, *, allowed=(200,), method=None, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(origin + path, data=data, method=method,
                                 headers={"Accept": "application/json", "Content-Type": "application/json", **(headers or {})})
    try:
        response = client.open(req, timeout=30)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        if response.status not in allowed:
            raise Refused(f"public endpoint answered {response.status}")
        raw = response.read()
    return response.status, json.loads(raw) if raw else {}


def start(client, kind):
    return request(client, f"/auth/self-service/{kind}/browser")[1]


def submit(client, kind, flow, body, *, allowed=(200,)):
    if not re.fullmatch(uuid, flow["id"]):
        raise Refused("public flow did not give a UUID")
    attrs = (node["attributes"] for node in flow["ui"]["nodes"])
    csrf = next(a["value"] for a in attrs if a.get("name") == "csrf_token")
    return request(client, f"/auth/self-service/{kind}?flow={flow['id']}", dict(body, csrf_token=csrf), allowed=allowed)[1]



def password_login():
    client = browser()
    submit(client, "login", start(client, "login"), {"method": "password", "identifier": email, "password": password},
           allowed=(200, 422))
    return client


def totp_key(secret):
    if not re.fullmatch(r"[A-Z2-7]+", secret):
        raise Refused("Kratos gave an invalid TOTP secret")
    return base64.b32decode(secret + "=" * (-len(secret) % 8))


def totp(secret, after=0):
    while True:
        now = time.time()
        step = int(now) // 30
        if step > after and now % 30 <= 20:
            digest = hmac.digest(totp_key(secret), step.to_bytes(8, "big"), "sha1")
            offset = digest[-1] & 15
            number = int.from_bytes(digest[offset:offset + 4], "big") & 0x7fffffff
            return f"{number % 1000000:06d}", step
        time.sleep(0.5)
PY
}

house_create() {
  local name="$1" resume="$2" origin address identity
  [ "$resume" = yes ] || [ "$resume" = no ] || fail "$house_usage"
  origin="${FBX_API_URL:-$(sed -n 's/^FBX_PAGE_ORIGIN=//p' "$host_env")}"
  [ -n "$origin" ] || fail "the host does not name the public origin"
  exec 9< "$invites_dir"
  flock -x 9
  house_identity "$name"
  if [ -n "$identity" ] && [ "$resume" = no ]; then
    fail "house-account $name: identity exists, use --resume"
  fi
  if [ -z "$identity" ] && [ "$(exchange_setting FBX_OPEN_REGISTRATION)" != true ]; then
    [ -f "$invites_dir/invites" ] || fail "the host invite list is missing"
    if grep -qxF "$address" "$invites_dir/invites"; then
      :
    else
      [ "$?" = 1 ] || fail "the host invite list could not be read"
      { cat "$invites_dir/invites"; printf '%s\n' "$address"; } > "$work/invites"
      replace_invites < "$work/invites"
    fi
  fi
  { house_py_common; cat <<'PY'
origin, email, identity, admin_script = sys.argv[1:]
origin = origin.rstrip("/")
password = secrets.token_urlsafe(24)
stage = "public sign-up"


def admin(method, path, body=None, *, status="200"):
    r = subprocess.run(
        ["bash", "-euo", "pipefail", "-c", '. "$1"; admin "$2" "$3" "$(cat)"', "house-account", admin_script, method, path],
        input=json.dumps(body) if body is not None else "", capture_output=True, text=True, check=True,
    )
    code, _, answer = r.stdout.partition("\n")
    if code != status:
        raise Refused(f"Kratos admin answered {code if re.fullmatch('[0-9]{3}', code) else 'without a status'}")
    return json.loads(answer) if status != "204" else None


def operator_address(row):
    if row["id"] != identity or row["traits"]["email"] != email or row["state"] != "active":
        raise Refused("the active identity does not match the operator address")
    addresses = [(i, a) for i, a in enumerate(row["verifiable_addresses"]) if a["value"] == email and a["via"] == "email"]
    if len(addresses) != 1:
        raise Refused("expected one matching verifiable address")
    return addresses[0]


def verify_and_resume(path, resume):
    row = admin("GET", path + ("?include_credential=totp" if resume else ""))
    index, address = operator_address(row)
    credential = (row.get("credentials") or {}).get("totp")
    secret = None
    if credential:
        url = urllib.parse.urlparse(credential["config"]["totp_url"])
        if (url.scheme, url.netloc) != ("otpauth", "totp"):
            raise Refused("Kratos did not return a TOTP URI")
        secret, = urllib.parse.parse_qs(url.query)["secret"]
        totp_key(secret)
    if resume:
        keys = ("schema_id", "state", "traits", "metadata_admin", "metadata_public", "external_id")
        update = {key: row[key] for key in keys if key in row}
        update["credentials"] = {"password": {"config": {"password": password}}}
        row = admin("PUT", path, update)
        admin("DELETE", path + "/sessions", status="204")
        index, address = operator_address(row)
    if address["verified"] is not True:
        prefix = f"/verifiable_addresses/{index}"
        _, address = operator_address(admin("PATCH", path, [
            {"op": "replace", "path": f"{prefix}/verified", "value": True},
            {"op": "replace", "path": f"{prefix}/status", "value": "completed"},
            {"op": "add", "path": f"{prefix}/verified_at", "value": datetime.datetime.now(datetime.timezone.utc).isoformat()},
        ]))
        if address["verified"] is not True or address["status"] != "completed" or not address.get("verified_at"):
            raise Refused("Kratos did not verify the operator address")
    return secret



try:
    resume = bool(identity)
    if not resume:
        client = browser()
        registered = submit(client, "registration", start(client, "registration"),
                            {"method": "password", "traits": {"email": email}, "password": password})
        identity = registered["identity"]["id"]
    stage = "admin verification"
    if not re.fullmatch(uuid, identity):
        raise Refused("Kratos did not give an identity UUID")
    secret = verify_and_resume(f"/admin/identities/{identity}", resume)
    stage = "TOTP enrolment"
    step = 0
    if secret is None:
        client = password_login()
        flow = start(client, "settings")
        secret = next(n["attributes"]["text"]["text"] for n in flow["ui"]["nodes"] if n["attributes"].get("id") == "totp_secret_key")
        code, step = totp(secret)
        submit(client, "settings", flow, {"method": "totp", "totp_code": code})
    stage = "TOTP sign-in"
    client = password_login()
    status, session = request(client, "/auth/sessions/whoami", allowed=(200, 403))
    if status == 403:
        if not re.fullmatch(uuid, session["flow"]):
            raise Refused("Kratos did not give a step-up flow UUID")
        flow = request(client, f"/auth/self-service/login/flows?id={session['flow']}")[1]
        code, _ = totp(secret, step)
        submit(client, "login", flow, {"method": "totp", "totp_code": code}, allowed=(200, 422))
        _, session = request(client, "/auth/sessions/whoami")
    if session.get("authenticator_assurance_level") != "aal2":
        raise Refused("the session did not reach AAL2")
    stage = "opening the exchange account"
    _, session = request(client, "/v1/session")
    account = session["account"]
    if session.get("guest") is not False or not re.fullmatch(r"[0-9a-f]{32}", account):
        raise Refused("the exchange did not return a signed-in account id")
    print(json.dumps({"account": account, "email": email, "password": password, "totp": secret}))
except Refused as error:
    sys.exit(f"FAIL: house-account {stage}: {error}")
except Exception:
    sys.exit(f"FAIL: house-account {stage} did not finish")
PY
  } | python3 -I - "$origin" "$address" "$identity" "$deploy/pilot-kratos-admin.sh"
}

house_mark() {
  local name="$1" action="$2" expected="${3-}" address identity claims
  [ "$action" = unmark ] || [[ "$expected" =~ ^[0-9a-f]{32}$ ]] || fail "house-account $name: invalid account id"
  house_identity "$name"
  [ -n "$identity" ] || fail "house-account $name: identity is missing"
  claims="$(read_only journal "
    SELECT coalesce(jsonb_object_agg(account, opened_at), '{}'::jsonb)
    FROM (
      SELECT line::jsonb ->> 'account' AS account,
        min((line::jsonb ->> 'time')::timestamptz) FILTER (WHERE kind = 'account_opened') AS opened_at
      FROM journal WHERE kind IN ('account_opened', 'faucet_credit')
        AND line::jsonb ->> 'account' ~ '^[0-9a-f]{32}$'
      GROUP BY 1 HAVING bool_or(kind = 'faucet_credit')
    ) claimed")"
  psql_in identity <<SQL
BEGIN;
SET LOCAL statement_timeout = '60s';
LOCK TABLE leaderboard_profile IN SHARE ROW EXCLUSIVE MODE;
DO \$house\$
DECLARE
    target bytea;
    claims jsonb := \$claims\$$claims\$claims\$;
    marked_at timestamptz;
    bot_before bytea;
    bot_after bytea;
    changed bigint;
    before_count bigint;
    after_count bigint;
BEGIN
    SELECT account INTO target FROM account
        WHERE identity = '$identity' AND state = 'open'
        AND ('$action' = 'unmark' OR encode(account, 'hex') = '$expected')
        FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'house-account $name: changed 0 rows (open account is missing or differs)';
    END IF;
    marked_at := clock_timestamp();
    WITH candidates AS (
        SELECT a.account, coalesce(p.operator, false) AS operator,
            CASE WHEN p.operator THEN coalesce(p.operator_since,
                     (claims ->> encode(a.account, 'hex'))::timestamptz, p.named_at, '-infinity')
                 ELSE marked_at END AS since
        FROM (SELECT account FROM leaderboard_profile WHERE operator UNION SELECT target) a
        LEFT JOIN leaderboard_profile p ON p.account = a.account
        WHERE NOT coalesce(p.hidden, false) AND claims ? encode(a.account, 'hex')
          AND NOT EXISTS (
              SELECT 1 FROM guest_account g WHERE g.account = a.account AND g.state <> 'upgraded'
          )
    )
    SELECT (SELECT account FROM candidates WHERE operator ORDER BY since, account LIMIT 1),
           (SELECT account FROM candidates WHERE operator OR account = target ORDER BY since, account LIMIT 1)
    INTO bot_before, bot_after;
    SELECT count(*) INTO before_count FROM leaderboard_profile WHERE operator;
    IF '$action' = 'mark' THEN
        IF bot_before IS NOT NULL AND bot_before IS DISTINCT FROM bot_after THEN
            RAISE EXCEPTION 'house-account $name: marking would change the challenge bot';
        END IF;
        INSERT INTO leaderboard_profile (account, operator, operator_since) VALUES (target, true, marked_at)
            ON CONFLICT (account) DO UPDATE SET operator = true, operator_since = excluded.operator_since
            WHERE NOT leaderboard_profile.operator;
    ELSE
        IF target = bot_before THEN
            RAISE EXCEPTION 'house-account $name: cannot unmark the challenge bot';
        END IF;
        UPDATE leaderboard_profile SET operator = false, operator_since = NULL WHERE account = target AND operator;
    END IF;
    GET DIAGNOSTICS changed = ROW_COUNT;
    IF changed <> 1 THEN
        RAISE EXCEPTION 'house-account $name: changed % rows, expected 1', changed;
    END IF;
    SELECT count(*) INTO after_count FROM leaderboard_profile WHERE operator;
    RAISE NOTICE 'house-account $name: operators before %, after %', before_count, after_count;
END;
\$house\$;
COMMIT;
SQL
}

house_key_check() {
  local name="$1" account="$2" origin address identity marked
  [[ "$account" =~ ^[0-9a-f]{32}$ ]] || fail "house-account $name: invalid account id"
  house_identity "$name"
  [ -n "$identity" ] || fail "house-account $name: identity is missing"
  marked="$(read_only identity "SELECT EXISTS (SELECT 1 FROM leaderboard_profile p JOIN account a ON a.account = p.account
    WHERE a.identity = '$identity' AND a.state = 'open' AND p.operator AND encode(p.account, 'hex') = '$account')")"
  [ "$marked" = t ] || fail "house-account $name: not a marked operator account"
  origin="${FBX_API_URL:-$(sed -n 's/^FBX_PAGE_ORIGIN=//p' "$host_env")}"
  [ -n "$origin" ] || fail "the host does not name the public origin"
  printf '%s\n' "$origin"
}

house_list() {
  local id person accounts="" people=""
  read_only identity "SELECT encode(p.account, 'hex'), a.identity, p.name FROM leaderboard_profile p
    LEFT JOIN account a ON a.account = p.account WHERE p.operator ORDER BY p.account" > "$work/operators"
  echo 'account suffix|name|created (UTC)'
  [ -s "$work/operators" ] || return 0
  while IFS='|' read -r id person _; do
    [[ "$id" =~ ^[0-9a-f]{32}$ ]] || fail "invalid account id in operator rows"
    accounts="${accounts:+$accounts,}'$id'"
    if [ -n "$person" ]; then
      [[ "$person" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || fail "invalid identity UUID in operator rows"
      people="${people:+$people,}'$person'"
    fi
  done < "$work/operators"
  : > "$work/names"
  if [ -n "$people" ]; then
    read_only kratos "SELECT id, substring(traits ->> 'email' from '$operator_address')
      FROM identities WHERE id IN ($people)" > "$work/names"
  fi
  read_only journal "SELECT line::jsonb ->> 'account', min(to_char(((line::jsonb ->> 'time')::timestamptz AT TIME ZONE 'UTC'), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'))
    FROM journal WHERE kind = 'account_opened' AND line::jsonb ->> 'account' IN ($accounts) GROUP BY 1" > "$work/created"
  python3 -I -c '
import pathlib, sys
work = pathlib.Path(sys.argv[1])
names = dict(row.split("|") for row in (work / "names").read_text().splitlines())
created = dict(row.split("|") for row in (work / "created").read_text().splitlines())
for row in (work / "operators").read_text().splitlines():
    account, identity, profile = row.split("|")
    name = names.get(identity, "").removeprefix("operator-").removesuffix("-1@pilot.fbatchex.com")
    label = name or profile or "-"
    opened = created.get(account, "-")
    print(f"{account[-8:]}|{label}|{opened}")
' "$work"
}

pause_sign_up() {
  psql_in identity <<SQL
BEGIN;
LOCK TABLE daily_count IN SHARE ROW EXCLUSIVE MODE;
INSERT INTO daily_count (day, kind, n)
  SELECT $today, 'registrations_before_pause', coalesce((SELECT n FROM daily_count WHERE day = $today AND kind = 'registrations'), 0)
  WHERE NOT EXISTS (SELECT 1 FROM daily_count WHERE kind = 'registrations' AND day >= $today AND n >= $paused_count / 2)
  ON CONFLICT (day, kind) DO UPDATE SET n = EXCLUDED.n;
INSERT INTO daily_count (day, kind, n)
  SELECT $today + d, 'registrations', $paused_count FROM generate_series(0, $paused_days) AS d
  ON CONFLICT (day, kind) DO UPDATE SET n = EXCLUDED.n;
COMMIT;
SQL
  echo "sign-up is paused until resume-sign-up; it does not end at midnight, and the exchange did not restart"
  echo "people with an account are not affected; a new sign-up is told: sign-up is paused for today; try again tomorrow"
  echo "resume before a rollout: its sign-up checks (U7, U9) fail while sign-up is paused"
  [ "$(exchange_setting FBX_OPEN_REGISTRATION)" = true ] || echo "NOTE: sign-up is by invitation on this host, and invited people are not stopped by this pause"
}

resume_sign_up() {
  local was
  was="$(read_only identity "SELECT count(*) FROM daily_count WHERE kind = 'registrations' AND day >= $today AND n >= $paused_count / 2")"
  if [ "$was" = 0 ]; then echo "sign-up is not paused; nothing changed"; return 0; fi
  psql_in identity <<SQL
BEGIN;
LOCK TABLE daily_count IN SHARE ROW EXCLUSIVE MODE;
UPDATE daily_count SET n = greatest(0, n - $paused_count + coalesce((SELECT b.n FROM daily_count b WHERE b.day = $today AND b.kind = 'registrations_before_pause'), 0))
  WHERE kind = 'registrations' AND day = $today AND n >= $paused_count / 2;
DELETE FROM daily_count WHERE kind = 'registrations_before_pause' OR (kind = 'registrations' AND day <> $today AND n >= $paused_count / 2);
COMMIT;
SQL
  echo "sign-up is open again; used today: $(read_only identity "SELECT coalesce((SELECT n FROM daily_count WHERE day = $today AND kind = 'registrations'), 0)") of $sign_ups_a_day"
}

funnel_rows() {
  local since="$1" until="$2"
  read_only kratos "SELECT id, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM identities WHERE created_at >= $since AND created_at < $until ORDER BY created_at" > "$work/started"
  read_only kratos "SELECT identity_id, to_char((min(verified_at) AT TIME ZONE 'UTC'), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM identity_verifiable_addresses WHERE verified AND verified_at >= $since AND verified_at < $until GROUP BY identity_id" > "$work/verified"
  read_only kratos "SELECT ic.identity_id, to_char((min(ic.created_at) AT TIME ZONE 'UTC'), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM identity_credentials ic JOIN identity_credential_types t ON t.id = ic.identity_credential_type_id WHERE t.name = 'totp' AND ic.created_at >= $since AND ic.created_at < $until GROUP BY ic.identity_id" > "$work/totp"
  read_only identity "SELECT encode(account, 'hex'), identity FROM account" > "$work/accounts"
  read_only journal "SELECT kind, line::jsonb ->> 'account', to_char(((line::jsonb ->> 'time')::timestamptz AT TIME ZONE 'UTC'), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM journal WHERE kind IN ('account_opened', 'faucet_credit', 'order_accepted', 'fill') AND (line::jsonb ->> 'time')::timestamptz >= $since AND (line::jsonb ->> 'time')::timestamptz < $until" > "$work/journal"
}

funnel() {
  local hours="$1"
  funnel_rows "now() - interval '$hours hours'" "'infinity'::timestamptz"
  python3 -I -c '
import collections, datetime, statistics, sys
work, hours = sys.argv[1], int(sys.argv[2])
def rows(name):
    with open(f"{work}/{name}") as f:
        return [line.rstrip("\n").split("|") for line in f if line.strip()]
def when(text):
    return datetime.datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=datetime.timezone.utc)
started = {r[0]: when(r[1]) for r in rows("started")}
verified = {r[0]: when(r[1]) for r in rows("verified")}
totp = {r[0]: when(r[1]) for r in rows("totp")}
account_of = {identity: account for account, identity in rows("accounts") if account and identity}
stages = {}
kinds = {"account_opened": 3, "faucet_credit": 4, "order_accepted": 5, "fill": 6}
for kind, account, time in rows("journal"):
    idx = kinds.get(kind)
    if idx is None or not account or not time:
        continue
    t = when(time)
    mine = stages.setdefault(account, {})
    if idx not in mine or t < mine[idx]:
        mine[idx] = t
labels = ["sign-up", "email code", "authenticator", "account", "test money", "first order", "first fill"]
columns = ["sign-up", "email", "totp", "open", "faucet", "order", "fill"]
people = []
for identity, first in sorted(started.items(), key=lambda kv: kv[1]):
    acct = account_of.get(identity)
    events = stages.get(acct, {}) if acct else {}
    people.append([first, verified.get(identity), totp.get(identity), events.get(3), events.get(4), events.get(5), events.get(6)])
def counts(group):
    return [sum(1 for t in group if t[i] is not None) for i in range(7)]
print(f"Sign-up to fill, last {hours} h (UTC), by the hour sign-up started")
print("{:<16} {:>8} {:>6} {:>5} {:>5} {:>7} {:>6} {:>5}".format("hour", *columns))
byhour = collections.defaultdict(list)
for times in people:
    byhour[times[0].strftime("%Y-%m-%dT%H")].append(times)
for hour in sorted(byhour):
    print("{:<16} {:>8} {:>6} {:>5} {:>5} {:>7} {:>6} {:>5}".format(hour + "Z", *counts(byhour[hour])))
print("{:<16} {:>8} {:>6} {:>5} {:>5} {:>7} {:>6} {:>5}".format("total", *counts(people)))
print()
print("where people stop:")
stops = collections.Counter()
for times in people:
    reached = [i for i, t in enumerate(times) if t is not None]
    if max(reached) < 6:
        stops[labels[max(reached)]] += 1
for i in range(6):
    print(f"  after {labels[i]} {stops.get(labels[i], 0)}")
print()
print("median time between steps:")
for i in range(6):
    deltas = [(t[i + 1] - t[i]).total_seconds() for t in people if t[i] is not None and t[i + 1] is not None and t[i + 1] >= t[i]]
    if deltas:
        print(f"  {labels[i]} -> {labels[i + 1]} {statistics.median(deltas):.1f} s")
    else:
        print(f"  {labels[i]} -> {labels[i + 1]} none")
' "$work" "$hours"
}

agents() {
  local hours="$1" now end start
  local -a options=()
  [ -f "$deploy/pilot-visitors.py" ] || fail "$deploy/pilot-visitors.py is missing"
  now="$(date +%s)"
  end=$(((now / 3600 + 1) * 3600))
  start=$((end - hours * 3600))
  [ -z "${FBX_VISITOR_DATABASE:-}" ] || options=(--database "$FBX_VISITOR_DATABASE")
  read_only identity "SELECT encode(g.account, 'hex'), g.state, EXISTS (SELECT 1 FROM api_key k WHERE k.account = g.account), coalesce(g.upgrade_identity, ''), a.identity FROM guest_account g JOIN account a ON a.account = g.account" > "$work/guests"
  read_only identity "SELECT encode(account, 'hex') FROM leaderboard_profile WHERE operator" > "$work/operators"
  read_only identity "SELECT identity, network::text FROM competition_network" > "$work/networks"
  read_only kratos "SELECT DISTINCT identity_id FROM identity_verifiable_addresses WHERE value ~ '$smoke_address'" > "$work/smoke"
  read_only journal "SELECT kind, line::jsonb ->> 'account', to_char(((line::jsonb ->> 'time')::timestamptz AT TIME ZONE 'UTC'), 'YYYY-MM-DD'), count(*) FROM journal WHERE kind IN ('account_opened', 'order_accepted', 'fill') AND (line::jsonb ->> 'time')::timestamptz >= now() - interval '$hours hours' GROUP BY 1, 2, 3" > "$work/agents-journal"
  docker logs --since "${hours}h" --timestamps "$exchange" > "$work/exchange" 2>&1
  python3 -I "$deploy/pilot-visitors.py" machine "$start" "$end" "${options[@]}" > "$work/machine"
  python3 -I -c '
import collections, ipaddress, json, re, sys
work, hours, ours_file = sys.argv[1:4]
def rows(name, parts):
    with open(f"{work}/{name}") as f:
        return [line.rstrip("\n").split("|", parts - 1) for line in f if line.strip()]
nets = [ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8", "169.254.0.0/16", "fc00::/7", "::1/128")]
try:
    with open(ours_file) as f:
        nets += [ipaddress.ip_network(line.strip()) for line in f if line.strip() and not line.startswith("#")]
except FileNotFoundError:
    pass
def ours_net(text):
    x = ipaddress.ip_network(text, strict=False)
    return any(x.version == n.version and x.subnet_of(n) for n in nets)
guests = {a: (state, key == "t", up, identity) for a, state, key, up, identity in rows("guests", 5)}
operators = {r[0] for r in rows("operators", 1)}
smoke = {r[0] for r in rows("smoke", 1)}
seen = collections.defaultdict(list)
for identity, network in rows("networks", 2):
    seen[identity].append(network)
opened, days, orders, fills = {}, collections.defaultdict(set), set(), set()
for kind, account, day, n in rows("agents-journal", 4):
    if account not in guests:
        continue
    days[account].add(day)
    if kind == "account_opened":
        opened[account] = min(day, opened.get(account, day))
    elif kind == "order_accepted":
        orders.add(account)
    elif kind == "fill":
        fills.add(account)
def is_ours(account):
    state, key, up, identity = guests[account]
    nets_seen = seen.get(identity, [])
    return account in operators or up in smoke and up != "" or (bool(nets_seen) and all(ours_net(x) for x in nets_seen))
table = {"outside": collections.defaultdict(lambda: [0] * 6), "ours": collections.defaultdict(lambda: [0] * 6)}
for account, day in opened.items():
    state, key, up, identity = guests[account]
    row = table["ours" if is_ours(account) else "outside"][day]
    flags = [key, not key, account in orders, account in fills, len(days[account]) >= 2, state == "upgraded"]
    for i, flag in enumerate(flags):
        row[i] += bool(flag)
print(f"Agent funnel, last {hours} h (UTC), by the UTC day the guest was created")
print("ours = an operator-marked account, an account upgraded with a release-smoke address, or one whose every network is private, loopback or listed in the ours-networks file; outside = all others")
print("API = the guest holds an API key; browser = it holds none (guests made by POST /v1/guest/browser)")
for group in ("outside", "ours"):
    print()
    print(f"{group}:")
    print("{:<12} {:>5} {:>8} {:>8} {:>7} {:>7} {:>9}".format("day", "API", "browser", "ordered", "filled", "2+ days", "upgraded"))
    for day in sorted(table[group]):
        print("{:<12} {:>5} {:>8} {:>8} {:>7} {:>7} {:>9}".format(day, *table[group][day]))
    print("{:<12} {:>5} {:>8} {:>8} {:>7} {:>7} {:>9}".format("total", *[sum(r[i] for r in table[group].values()) for i in range(6)]))
print()
print("refused guest creations by day, route kind, status and code (the exchange log keeps no address: ours versus outside not recorded):")
refused = collections.Counter()
for line in open(f"{work}/exchange", errors="replace"):
    stamp, _, text = line.partition(" ")
    if not re.match(r"^\d{4}-\d{2}-\d{2}T", stamp):
        continue
    try:
        j = json.loads(text)
    except ValueError:
        continue
    if not isinstance(j, dict) or j.get("kind") != "answer" or j.get("method") != "POST" or j.get("route") not in ("/v1/guest", "/v1/guest/browser"):
        continue
    status, code = j.get("status"), j.get("code")
    if isinstance(status, int) and status >= 400:
        refused[(stamp[:10], "API" if j["route"] == "/v1/guest" else "browser", status, code if isinstance(code, str) and code else "-")] += 1
for (day, kind, status, code), n in sorted(refused.items()):
    print(f"  {day} {kind} {status} {code} {n}")
if not refused:
    print("  none")
print()
print("creations refused by the daily exchange quota, by day, route kind and quota (from the guest_cap log lines):")
capped = collections.Counter()
for line in open(f"{work}/exchange", errors="replace"):
    stamp, _, text = line.partition(" ")
    if not re.match(r"^\d{4}-\d{2}-\d{2}T", stamp):
        continue
    try:
        j = json.loads(text)
    except ValueError:
        continue
    if isinstance(j, dict) and j.get("kind") == "guest_cap" and j.get("cap") in ("api_day", "day"):
        capped[(stamp[:10], "API" if j.get("route") == "/v1/guest" else "browser", j["cap"])] += 1
for (day, kind, cap), n in sorted(capped.items()):
    print(f"  {day} {kind} {cap} {n}")
if not capped:
    print("  none")
print()
print("machine-readable files fetched by outside clients, by day, file and client family (visitor counter, counted from the day it learned these files):")
fetched, excluded, split = [], 0, ""
for row in rows("machine", 4):
    if row[0] == "split":
        split = row[1]
        continue
    day, path, family, n = row
    if family == "(ours)":
        excluded += int(n)
    else:
        fetched.append((day, path, family, int(n)))
for day, path, family, n in sorted(fetched):
    print(f"  {day} {path} {family} {n}")
if not fetched:
    print("  none")
print(f"  ours excluded {excluded}")
if split:
    import datetime
    print("  ours split counted from {:%Y-%m-%d %H:%M} UTC (the ours-networks file, private and loopback addresses); earlier hours treated only private and loopback addresses as ours".format(datetime.datetime.fromtimestamp(int(split), datetime.timezone.utc)))
else:
    print("  ours split: no counted hour has applied the ours-networks file yet; only private and loopback addresses are ours")
print()
print("distinct API keys used per day by client family: not recorded (the exchange keeps no last-use day per key and no user agent)")
print("guest creations by client family: not recorded (the answer line keeps no user agent)")
' "$work" "$hours" "${FBX_OURS_NETWORKS:-/opt/fbx/ours-networks}"
}

visitors() {
  local hours="$1" day="${2-}" start end now
  local -a options=()
  if [ -n "$day" ]; then
    start="$(date -u -d "$day" +%s)"
    end=$((start + 86400))
    options=(--day "$day")
  else
    now="$(date +%s)"
    end=$(((now / 3600 + 1) * 3600))
    start=$((end - hours * 3600))
  fi
  funnel_rows "to_timestamp($start)" "to_timestamp($end)"
  read_only identity "SELECT (received_at AT TIME ZONE 'UTC')::date, message, view, count(*)
    FROM page_error WHERE received_at >= to_timestamp($start) AND received_at < to_timestamp($end)
    AND identity IS NULL AND status IS NULL AND code = 'visitor_event'
    AND message IN ('sign_up_opened', 'sign_up_left', 'first_order_placed')
    GROUP BY 1, 2, 3" > "$work/visitor-events"
  python3 -I "$deploy/pilot-visitors.py" report "$start" "$end" "$work" "${options[@]}"
}

front_fives() {
  if [ -f /opt/fbx/caddy/config/front-access.log ] && [ -f "$deploy/pilot-visitors.py" ]; then
    python3 -I "$deploy/pilot-visitors.py" front-fives "$1"
  fi
}

errors() {
  local hours="$1" retained
  docker logs --since "${hours}h" "$exchange" > "$work/exchange" 2>&1
  retained="$(front_fives "$hours")"
  if [ -z "$retained" ]; then docker logs --since "${hours}h" "$(container front)" > "$work/front" 2>&1; fi
  read_only identity "SELECT view, coalesce(status::text, '-'), coalesce(code, '-'), count(*) FROM page_error WHERE received_at >= now() - interval '$hours hours' AND code IS DISTINCT FROM 'visitor_event' GROUP BY view, status, code ORDER BY 4 DESC, view, status, code" > "$work/page_errors"
  python3 -I -c '
import collections, json, sys
work, hours, retained = sys.argv[1:]
refusals, limits, fives = collections.Counter(), collections.Counter(), collections.Counter()
for line in open(f"{work}/exchange", errors="replace"):
    try:
        j = json.loads(line)
    except ValueError:
        continue
    if not isinstance(j, dict) or j.get("kind") != "answer":
        continue
    status, route, code = j.get("status"), j.get("route"), j.get("code")
    if not isinstance(status, int) or not 400 <= status <= 599 or not isinstance(route, str):
        continue
    code = code if isinstance(code, str) and code else "-"
    if status == 429:
        limits[(code, route)] += 1
    elif status >= 500:
        fives[(status, code, route)] += 1
    else:
        refusals[(status, code, route)] += 1
front = int(retained or 0)
if not retained:
    for line in open(f"{work}/front", errors="replace"):
        try:
            j = json.loads(line)
        except ValueError:
            continue
        if isinstance(j, dict) and isinstance(j.get("status"), int) and 500 <= j["status"] <= 599:
            front += 1
print(f"API answers, last {hours} h (UTC)")
print("4xx:")
if refusals:
    for (status, code, route), n in sorted(refusals.items(), key=lambda kv: (-kv[1], kv[0])):
        print(f"  {status} {code} {route} {n}")
else:
    print("  none")
print("429 limits:")
if limits:
    for (code, route), n in sorted(limits.items(), key=lambda kv: (-kv[1], kv[0])):
        print(f"  {code} {route} {n}")
else:
    print("  none")
print("5xx:")
if fives:
    for (status, code, route), n in sorted(fives.items(), key=lambda kv: (-kv[1], kv[0])):
        print(f"  {status} {code} {route} {n}")
else:
    print("  none")
page = []
for line in open(f"{work}/page_errors"):
    parts = line.rstrip("\n").split("|")
    if len(parts) == 4:
        page.append(parts)
total = sum(int(r[3]) for r in page if r[3].isdigit())
print(f"page errors: {total}")
if page:
    for view, status, code, n in sorted(page, key=lambda r: (-int(r[3]), r[0], r[1], r[2])):
        print(f"  {view} {status} {code} {n}")
else:
    print("  none")
print(f"front 5xx: {front}")
' "$work" "$hours" "$retained"
}

local_backups() {
  local d newest
  for d in "$backup_dir"/fbx-*; do
    { [ -d "$d" ] && [ ! -L "$d" ]; } || continue
    newest="$(find "$d" -type f -printf '%T@\n' | sort -n | tail -n 1)"
    newest="${newest%.*}"
    [ -n "$newest" ] || newest="$(stat -c %Y "$d")"
    printf '%s %s %s\n' "${d##*/}" "$(du -sk "$d" | cut -f1)" "$(date -u -d "@$newest" +%F)"
  done
}

backups_line() {
  local rows
  rows="$(local_backups)"
  if [ -z "$rows" ]; then echo "backups        none under $backup_dir"; return; fi
  awk '{kb += $2; n += 1; if (min == "" || $3 < min) min = $3; if ($3 > max) max = $3} END {printf "backups        %.1f GB in %d, oldest %s, newest %s\n", kb / 1048576, n, min, max}' <<<"$rows"
}

backup_list() {
  local bucket region
  local_backups | awk '{printf "local          %s  %s KB  %s\n", $1, $2, $3}'
  bucket="$(sed -nE 's/^FBX_DATABASE_BACKUP_BUCKET=(.+)$/\1/p' "$host_env" 2>/dev/null | head -n 1)"
  region="$(sed -nE 's/^FBX_DATABASE_BACKUP_REGION=(.+)$/\1/p' "$host_env" 2>/dev/null | head -n 1)"
  if [ -z "$bucket" ] || [ -z "$region" ]; then echo "archived       the host names no backup bucket"; return; fi
  docker run --rm "$aws_cli_image" s3 ls "s3://$bucket/$archive_prefix/" --region "$region" | awk '$4 ~ /\.tar\.gz$/ {name = $4; sub(/\.tar\.gz$/, "", name); printf "archived       %s  %s bytes  %s\n", name, $3, $1}' \
    || echo "archived       the archive could not be listed"
}

health() {
  local kratos retained
  kratos="$(container kratos)"
  read_only journal "
    SELECT 'writer         last record ' || round(extract(epoch FROM (now() AT TIME ZONE 'UTC') - (line::jsonb ->> 'time')::timestamp)::numeric, 1) || ' s ago (more than 5 s is a stall)' FROM journal ORDER BY seq DESC LIMIT 1"
  read_only journal "
    SELECT 'format         head generation is record format ' || coalesce((SELECT coalesce(line::jsonb ->> 'fmt', '1') FROM journal ORDER BY seq DESC LIMIT 1), 'none')
      || ', last seal rule version ' || coalesce((SELECT line::jsonb -> 'body' ->> 'rule_version' FROM journal WHERE kind = 'seal' ORDER BY seq DESC LIMIT 1), 'none')"
  read_only journal "SELECT 'archive        ' || (SELECT max(seq) FROM journal) - coalesce((SELECT max(last) FROM segment), 0) || ' records not yet in a segment'"
  read_only journal "
    WITH o AS MATERIALIZED (SELECT seq, line::jsonb AS j FROM journal WHERE kind = 'outcome' ORDER BY seq DESC LIMIT 1200),
    t AS MATERIALIZED (
      SELECT o.seq, extract(epoch FROM (o.j ->> 'time')::timestamptz - (s.line::jsonb ->> 'time')::timestamptz) * 1000 AS ms, row_number() OVER (ORDER BY o.seq DESC) AS n
      FROM o JOIN journal s ON s.seq = (o.j -> 'body' ->> 'batch_seq')::bigint)
    SELECT 'clearing       last 20 batches: median ' || round((percentile_cont(0.5) WITHIN GROUP (ORDER BY ms) FILTER (WHERE n <= 20))::numeric) || ' ms, slowest ' || round((max(ms) FILTER (WHERE n <= 20))::numeric)
      || ' ms; slowest of the last ' || count(*) || ': ' || round(max(ms)::numeric) || ' ms (the writer stops at 2000)' FROM t"
  read_only kratos "
    SELECT 'mail today     sent ' || count(*) FILTER (WHERE status = 2) || ', waiting ' || count(*) FILTER (WHERE status IN (1, 3)) || ', refused ' || count(*) FILTER (WHERE status = 4)
      || ', failed tries ' || (SELECT count(*) FROM courier_message_dispatches WHERE status = 'failed' AND created_at >= $today)
      || ' (bounces after SES took a mail show only in SES)' FROM courier_messages WHERE created_at >= $today"
  retained="$(front_fives 1)"
  if [ -z "$retained" ]; then docker logs --since 1h "$(container front)" > "$work/front" 2>&1; fi
  docker logs --since 1h "$kratos" > "$work/kratos" 2>&1
  docker logs --since 1h "$exchange" > "$work/exchange" 2>&1
  python3 -I -c '
import json, sys
def fives(path, find):
    n = 0
    for line in open(path, errors="replace"):
        try:
            status = find(json.loads(line))
        except (ValueError, AttributeError, TypeError):
            continue
        n += isinstance(status, int) and 500 <= status <= 599
    return n
work, retained = sys.argv[1:]
front = int(retained) if retained else fives(f"{work}/front", lambda j: j.get("status"))
kratos = fives(f"{work}/kratos", lambda j: (j.get("http_response") or {}).get("status"))
exchange = fives(f"{work}/exchange", lambda j: j.get("status") if j.get("kind") == "answer" else None)
print(f"5xx last hour  front {front}, Kratos {kratos}, exchange {exchange}")
' "$work" "$retained"
  docker inspect -f 'exchange       up since {{.State.StartedAt}}, {{.RestartCount}} restarts' "$exchange"
  df -Ph / | awk 'NR == 2 {print "disk           " $5 " used, " $4 " free of " $2}'
  backups_line
  awk '/^MemTotal:/ {t = $2} /^MemAvailable:/ {a = $2} /^SwapTotal:/ {s = $2} /^SwapFree:/ {f = $2} END {printf "memory         %d MB free of %d MB, swap %d MB used\n", a / 1024, t / 1024, (s - f) / 1024}' /proc/meminfo
  echo "load           $(cut -d ' ' -f 1-3 /proc/loadavg) on $(nproc) CPUs"
}

format2_file() {
  local user file="$work/format2-step.json"
  user="$(docker inspect -f '{{.Config.User}}' "$exchange")"
  [[ "$user" =~ ^[0-9]+:[0-9]+$ ]] || fail "the exchange container runs as '$user', not a uid:gid, so the file's owner is unknown"
  base64 -d <<<"$1" > "$file" || fail "the file did not arrive whole"
  python3 -I -c 'import json, sys; d = json.load(open(sys.argv[1])); assert isinstance(d, dict) and set(d) == {"funding", "terms"}' "$file" \
    || fail "what arrived is not a format-2 step file"
  chown "$user" "$file"
  chmod 600 "$file"
  docker cp -a "$file" "$exchange:/var/lib/fbx/format2-step.json"
  echo "placed /var/lib/fbx/format2-step.json in the exchange's data directory, mode 600, owner $user; the next start with format2_step on reads it"
}

release_dump_lock() {
  if [ -n "${lock_write:-}" ]; then exec {lock_write}>&-; fi
  if [ -n "${lock_pid:-}" ]; then wait "$lock_pid" || true; fi
}

journal_dump() {
  local out="" rate="$dump_rate" apply=no tool bytes base db name f health
  local lock_pid="" lock_write="" ready
  local -a parts
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --out) [ -z "$out" ] && [ "$#" -ge 2 ] && [ -n "$2" ] || fail "$dump_usage"; out="$2"; shift ;;
      --rate) [ "$#" -ge 2 ] || fail "$dump_usage"; rate="$2"; shift ;;
      --apply) [ "$apply" = no ] || fail "$dump_usage"; apply=yes ;;
      *) fail "$dump_usage" ;;
    esac
    shift
  done
  [[ "$out" == ?*.copy.gz ]] || fail "$dump_usage"
  command -v python3 >/dev/null || fail "python3 is required"
  tool="$(dirname "$ops_source")/../../check/journal_dump.py"
  bytes="$(python3 -I "$tool" rate "$rate")" || fail "$dump_usage"
  [ -d "$(dirname -- "$out")" ] || fail "the directory of $out does not exist"
  base="${out%.copy.gz}"
  parts=("$out.part" "$base.facts.part" "$base.manifest.json.part")
  for f in "$out" "$base.manifest.json" "$base.identity.dump" "$base.kratos.dump" "$base.journal-except-journal-rows.dump"; do
    [ ! -e "$f" ] && [ ! -e "$f.part" ] || fail "$f or $f.part exists already; the dump never overwrites a file"
    [ "$f" = "$out" ] || [ "$f" = "$base.manifest.json" ] || parts+=("$f.part")
  done
  [ ! -e "$base.facts.part" ] || fail "$base.facts.part exists already; the dump never overwrites a file"
  health="$dump_origin/v1/live"
  if [ "$apply" = no ]; then
    echo "dry run: nothing is sent to the host and no file is written"
    echo "dry run: refuse while a release holds $release_lock; ask $health first, then every 15 s, and stop at once if it does not answer 200"
    echo "dry run: stream pg_dump -Fc of identity, kratos and journal (without the journal's rows) to $base.<db>.dump, each with --lock-wait-timeout=$dump_lock_timeout"
    echo "dry run: stream COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > 0 ORDER BY seq) TO STDOUT to $out, gzip here, not on the host"
    echo "dry run: the copy runs in ONE transaction, ISOLATION LEVEL REPEATABLE READ, READ ONLY, lock_timeout $dump_lock_timeout, temp_file_limit 0 (no sort, no temp file), no DDL; statement_timeout 600 s plus twice the table at the rate"
    echo "dry run: the host's psql, pg_dump and the copy's database process run under nice 19 and ionice idle; a lock request that waits behind the copy cancels the copy within a second"
    echo "dry run: read at most $bytes bytes a second ($rate); verify the hash chain while it arrives; then write $base.manifest.json (rows, first and last row, head hash, bytes and SHA-256 of every file)"
    echo "run it with --apply"
    return
  fi
  trap 'release_dump_lock; rm -f -- "${parts[@]}"' EXIT
  python3 -I "$tool" health --url "$health" || exit 1
  local -a transport
  host_transport journal-dump-lock
  coproc DUMP_LOCK { exec "${transport[@]}"; }
  lock_pid=$!
  lock_write="${DUMP_LOCK[1]:-}"
  [ -n "$lock_write" ] && [ -n "${DUMP_LOCK[0]:-}" ] || fail "the session holding the journal dump lock did not start"
  { cat -- "$ops_source" >&"$lock_write"; } 2>/dev/null || fail "the host session for the journal dump lock ended before it read its script"
  if ! IFS= read -r ready <&"${DUMP_LOCK[0]}" || [ "$ready" != "DUMP_LOCK held" ]; then
    fail "the host did not grant the journal dump lock"
  fi
  for db in identity kratos journal; do
    name="$db.dump"
    [ "$db" != journal ] || name=journal-except-journal-rows.dump
    to_host journal-dump-db "$db" | python3 -I "$tool" receive-file --out "$base.$name.part" --rate "$bytes" --health "$health" --what "$name" \
      || fail "the dump of $db did not arrive whole; nothing was written on the host; run it again"
  done
  to_host journal-dump-rows "$bytes" | python3 -I "$tool" receive-rows --out "$out.part" --facts "$base.facts.part" --rate "$bytes" --health "$health" \
    || fail "the journal's rows did not arrive whole; nothing was written on the host; run it again"
  kill -0 "$lock_pid" 2>/dev/null || fail "the host session holding the journal dump lock ended"
  python3 -I "$tool" finish --out "$out" --rate "$bytes"
  release_dump_lock
  trap - EXIT
}

journal_dump_shared() {
  exec 8>>"$release_lock.journal-dump"
  flock -s -n 8 || fail "a release is acquiring $release_lock; the journal dump does not start during a release"
  [ ! -e "$release_lock" ] || fail "a release is open ($release_lock is held); the journal dump does not start during a release"
}

journal_dump_hold() {
  exec 9>>"$release_lock.journal-dump-owner"
  flock -x -n 9 || fail "a journal dump is already running"
  journal_dump_shared
  printf '%s\n' 'DUMP_LOCK held'
  IFS= read -r _ || true
}

dump_setup() {
  local project="${FBX_PROJECT:-fbx}"
  [[ "$project" =~ ^fbx(-jr-[0-9]{8}t[0-9]{6}z-[0-9a-f]{6})?$ ]] || fail "FBX_PROJECT is fbx or a journal rehearsal's fbx-jr-<time>-<random>, not $project"
  journal_dump_shared
  postgres="$(docker ps -q --filter "label=com.docker.compose.project=$project" --filter label=com.docker.compose.service=postgres)"
  [[ "$postgres" =~ ^[0-9a-f]+$ ]] || fail "not one running postgres container in project $project"
  docker exec -u postgres "$postgres" sh -c 'command -v nice && command -v ionice && command -v renice && command -v psql && command -v pg_dump' >/dev/null \
    || fail "the postgres container lacks nice, ionice, renice, psql or pg_dump"
}

journal_dump_db() {
  local -a extra=()
  dump_setup
  [ "$1" != journal ] || extra=(-Z 1 --exclude-table-data=journal)
  docker exec -u postgres -e PGOPTIONS="-c default_transaction_read_only=on -c statement_timeout=600s" "$postgres" \
    nice -n 19 ionice -c 3 pg_dump -Fc "${extra[@]}" --lock-wait-timeout="$dump_lock_timeout" -d "$1"
}

dump_sql() {
  printf '%s\n' \
    "BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY;" \
    "SET LOCAL lock_timeout = '$dump_lock_timeout';" \
    "SET LOCAL idle_in_transaction_session_timeout = '60s';" \
    "SET LOCAL temp_file_limit = 0;" \
    "SET LOCAL enable_seqscan = off;" \
    "SET LOCAL enable_bitmapscan = off;" \
    "SET LOCAL enable_sort = off;" \
    "SELECT set_config('statement_timeout', ((600 + 2 * pg_table_size('public.journal') / $1) * 1000)::text, true) AS dump_statement_timeout \\gset" \
    "SELECT pg_backend_pid() AS dump_pid \\gset" \
    "\\setenv FBX_DUMP_PID :dump_pid" \
    "\\! renice -n 19 -p \"\$FBX_DUMP_PID\" >/dev/null && ionice -c 3 -p \"\$FBX_DUMP_PID\"" \
    "\\if :SHELL_ERROR" \
    "\\warn 'FAIL: renice or ionice of the copy''s database process failed; nothing was copied'" \
    "\\quit" \
    "\\endif" \
    "SELECT 'FBX-DUMP-BEGIN' || E'\\t' || coalesce((SELECT seq FROM journal ORDER BY seq LIMIT 1), 0) || E'\\t' || coalesce((SELECT seq FROM journal ORDER BY seq DESC LIMIT 1), 0) || E'\\t' || coalesce((SELECT encode(hash, 'hex') FROM journal ORDER BY seq DESC LIMIT 1), '') || E'\\t' || current_setting('transaction_isolation') || E'\\t' || current_setting('transaction_read_only') || E'\\t' || current_setting('lock_timeout') || E'\\t' || current_setting('statement_timeout') || E'\\t' || to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"');" \
    "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > 0 ORDER BY seq) TO STDOUT;" \
    "SELECT 'FBX-DUMP-END';" \
    "COMMIT;"
}

dump_watch() {
  while sleep 1 && kill -0 "$$" 2>/dev/null; do
    printf '%s\n' "SELECT 'CANCELLED ' || pg_cancel_backend(d.pid) FROM pg_stat_activity d WHERE d.application_name = '$dump_app' AND EXISTS (SELECT 1 FROM pg_locks l WHERE NOT l.granted AND d.pid = ANY (pg_blocking_pids(l.pid)));"
  done | docker exec -i -u postgres -e PGOPTIONS="-c default_transaction_read_only=on -c statement_timeout=5s" "$postgres" psql -X -q -tA -d journal \
    | while read -r line; do
        case "$line" in CANCELLED*) echo "FAIL: a lock request waited behind the copy, so the copy was cancelled at once: it must never hold up the writer" ;; esac
      done
}

dump_end() {
  if [ -n "$dump_watcher" ]; then
    pkill -TERM -P "$dump_watcher" 2>/dev/null || true
    kill -TERM "$dump_watcher" 2>/dev/null || true
  fi
  docker exec -u postgres -e PGOPTIONS="-c default_transaction_read_only=on -c statement_timeout=10s" "$postgres" psql -X -q -tA -d journal \
    -c "SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = '$dump_app'" >/dev/null 2>&1 || true
}

journal_dump_rows() {
  local rc=0
  dump_setup
  dump_app="fbx-journal-dump-$$"
  dump_watcher=""
  trap dump_end EXIT
  trap 'exit 1' HUP PIPE TERM INT
  dump_watch >&2 &
  dump_watcher=$!
  dump_sql "$1" | docker exec -i -u postgres -e PGAPPNAME="$dump_app" "$postgres" nice -n 19 ionice -c 3 psql -X -q -tA -v ON_ERROR_STOP=1 -d journal -f - || rc=$?
  return "$rc"
}

leave() {
  local rc=$?
  if [ -n "$own_key" ] && ! revoke_key "$own_key"; then echo "FAIL: the key this command made is still live" >&2; rc=1; fi
  if [ -f "$work/key" ]; then shred -u "$work/key"; fi
  rm -rf "$work"
  if [ "$rc" != 0 ] && [ -n "$unfinished" ]; then echo "FAIL: $unfinished" >&2; fi
  exit "$rc"
}

here_on_host() {
  deploy="${FBX_DEPLOY_DIR:-/opt/fbx/deploy}"
  . "$deploy/pilot-kratos-admin.sh"
  postgres="$(container postgres)"
  exchange="$(container exchange)"
  work="$(mktemp -d)"
  own_key=""
  unfinished=""
  account="${2-}"
  trap leave EXIT
  case "$1" in
    house-create) [ "$#" = 3 ] || fail "$house_usage"; house_create "$2" "$3" ;;
    house-key-check) [ "$#" = 3 ] || fail "$house_usage"; house_key_check "$2" "$3" ;;
    house-mark) [ "$#" = 3 ] || fail "$house_usage"; house_mark "$2" mark "$3" ;;
    house-unmark) [ "$#" = 2 ] || fail "$house_usage"; house_mark "$2" unmark ;;
    house-list) [ "$#" = 1 ] || fail "$house_usage"; house_list ;;
    who) who ;;
    stop) stop ;;
    start) start ;;
    operator | clear-link | restore-link) leaderboard_account "$1" ;;
    pause-sign-up) pause_sign_up ;;
    resume-sign-up) resume_sign_up ;;
    health) health ;;
    backup-list) backup_list ;;
    funnel) funnel "${2:-24}" ;;
    agents) agents "${2:-24}" ;;
    visitors) visitors "${2:-24}" ;;
    visitor-day) visitors 24 "$2" ;;
    errors) errors "${2:-24}" ;;
    format2-file-bytes) format2_file "$2" ;;
  esac
}

deploy_plan_line() {
  local out
  command -v gh >/dev/null 2>&1 || { echo "deploy-plan    not read: gh is not installed here (skipped)"; return 0; }
  out="$(timeout 30 gh issue list --repo rahulgurjar1983/fbx-exchange --label deploy-plan --state open --json number --limit 100 2>/dev/null)" \
    || { echo "deploy-plan    not read: gh could not list issues from here (skipped)"; return 0; }
  python3 -I -c '
import json, sys
try:
    numbers = sorted(int(i["number"]) for i in json.loads(sys.argv[1]))
except (ValueError, KeyError, TypeError):
    print("deploy-plan    not read: gh did not answer with a list of issues (skipped)")
else:
    print("deploy-plan    " + (f"{len(numbers)} open: " + " ".join(f"#{n}" for n in numbers) if numbers else "none open"))
' "$out"
}

if [ -n "$ops_source" ]; then
  if [ "${1-}" = house-account ]; then shift; house_account "$@"; exit; fi
  if [ "${1-}" = journal-dump ]; then shift; journal_dump "$@"; exit; fi
  if [ "${1-}" = format2-file ]; then
    [ "$#" = 2 ] && [ -f "$2" ] || { echo "$usage" >&2; exit 2; }
    command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
    python3 -I "$(dirname "$ops_source")/../../check/format2_step.py" verify "$2" || { echo "FAIL: $2 is not a signed format-2 step file; nothing was sent" >&2; exit 1; }
    to_host format2-file-bytes "$(base64 -w 0 < "$2")"
    exit
  fi
  known_command "$@" || { echo "$usage" >&2; exit 2; }
  if [ "$*" = health ]; then
    rc=0
    to_host health || rc=$?
    deploy_plan_line
    exit "$rc"
  fi
  to_host "$@"
else
  case "${1-}" in
    journal-dump-lock)
      [ "$#" = 1 ] || fail "$dump_usage"
      journal_dump_hold
      exit ;;
    journal-dump-rows)
      [ "$#" = 2 ] && [[ "$2" =~ ^[1-9][0-9]{4,8}$ ]] || fail "$dump_usage"
      journal_dump_rows "$2" </dev/null
      exit ;;
    journal-dump-db)
      [ "$#" = 2 ] && [[ "$2" =~ ^(identity|kratos|journal)$ ]] || fail "$dump_usage"
      journal_dump_db "$2" </dev/null
      exit ;;
    house-create | house-mark | house-unmark | house-key-check | house-list) ;;
    *) known_command "$@" || { echo "$usage" >&2; exit 2; } ;;
  esac
  here_on_host "$@" </dev/null
fi

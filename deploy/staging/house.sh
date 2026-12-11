#!/usr/bin/env bash
set -euo pipefail
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
. "$here/lib.sh"
staging_args "$@"
no_more_args "$@"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
funder=fbx-staging-funder
fund_sats="${FBX_STAGING_HOUSE_FUND:-80000}"
[[ "$fund_sats" =~ ^[1-9][0-9]*$ ]] || refuse "FBX_STAGING_HOUSE_FUND is '$fund_sats', not a whole number of satoshis"
own_marker
[ -f "$state/launch" ] || fail "$state holds no launch: run up.sh $chain first"
[ ! -f "$state/stopped" ] || refuse "$(cat "$state/stopped")"
command -v flock >/dev/null || { echo "flock is required" >&2; exit 1; }
exec 9>>"$state/house.lock"
flock -n 9 || refuse "another house.sh holds $state/house.lock: wait for it to finish, then run house.sh again"
pending_file="$state/house-funding"
stack_env
wallet="$FBX_STAGING_WALLET"
rail="BTC/bitcoin-$chain"
fee_cap="$(compose config --format json | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["services"]["custody"]["environment"]["FBX_BITCOIN_FEE_CAP"])')" \
  || fail "the stack's custody fee cap could not be read"
[[ "$fee_cap" =~ ^[1-9][0-9]*$ ]] || fail "the custody fee cap is '$fee_cap', not a whole number of satoshis"
need=$((2 * fee_cap))
node="$(compose ps -q bitcoind)"
[ -n "$node" ] || fail "$project has no running bitcoind: run up.sh $chain first"
flag="-chain=$chain"
cli() {
  docker exec "$node" bitcoin-cli "$flag" -datadir=/data -rpcconnect=127.0.0.1 -rpccookiefile=/run/bitcoin/rpc.cookie "$@"
}
port_of() {
  local p
  p="$(compose port exchange "$1" | head -n 1)"
  p="${p##*:}"
  [[ "$p" =~ ^[0-9]+$ ]] || fail "the exchange publishes no port for $1"
  printf '%s' "$p"
}
call() {
  local role="$1" port="$2" path="$3"
  shift 3
  curl -sS --max-time 30 --cert "$state/tls/$role.pem" --key "$state/tls/$role.key" --cacert "$state/tls/ca.pem" "$@" \
    -w '\n%{http_code}' "https://localhost:$port$path"
}
custody_port="$(port_of 9443)"
operator_port="$(port_of 9444)"

loaded=no
for _ in $(seq 1 120); do
  if cli listwallets | python3 -I -c 'import json, sys; sys.exit(0 if sys.argv[1] in json.load(sys.stdin) else 1)' "$wallet"; then
    loaded=yes
    break
  fi
  sleep 1
done
[ "$loaded" = yes ] || fail "the custody service has not loaded its wallet $wallet; is custody running? (docker logs $project-custody-1)"

labelled="$(cli -rpcwallet="$wallet" listlabels | python3 -I -c 'import json, sys; print("yes" if "house" in json.load(sys.stdin) else "no")')"
if [ "$labelled" = yes ]; then
  house="$(cli -rpcwallet="$wallet" getaddressesbylabel house | python3 -I -c 'import json, sys
v = json.load(sys.stdin)
if len(v) != 1:
    sys.exit("the label house names %d addresses" % len(v))
print(next(iter(v)))')" || fail "the custody wallet's house label does not name one address"
else
  house="$(cli -rpcwallet="$wallet" getnewaddress house bech32)"
fi

journaled() {
  local answer
  answer="$(call client "$custody_port" "/internal/v1/rail_state?rail=${rail//\//%2F}")" || fail "GET rail_state did not answer"
  [ "$(tail -n 1 <<<"$answer")" = 200 ] || fail "GET rail_state answered $(tail -n 1 <<<"$answer"): $(sed '$d' <<<"$answer")"
  sed '$d' <<<"$answer" | python3 -I -c 'import json, sys; h = json.load(sys.stdin).get("house"); print(h["address"] if h else "")'
}
was="$(journaled)"
if [ "$was" != "$house" ]; then
  [ -z "$was" ] || fail "the journal holds the house address $was, not the custody wallet's $house"
  answer="$(call operator "$operator_port" /operator/v1/house_address -X POST -H 'Content-Type: application/json' \
    --data "{\"rail\":\"$rail\",\"address\":\"$house\"}")" || fail "POST house_address did not answer"
  [ "$(tail -n 1 <<<"$answer")" = 200 ] || fail "POST house_address answered $(tail -n 1 <<<"$answer"): $(sed '$d' <<<"$answer")"
  [ "$(journaled)" = "$house" ] || fail "the journal does not hold the house address $house after the post"
fi

journal_lines() {
  compose exec -T postgres psql -U postgres -d journal -tAc "SELECT line FROM journal ORDER BY seq"
}
house_balance() {
  journal_lines | python3 -I "$here/house_balance.py" "$house" "$rail"
}
balance="$(house_balance)" || fail "the house balance could not be read from the journal"

funder_ready() {
  local known
  known="$(cli listwalletdir | python3 -I -c 'import json, sys; print("yes" if any(w["name"] == sys.argv[1] for w in json.load(sys.stdin)["wallets"]) else "no")' "$funder")"
  if [ "$known" = no ]; then
    cli -named createwallet "wallet_name=$funder" descriptors=true load_on_startup=true >/dev/null
  elif ! cli listwallets | python3 -I -c 'import json, sys; sys.exit(0 if sys.argv[1] in json.load(sys.stdin) else 1)' "$funder"; then
    cli loadwallet "$funder" >/dev/null
  fi
}

waiting=""
if [ -f "$pending_file" ]; then
  waiting="$(cat "$pending_file")"
  [[ "$waiting" =~ ^[0-9a-f]{64}$ ]] || fail "$pending_file holds '$waiting', not a txid; look at the funder's sends before removing it"
  credited="$(journal_lines | python3 -I -c 'import json, sys
txid = sys.argv[1]
for raw in sys.stdin:
    raw = raw.strip()
    if raw:
        line = json.loads(raw)
        if line.get("kind") == "house_funded" and ((line.get("body") or {}).get("identity") or {}).get("txid") == txid:
            print("yes")
            sys.exit(0)
print("no")' "$waiting")" || fail "the journal could not be read for the pending house funding $waiting"
  if [ "$credited" = yes ]; then
    rm -f "$pending_file"
    waiting=""
  else
    funder_ready
    confirmations="$(cli -rpcwallet="$funder" gettransaction "$waiting" | python3 -I -c 'import json, sys; print(int(json.load(sys.stdin)["confirmations"]))')" \
      || fail "the funder $funder does not know the pending house funding $waiting; look at it before any new send"
    [ "$confirmations" -ge 0 ] \
      || fail "the pending house funding $waiting has $confirmations confirmations: another transaction replaced it; look at it before removing $pending_file"
  fi
fi

if [ "$balance" -lt "$need" ]; then
  [ -z "$waiting" ] \
    || refuse "the house funding $waiting has $confirmations confirmations and is not credited yet (from $funder; house $balance sats): run house.sh again after 6 confirmations"
  funder_ready
  funder_sats() {
    cli -rpcwallet="$funder" getbalances | python3 -I -c 'import json, sys; from decimal import Decimal; print(int(Decimal(str(json.load(sys.stdin)["mine"]["trusted"])) * 100000000))'
  }
  if [ "$chain" = regtest ] && [ "$(funder_sats)" -lt "$((fund_sats + fee_cap))" ]; then
    cli generatetoaddress 101 "$(cli -rpcwallet="$funder" getnewaddress funder bech32)" >/dev/null
  fi
  have="$(funder_sats)"
  if [ "$have" -lt "$((fund_sats + fee_cap))" ]; then
    refuse "the house holds $balance sats, less than two withdrawal fees ($need sats), and the funder $funder holds $have sats, less than $((fund_sats + fee_cap)): send testnet4 coins from a faucet to $(cli -rpcwallet="$funder" getnewaddress funder bech32), then run house.sh again"
  fi
  amount="$(python3 -I -c 'import sys; from decimal import Decimal; print(Decimal(int(sys.argv[1])) / 100000000)' "$fund_sats")"
  txid="$(cli -rpcwallet="$funder" -named sendtoaddress "address=$house" "amount=$amount" fee_rate=2)"
  [[ "$txid" =~ ^[0-9a-f]{64}$ ]] || fail "the funder's send answered '$txid', not a txid"
  printf '%s\n' "$txid" > "$pending_file.part"
  mv "$pending_file.part" "$pending_file"
  refuse "the house holds $balance sats, less than two withdrawal fees ($need sats): sent $fund_sats sats from $funder to the house $house in $txid; run house.sh again after 6 confirmations"
fi
[ -z "$waiting" ] || echo "the house funding $waiting has $confirmations confirmations and is not credited yet (from $funder)"
echo "PASS: house $house on $rail holds $balance sats, at least two withdrawal fees ($need sats)"

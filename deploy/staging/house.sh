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

house_balance() {
  compose exec -T postgres psql -U postgres -d journal -tAc "SELECT line FROM journal ORDER BY seq" \
    | python3 -I "$here/house_balance.py" "$house" "$rail"
}
balance="$(house_balance)" || fail "the house balance could not be read from the journal"

if [ "$balance" -lt "$need" ]; then
  known="$(cli listwalletdir | python3 -I -c 'import json, sys; print("yes" if any(w["name"] == sys.argv[1] for w in json.load(sys.stdin)["wallets"]) else "no")' "$funder")"
  if [ "$known" = no ]; then
    cli -named createwallet "wallet_name=$funder" descriptors=true load_on_startup=true >/dev/null
  elif ! cli listwallets | python3 -I -c 'import json, sys; sys.exit(0 if sys.argv[1] in json.load(sys.stdin) else 1)' "$funder"; then
    cli loadwallet "$funder" >/dev/null
  fi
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
  echo "sent $fund_sats sats from $funder to the house $house: $txid"
  if [ "$chain" = regtest ]; then
    cli generatetoaddress 6 "$(cli -rpcwallet="$funder" getnewaddress funder bech32)" >/dev/null
    target=$((balance + fund_sats))
    for _ in $(seq 1 120); do
      balance="$(house_balance)" || fail "the house balance could not be read from the journal"
      [ "$balance" -lt "$target" ] || break
      sleep 1
    done
    [ "$balance" -ge "$target" ] || fail "the custody service did not credit the house's $fund_sats sats within 120 tries (house $balance sats)"
  else
    refuse "the funding $txid is not final yet: run house.sh again after 6 confirmations"
  fi
fi
[ "$balance" -ge "$need" ] \
  || refuse "the house holds $balance sats, less than two withdrawal fees ($need sats at the fee cap of $fee_cap): the journey stops here"
echo "PASS: house $house on $rail holds $balance sats, at least two withdrawal fees ($need sats)"

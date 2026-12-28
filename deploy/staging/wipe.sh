#!/usr/bin/env bash
set -euo pipefail
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
. "$here/lib.sh"
sweep=""
abandon=no
staging_args "${1:-}"
shift || true
while [ "$#" -gt 0 ]; do
  case "$1" in
    --sweep)
      [ "$#" -ge 2 ] && [[ "$2" =~ ^[a-z0-9]{14,90}$ ]] || refuse "--sweep takes one address"
      [ -z "$sweep" ] || refuse "--sweep is given twice"
      sweep="$2"
      shift 2
      ;;
    --abandon)
      abandon=yes
      shift
      ;;
    *) refuse "usage: $0 [testnet4|regtest] [--sweep <address> | --abandon]" ;;
  esac
done
[ -z "$sweep" ] || [ "$abandon" = no ] || refuse "--sweep and --abandon exclude each other"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
own_marker
user_manager
stack_env

compose stop --timeout 30 custody || fail "docker compose could not stop $project's custody service"
compose up -d --no-deps --wait bitcoind || fail "docker compose could not start $project's node to read its wallets"
node="$(compose ps -q bitcoind)"
[ -n "$node" ] || fail "$project's node is not running"
cli() {
  docker exec "$node" bitcoin-cli "-chain=$chain" -datadir=/data -rpcconnect=127.0.0.1 -rpccookiefile=/run/bitcoin/rpc.cookie "$@"
}
balance() {
  cli -rpcwallet="$1" getbalances | python3 -I -c 'import json, sys
from decimal import Decimal
m = json.load(sys.stdin)["mine"]
print(int(Decimal(str(m["trusted"])) * 100000000), int((Decimal(str(m["untrusted_pending"])) + Decimal(str(m["immature"]))) * 100000000))'
}
unsent() {
  cli -rpcwallet="$1" listtransactions '*' 1000000 | python3 -I -c 'import json, sys
print("\n".join(dict.fromkeys(t["txid"] for t in json.load(sys.stdin)
      if t["category"] == "send" and t["confirmations"] == 0 and not t["abandoned"] and not t["mempoolconflicts"])))'
}
wallets="$(cli listwalletdir | python3 -I -c 'import json, sys; print("\n".join(w["name"] for w in json.load(sys.stdin)["wallets"]))')" \
  || fail "the node could not list its wallets"
loaded="$(cli listwallets)" || fail "the node could not list its loaded wallets"
held=()
while IFS= read -r w; do
  [ -n "$w" ] || continue
  python3 -I -c 'import json, sys; sys.exit(0 if sys.argv[1] in json.load(sys.stdin) else 1)' "$w" <<<"$loaded" \
    || cli loadwallet "$w" >/dev/null || fail "the node could not load the wallet $w"
  sends="$(unsent "$w")" || fail "the node could not list the payments of the wallet $w"
  for txid in $sends; do
    hand_over "$w" "$txid" || held+=("$w (its payment $txid, which the node does not take)")
  done
  read -r trusted other < <(balance "$w") || fail "the node could not read the wallet $w's balance"
  echo "wallet $w holds $trusted sats spendable and $other sats pending or immature"
  if [ "$trusted" -gt 0 ] && [ -n "$sweep" ]; then
    txid="$(cli -rpcwallet="$w" -named sendall "recipients=[\"$sweep\"]" fee_rate=2 | python3 -I -c 'import json, sys; v = json.load(sys.stdin); print(v["txid"] if v.get("complete") else "")')" \
      || fail "sendall from $w to $sweep failed"
    [[ "$txid" =~ ^[0-9a-f]{64}$ ]] || fail "sendall from $w to $sweep gave no txid"
    hand_over "$w" "$txid" || fail "the node does not take the sweep $txid from $w; nothing was removed"
    echo "swept $trusted sats from $w to $sweep: $txid"
    read -r trusted other < <(balance "$w") || fail "the node could not read the wallet $w's balance"
  fi
  [ "$((trusted + other))" = 0 ] || held+=("$w ($((trusted + other)) sats)")
done <<<"$wallets"
if [ "${#held[@]}" -gt 0 ]; then
  if [ "$abandon" = yes ]; then
    echo "abandoned on the chain volume $FBX_STAGING_CHAIN_VOLUME: ${held[*]}"
  else
    refuse "the wallets ${held[*]} still hold coins on the chain volume $FBX_STAGING_CHAIN_VOLUME: run wipe.sh $chain --sweep <your address>, or --abandon to leave them; nothing was removed"
  fi
fi

compose down -v --remove-orphans --timeout 10 || fail "docker compose down did not take $project down"
left="$(docker volume ls -q --filter "label=com.docker.compose.project=$project")" || fail "docker could not list $project's volumes"
[ -z "$left" ] || fail "the project's volumes are still there: $(tr '\n' ' ' <<<"$left")"
listed="$(docker images --format '{{.Repository}}:{{.Tag}}')" || fail "docker could not list its images"
images="$(grep -E "^fbx-[a-z]+:$project\$" <<<"$listed" || [ "$?" = 1 ])"
if [ -n "$images" ]; then
  mapfile -t gone <<<"$images"
  docker image rm "${gone[@]}" >/dev/null || fail "docker did not remove the stack's images: ${gone[*]}"
fi
rm -rf "$state"
[ ! -e "$state" ] || fail "$state is still there"
stop_timer() {
  if systemctl --user is-active --quiet "$1"; then
    systemctl --user stop "$1" || fail "systemctl could not stop the stop timer $1"
  fi
  systemctl --user reset-failed "$1" "${1%.timer}.service" >/dev/null 2>&1 || true
  ! systemctl --user is-active --quiet "$1" || fail "the stop timer $1 is still active"
}
stop_timer "$timer.timer"
stop_timer "$long_timer.timer"
docker volume rm "$marker" >/dev/null || fail "docker did not remove the ownership marker $marker"
docker volume inspect "$FBX_STAGING_CHAIN_VOLUME" >/dev/null 2>&1 || fail "the chain volume $FBX_STAGING_CHAIN_VOLUME is gone"
echo "PASS: $project wiped: journal, identities, mail, $state, its marker and its stop timers removed; chain volume $FBX_STAGING_CHAIN_VOLUME kept ($marker_chain)"

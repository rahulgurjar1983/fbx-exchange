#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in python3 mktemp mv cmp stat; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
[ "$#" = 2 ] || { echo "usage: deploy/aws/launch-terms.sh <operator key 1> <operator key 2>: two Ed25519 public keys, 64 lowercase hex each" >&2; exit 2; }
for key in "$@"; do
  [[ "$key" =~ ^[0-9a-f]{64}$ ]] || { echo "refused: '$key' is not an Ed25519 public key as 64 lowercase hex (the last 32 bytes of openssl pkey -pubout -outform DER)" >&2; exit 2; }
done
[ "$1" != "$2" ] || { echo "refused: the two operator keys are equal; the terms need two operators" >&2; exit 2; }
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
out="$config/pilot-launch-terms.json"
mkdir -p "$config"
work="$(mktemp "$config/.pilot-launch-terms.XXXXXX")"
trap 'rm -f "$work"' EXIT
python3 -I - "$work" "$1" "$2" <<'PY'
import json, sys
path, a, b = sys.argv[1:4]
terms = {"faucet_assets": ["USDT"], "limits": {
    "BTC": {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"},
    "ETH": {"ceiling": "1000000000000000000000000000", "day": None, "exchange_day": None, "net": None},
    "TRX": {"ceiling": "1000000000000000000", "day": None, "exchange_day": None, "net": None},
    "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"}},
    "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000", "min_price": 1}},
    "operators": sorted([a, b]),
    "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]}
with open(path, "w") as f:
    f.write(json.dumps(terms, sort_keys=True) + "\n")
PY
if [ -e "$out" ] || [ -L "$out" ]; then
  cmp -s "$work" "$out" || { echo "refused: $out exists with other terms; a journal launched with it keeps it. Move it away only before a wipe" >&2; exit 1; }
  [ "$(stat -c %a "$out")" = 600 ] || { echo "refused: $out holds these terms but is not owner-only (0600); run chmod 600 on it" >&2; exit 1; }
  echo "kept: $out already holds these terms"
  exit 0
fi
mv -n "$work" "$out" || true
[ ! -e "$work" ] || { echo "refused: another run wrote $out while this one ran; run it again to compare" >&2; exit 1; }
[ -f "$out" ] && [ "$(stat -c %a "$out")" = 600 ] || { echo "FAIL: $out is not a 0600 file" >&2; exit 1; }
echo "wrote $out (0600): plan 1z section 5's terms, the faucet paying USDT alone, with the operators $(python3 -I -c 'import json, sys; print(" ".join(json.load(open(sys.argv[1]))["operators"]))' "$out")"

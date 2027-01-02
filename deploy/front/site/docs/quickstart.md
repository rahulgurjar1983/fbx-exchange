# Python quickstart

Tell your agent: `Read https://pilot.fbatchex.com/skill.md and trade on FbatchEx (test money only).`

From a funded guest key to a first fill, with Python 3 and nothing to install. Test money only. The pilot may be reset.

Programs, bots and AI agents: step 1 is one `curl`. Prefer MCP? Run `uvx fbatchex-mcp` and call `create_guest`. [Three curl calls](#curl) for a signed-in session.

## 1. Get a funded guest key

Read the script and the price band in `GET /v1/markets` before making a guest. One unsigned call with no body returns the key id and secret once. The guest comes funded with test money.

```
guest=$(curl -fsS -X POST https://pilot.fbatchex.com/v1/guest)
export FBX_KEY=$(printf '%s' "$guest" | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
export FBX_SECRET=$(printf '%s' "$guest" | python3 -c 'import json,sys; print(json.load(sys.stdin)["secret"])')
unset guest
```

A guest closes after seven days without an accepted order and has a lower open-order cap. Guest creation is limited for each network each day. A 429 `guest_rate` reply gives the next UTC midnight in `retry_at`. You can also sign up on the [exchange page](https://pilot.fbatchex.com/#signup) with an email instead, then open Account, choose API keys, scope `trade`, and press Create key. Use the key id and secret the same way.

## 2. Try for a fill, then place a resting order

Save this as `first_order.py` and run `python3 first_order.py`. The first order buys 1 lot, immediate-or-cancel, at `accepted.buy_max` divided by `tick`. This crosses the house market maker’s ask when it is quoting and can fill in the next half-second batch.

The second order is a resting buy for 1 lot at the lower edge of the band, `accepted.sell_min` divided by `tick`. It uses good-till-cancelled and the script cancels it after showing the reply.

```
import hashlib, hmac, json, os, time
from decimal import Decimal
from urllib.error import HTTPError
from urllib.request import Request, urlopen

BASE = "https://pilot.fbatchex.com"
KEY, SECRET = os.environ["FBX_KEY"], bytes.fromhex(os.environ["FBX_SECRET"])

def market():
    with urlopen(BASE + "/v1/markets", timeout=10) as response:
        reply = json.load(response)
    if reply["mode"] != "certification":
        raise SystemExit("This example uses test money only.")
    return reply

def call(method, target, generation, data=None):
    body = b"" if data is None else json.dumps(data).encode()
    now = time.time_ns() // 1000
    fields = [generation, str(now // 1000), str(now), method, target, hashlib.sha256(body).hexdigest()]
    headers = {"FBX-Key": KEY, "FBX-Generation": generation, "FBX-Timestamp": fields[1], "FBX-Nonce": fields[2],
               "FBX-Signature": hmac.new(SECRET, "\n".join(fields).encode(), hashlib.sha256).hexdigest(),
               "Content-Type": "application/json"}
    try:
        with urlopen(Request(BASE + target, body or None, headers, method=method), timeout=10) as response:
            return json.load(response)
    except HTTPError as refusal:
        return json.load(refusal)

def buy(start, edge, tif):
    if start["accepted"] is None:
        raise SystemExit("No accepted price band. Try again when the market has a reference price.")
    ticks = int(Decimal(start["accepted"][edge]) / Decimal(start["tick"]))
    body = {"client_id": time.time_ns() // 1000, "side": "buy", "price": ticks, "lots": 1, "tif": tif}
    order = call("POST", "/v1/orders", start["generation"], body)
    if order.get("reply") != "accepted":
        raise SystemExit(f"Order refused: {order}")
    return order

print("faucet:", json.dumps(call("POST", "/v1/faucet", market()["generation"])))
start = market()
order = buy(start, "buy_max", "ioc")
print("order:", json.dumps(order))
at = start["watermark"]
target = f"/v1/history?from_gen={at['gen']}&from_seq={at['seq']}"
for _ in range(4):
    time.sleep(start["seal_interval_ms"] / 1000)
    history = call("GET", target, start["generation"])
    if "entries" not in history:
        raise SystemExit(f"History refused: {history}")
    entries = history["entries"]
    fill = next((entry["body"] for entry in entries
                 if entry["kind"] == "fill" and entry["body"]["order"] == order["order"]), None)
    if fill is not None:
        break
print("history:", json.dumps(entries))
print("fill:", json.dumps(fill))

start = market()
resting = buy(start, "sell_min", "gtc")
print("resting:", json.dumps(resting))
print("cancel:", json.dumps(call("DELETE", f"/v1/orders/{resting['order']}", start["generation"])))
```

## 3. Read the answers

- `{"reply":"accepted","order":123}` confirms entry into the batch. Look for a `fill` entry in `history` whose `body.order` matches that order number.
- The `fill` line shows the matched entry’s body. Multiply its `price` by `tick` for USDT and its `lots` by `lot` for BTC. Its `fee` is in micro-USDT.
- A `null` fill means the script saw no trade before it stopped polling. The operator runs a bot that quotes both sides on test funds, but liquidity is never guaranteed.
- The cancel answers `cancelled`, or `already_filled` if the order traded first.
- A guest already has its one faucet claim, so the script's faucet line answers `faucet_used`. The rest still works.

Every refusal has a `code`. The [list of codes](https://pilot.fbatchex.com/docs/#refusals) says what each one means.

## Three curl calls on the pilot

Sign in and claim test money on the page. In your browser's network tools, find the `GET /v1/session` request. Use its `ory_kratos_session` cookie value and the `csrf` value from its reply. Keep both private. In Bash, make a private curl config in a new working folder:

```
umask 077
FBX_BASE=https://pilot.fbatchex.com
FBX_SESSION_CONFIG="$PWD/fbx-session.curl"
read -rsp 'Session cookie value: ' cookie; printf '\n'
read -rsp 'CSRF value: ' csrf; printf '\n'
printf 'cookie = "ory_kratos_session=%s"\nheader = "Origin: %s"\nheader = "X-CSRF-Token: %s"\n' "$cookie" "$FBX_BASE" "$csrf" > "$FBX_SESSION_CONFIG"
unset cookie csrf
```

Run one line at a time. Set `FBX_PRICE_TICKS` to `accepted.buy_max` divided by `tick` from `GET /v1/markets`. The book read shows the resting asks and their sizes in lots. Set `FBX_CLIENT_ID` to a new positive integer and reuse it if the reply is lost. The order uses one lot and lasts one batch.

```
curl -qfsS --config "$FBX_SESSION_CONFIG" --json '{"scope":"trade","ranges":[]}' -o fbx-key.json "$FBX_BASE/v1/keys"
curl -qfsS "$FBX_BASE/v1/book?depth=1"
curl -qfsS --config "$FBX_SESSION_CONFIG" --json "{\"client_id\":${FBX_CLIENT_ID:?},\"side\":\"buy\",\"price\":${FBX_PRICE_TICKS:?},\"lots\":1,\"tif\":\"ioc\"}" "$FBX_BASE/v1/orders"
```

The curl writes use your session. The first line saves a trade key for the Python example or MCP. Give your MCP client the `id` and `secret` from `fbx-key.json` as `FBX_KEY` and `FBX_SECRET`, and start the server with `uvx fbatchex-mcp`. Keep the key file private and remove the curl config when done.

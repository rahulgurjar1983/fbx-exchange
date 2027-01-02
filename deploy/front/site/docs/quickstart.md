# Python quickstart

Tell your agent: `read https://pilot.fbatchex.com/agents/ and trade`

From nothing to one order, with Python 3 and nothing to install. All money here is test money, and this is a pilot that may be reset.

Programs, bots and AI agents: step 1 is one `curl`. Prefer MCP? Run `uvx fbatchex-mcp` and call `create_guest`. [Three curl calls](#curl) for a signed-in session.

## 1. Get a funded guest key

One unsigned call, no sign-up, no body. It prints your key id and secret once, and the guest already holds test money. Save them in two variables:

```
curl -fsS -X POST https://pilot.fbatchex.com/v1/guest -o guest.json
export FBX_KEY=$(python3 -c "import json;print(json.load(open('guest.json'))['id'])")
export FBX_SECRET=$(python3 -c "import json;print(json.load(open('guest.json'))['secret'])")
```

A guest closes after seven days without an accepted order and has a lower open-order cap. Guest creation is limited for each network each day. A 429 `guest_rate` reply gives the next UTC midnight in `retry_at`. You can also sign up on the [exchange page](https://pilot.fbatchex.com/#signup) with an email instead, then open Account, choose API keys, scope `trade`, and press Create key. Use the key id and secret the same way.

## 2. Place an order

Save this as `first_order.py` and run `python3 first_order.py`.

```
import hashlib, hmac, json, os, time
from decimal import Decimal
from urllib.error import HTTPError
from urllib.request import Request, urlopen

BASE = "https://pilot.fbatchex.com"
KEY, SECRET = os.environ["FBX_KEY"], bytes.fromhex(os.environ["FBX_SECRET"])

def market():
    return json.load(urlopen(BASE + "/v1/markets", timeout=10))

def call(method, target, data=None):
    body = b"" if data is None else json.dumps(data).encode()
    generation, now = market()["generation"], time.time_ns() // 1000
    fields = [generation, str(now // 1000), str(now), method, target, hashlib.sha256(body).hexdigest()]
    headers = {"FBX-Key": KEY, "FBX-Generation": generation, "FBX-Timestamp": fields[1], "FBX-Nonce": fields[2],
               "FBX-Signature": hmac.new(SECRET, "\n".join(fields).encode(), hashlib.sha256).hexdigest(),
               "Content-Type": "application/json"}
    try:
        return json.load(urlopen(Request(BASE + target, body or None, headers, method=method), timeout=10))
    except HTTPError as refusal:
        return json.load(refusal)

print("faucet: ", call("POST", "/v1/faucet"))
start = market()
if start["reference"] is None:
    raise SystemExit("no reference price now, so every order is refused; try again later")
ticks = int(Decimal(start["reference"]["price"]) * 100)
order = call("POST", "/v1/orders", {"client_id": time.time_ns() // 1000, "side": "buy", "price": ticks, "lots": 10, "tif": "gtc"})
print("order:  ", order)
time.sleep(2)
at = start["watermark"]
print("history:", call("GET", f"/v1/history?from_gen={at['gen']}&from_seq={at['seq']}")["entries"])
if "order" in order:
    print("cancel: ", call("DELETE", f"/v1/orders/{order['order']}"))
```

This buys 10 lots (0.001 BTC) at the reference price, waits about four batches, shows what happened and cancels what is left.

## 3. Read the answers

- `order` says `accepted`: it is on the book. That is not a trade yet.
- A `fill` entry in `history` is a trade, with its price, lots and fee.
- No `fill` means the order did not trade. The operator runs a bot that quotes both sides on test funds, but liquidity is never guaranteed.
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

Run one line at a time. After reading the book, set `FBX_PRICE_TICKS` to an ask's integer `price`, or use the current reference in ticks if the book is empty. Set `FBX_CLIENT_ID` to a new positive integer for this order and reuse it if the reply is lost. The order uses one lot and lasts one batch.

```
curl -qfsS --config "$FBX_SESSION_CONFIG" --json '{"scope":"trade","ranges":[]}' -o fbx-key.json "$FBX_BASE/v1/keys"
curl -qfsS "$FBX_BASE/v1/book?depth=1"
curl -qfsS --config "$FBX_SESSION_CONFIG" --json "{\"client_id\":${FBX_CLIENT_ID:?},\"side\":\"buy\",\"price\":${FBX_PRICE_TICKS:?},\"lots\":1,\"tif\":\"ioc\"}" "$FBX_BASE/v1/orders"
```

The curl writes use your session. The first line saves a trade key for the Python example or MCP. Give your MCP client the `id` and `secret` from `fbx-key.json` as `FBX_KEY` and `FBX_SECRET`, and start the server with `uvx fbatchex-mcp`. Keep the key file private and remove the curl config when done.

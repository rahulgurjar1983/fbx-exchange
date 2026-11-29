# Plan 1zl: an operator market maker and the reference integration for systematic traders

Status: draft plan, 2026-11-29. No code. Risk tier B: test money only, but it touches rule 14 and
a production start gate. Source: the owner's decision of 2026-11-29: run an operator market maker
so the market shows depth, and "set it up using the ccxt, or hummingbot, or other frameworks to
enable showing how other systematic traders can be onboarded". Read at fbx-exchange `origin/main`
0973c7c6 and fbx-ccxt `origin/main` e53035c. No cargo was run.

## 1. Two jobs

1. Give the pilot market honest, labelled test liquidity.
2. Be the reference integration: an outside trader connects with a standard framework and a
   short guide.

The conditions are Codex's market-data finding 1
(`~/claude/fbx-next/pilot-guide/design/market-data-codex1.txt:1276`), restated in
`market-data-brief.md` part 3 and plan 1zk open decision 1 (`specs/001zk-page-design.md:542`, PR
#253). Section 5 meets each.

## 2. What exists today

**fbx-ccxt has no client code**: `git ls-tree -r --name-only origin/main` lists the README and
doc checks only. Its plan (draft 4, PR #2) was closed on 2026-11-11 (repos hold only what exists);
branch `spec/ccxt-client` keeps it. It assumed HMAC signing, integer `client_id`, Coinbase's mid
for the bot, and `NotSupported` for book, trades and candles. CI runs on `[self-hosted, dl380]`
(`.github/workflows/docs.yml:13`).

**The exchange API:**

| Need | State | Evidence |
| --- | --- | --- |
| Trading keys | **exists**: HMAC-SHA256 signing; scopes `read`, `trade`, `withdraw` | `crates/fbx-api/src/signing.rs:76`, `:124`; `crates/fbx-api/src/keys.rs:25-32`; `specs/001-api-and-accounts.md:289-332` |
| IP rules, no withdrawal by default | **exists**: `withdraw` needs an IP range; other keys remember up to 64 addresses | `keys.rs:97`; `001-api-and-accounts.md:271-279` |
| Create, revoke | **exists**: page (AAL2) and `fbx-exchange key create/revoke` | `crates/fbx-api/src/http.rs:2399-2416`; `crates/fbx-api/src/main.rs:108` |
| Rate limits | **exists**: 20 a second per account, 100 per address | `001-api-and-accounts.md:336-349` |
| Orders, cancel-all, open orders, balance, history, faucet | **exists** | `http.rs:2376-2398` |
| Idempotent place by `client_id` | **exists** | rule 2, `specs/001-crypto-batch-demo.md:52-53` |
| Typed 503, `outcome`, `Retry-After` | in review, PR #246 | `001-api-and-accounts.md` item 6 on `feat/1zg-slice1` |
| `reference`, `accepted` in `/v1/markets` | in review, PR #254 | `specs/001zj-price-hints.md` section 4 |
| One order, fills, time | **missing**; 1r slice A, PR #145 | `specs/001r-order-views.md` section 3 (PR #141) |
| Public `chain`, `batches`, `trades` | **missing**: specified, not routed | `001-api-and-accounts.md:392-394`; absent from `http.rs:2375-2393` |
| Candles, ticker, push stream | **missing**; 1r slice C | 1r section 5 |
| Rule 14 label; production refusal | **missing** | `git grep -n -i liquidity -- crates deploy` finds nothing; rule at `001-crypto-batch-demo.md:443-446`, `:478-479` |

So trading keys are not a dependency: they are built. The owner decided on 2026-11-29 that all
public data is served without sign-in; the spec already marks those routes "anyone"
(`001-api-and-accounts.md:390-394`). No market-maker study is in `specs/` (`git grep -n -i
"market maker" -- specs` finds five rule and requirement lines, no study).

## 3. Build or buy (searched 2026-11-29)

| Option | Licence | What it needs from us | Fit with sealed 0.5 s batches | Effort |
| --- | --- | --- | --- | --- |
| **CCXT**, own Python subclass | MIT ([LICENSE](https://raw.githubusercontent.com/ccxt/ccxt/master/LICENSE.txt)) | REST; the Manual allows "a subclass and override everything", and `has` marks each method true, `'emulated'` or false ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) | good: polling suits fixed seals | M |
| **CCXT**, in-tree | MIT | TypeScript in `ts/src`; "one PR per exchange" ([CONTRIBUTING](https://raw.githubusercontent.com/ccxt/ccxt/master/CONTRIBUTING.md)) | same | M to L |
| **Freqtrade** | GPLv3 ([LICENSE](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/LICENSE)) | the name in `ccxt.exchanges`, the class from `ccxt.pro` or `ccxt.async_support` ([exchange_utils.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/exchange_utils.py)); `fetchOHLCV`, `createOrder`, `cancelOrder`, `fetchBalance`, `fetchOrder`, and a book or ticker ([common.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/common.py)) | candle strategies on 1 m candles of clears | S after CCXT, with registration |
| **Hummingbot** | Apache 2.0 ([LICENSE](https://raw.githubusercontent.com/hummingbot/hummingbot/master/LICENSE)) | its own "WebSocket-based" connector ([CLOB](https://hummingbot.org/connectors/clob/)); no CCXT ([comparison](https://docs.ccxt.com/docs/comparisons/ccxt-vs-hummingbot)); listing needs a 200,000 HBOT proposal ([governance](https://hummingbot.org/about/governance/)) | poor: pure market making quotes off a live mid ([PMM](https://hummingbot.org/strategies/v1-strategies/pure-market-making/)); we have neither | L |
| **NautilusTrader** | LGPL-3.0 ([LICENSE](https://raw.githubusercontent.com/nautechsystems/nautilus_trader/develop/LICENSE)) | Rust data and execution clients, a 10-phase guide ([adapters](https://nautilustrader.io/docs/latest/developer_guide/adapters/)) | possible | L |
| **Jesse** | MIT ([LICENSE](https://raw.githubusercontent.com/jesse-ai/jesse/master/LICENSE)) | fixed list; drivers "based on demand" ([exchanges](https://docs.jesse.trade/docs/supported-exchanges/)) | n/a | closed to us |

**Decision.** CCXT first, as the package `fbx-ccxt`, sync and async, with the operator bot as a
small strategy on it. This confirms the expected order with one correction: Freqtrade cannot use
an outside class unless `fbx` is registered in ccxt's module lists (a spike, C2) or merged into
CCXT (C9). Hummingbot stays a documented path until we serve a push stream and a trader asks.
CCXT Pro is free ([manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/ccxt.pro.manual.md)),
but we have no WebSocket, so `watch*` is false.

## 4. What a batch exchange can honestly give a framework

Nothing about the open batch is public (rule 13, `001-crypto-batch-demo.md:346-351`); outcome data
is public only after "segment confirmed" (`:385-395`). The adapter never invents a live book.

| ccxt method | Returns | Source |
| --- | --- | --- |
| `fetchOrderBook` | **the unfilled rest of the newest confirmed batch**: with clear volume `V` (0 for a no-trade), bids sized from `max(0, D(p) − V)` and asks from `max(0, S(p) − V)` at each candidate price. It is never crossed: rest on both sides at one price would trade more than `V`, against rule 9 step 1. `timestamp` is the outcome's; `info.kind` `last_confirmed_batch_rest` | 1r slice B |
| `fetchTicker` | `last` the newest clear; `bid`, `ask` the best levels above; 24 h from the ticker | 1r B, C |
| `fetchTrades` | public trade reports, one per filled buy; `side` `None` | `/v1/trades` |
| `fetchOHLCV` | `1m`, `1h`, `1d` candles of clears; no candle without a clear | 1r slice C |
| `fetchOrder`, `fetchMyTrades` | order and fill views | 1r slice A |
| markets, balance, orders, cancels | as draft 4 | built |

The guide and `info` say the book view is past orders that may since have been cancelled, filled
or expired (IOC rests always expire, `:87-90`), and predicts nothing, as Codex's depth ruling asks
(`market-data-codex1.txt:1278`). Budish, Cramton and Shim's design also publishes demand and supply
only after each batch ([QJE 2015](https://econpapers.repec.org/RePEc:oup:qjecon:v:130:y:2015:i:4:p:1547-1621)).

## 5. The operator bot

### 5.1 An ordinary client

- `fbx_ccxt.maker` uses only public routes and its own account's signed routes: no
  `/internal/v1` or `/operator/v1`, no database, no rotation state (the operator sees every
  account's, `001-crypto-batch-demo.md:278-281`).
- Its own container, not on the exchange host (section 9). Its one secret is a `trade` key file
  without `withdraw`, mounted at run time.
- One labelled account. The start check (5.8) refuses a second, so it never trades with another
  operator account. Rule 6 refuses its own crossing orders (`:155-158`); its bid is below its ask.

### 5.2 Price: tied to an outside mid, never to our clears

- **Source**: the mid of Coinbase Exchange's BTC-USDT level-1 book via ccxt `coinbaseexchange`,
  the book rule 3 uses (`:56-61`), only if under 2 s old.
- **Cross-check**: Kraken's BTC/USDT ticker via ccxt `kraken`. Mids over 0.5% apart, or either
  over 5 s old: cancel all and pause; quote again after 10 good reads.
- It never reads our clears or `reference` to price. It reads `accepted` (PR #254) only to skip a
  side the band would refuse, never to move a quote to the band edge.

**Why it cannot ratchet.** One resting lot that fills moves the batch to the aggressive end (rule
9 step 2, `:226-229`, `:235-242`), and that clear is the reference for ten minutes (`:56-57`,
`:68-70`). The bot quotes `bid = floor(m × (1 − w))`, `ask = ceil(m × (1 + w))` ticks, `m` the
outside mid. If a tester hits its resting quote, the price is the tester's limit, and the bot's
next quote is again `m ± w`: it does not follow. If the bot's new quote is the aggressor, the
price is its limit, within `w` of `m`. So every clear the bot sets is within `w` of `m` and pulls
the reference toward it. If testers move our reference far away, the band refuses one bot side
(`collar`); the bot quotes the other. Check B4 proves this.

### 5.3 Limits (pilot defaults, in config)

| Setting | Default | Why |
| --- | --- | --- |
| width `w` | 0.5% each side | not measured; the soak (C7) reports fills and mark-to-market to tune it |
| size | 0.005 BTC (50 lots) a side, one level | about 297 USDT at the 59,460 USDT reference of 2026-11-29 (`specs/001zj-price-hints.md:13`, PR #254) |
| reprice | when `m` moves over 0.1% | a resting quote stays passive and keeps priority (rules 7, 8: `:159-161`, `:197-202`) |
| inventory | target 0.05 BTC; no bid above 0.09, no ask below 0.01 | one faucet day funds it (5.4) |
| daily loss | 250 USDT, marked to `m`, from 00:00 UTC | 0.04 BTC × 10% band × 59,460 ≈ 238, rounded up |
| requests | 6 a second average, 10 peak | account limit 20 (`001-api-and-accounts.md:336`) |
| open orders | 4 | limit 200 (`001-crypto-batch-demo.md:35`) |

A loss breach runs the kill switch; the bot stays stopped until the next UTC day and a person
restarts it.

### 5.4 Funding: existing journaled paths only

- USDT: the faucet, once a UTC day, 10,000 USDT; format 2 also pays 0.1 BTC
  (`specs/001za-tester-funds-on-rails.md:16-21`).
- BTC: once PR #244 makes the faucet pay only assets with no rail, a testnet4 deposit to the bot
  account's own address (`GET /v1/deposit-address`, `http.rs:2379`), journaled like any user's.
- No operator grant. No house-to-account transfer exists (`001za-tester-funds-on-rails.md:35-37`);
  this plan adds none.

### 5.5 The kill switch, and what it cannot do

- **K1, in the bot** (SIGTERM, a stop file, a breach): stop places and modifies; `DELETE
  /v1/orders`; poll open orders until empty, up to 3 intervals after the outcome; read history to
  the watermark; log "flat"; exit 0. Else exit non-zero and alarm.
- **K2, outside the bot** (`check/liquidity_stop.py`, run by the operator): revoke the bot's key
  first, which stops every request not yet admitted (`001-api-and-accounts.md:251`); then
  cancel-all with a second trade key on that account that only the operator holds; wait; prove no
  open order. Revoke first because cancel-all "does not block new orders"
  (`001-crypto-batch-demo.md:152-154`).
- **A sealed order cannot be recalled.** Its cancel is queued and applies after the outcome
  unless the outcome filled it (`:103-105`, `:124-127`). So one batch of quotes, at most
  2 × 0.005 BTC, can still fill.
- **In a records outage** cancels are refused too (`001-api-and-accounts.md:484-487`); no seal
  happens then (`001-crypto-batch-demo.md:47-49`), so nothing fills. In a clock fault cancels work
  (`001-api-and-accounts.md:479-480`).

### 5.6 Outages

PR #246's protocol: reads retry after `Retry-After` with jitter; a place with outcome `unknown`
is resent only with the same `client_id`; an `unknown` cancel or cancel-all is never resent
blind. On any `unknown` the bot stops quoting until it has read open orders and history.

### 5.7 Journal, log and label

- The exchange journal already holds every order, cancel, fill, claim and deposit of the account
  (`001-api-and-accounts.md:436-440`).
- The bot's append-only log: config hash at start, each outside mid used, each request with
  `client_id` and answer, each pause, breach and stop.
- The label is a per-environment config list (rule 16, `001-crypto-batch-demo.md:473-479`),
  changed by reviewed commit. A journaled label would be a record format change; not now.
- The page, while the list is not empty: "Operator test liquidity is present: the exchange's own
  bot quotes on this certification market with test funds." Plus its share of 24 h volume to the
  nearest 10%, only with 20 clears or more (decision 3). No per-batch operator lots, nothing
  about any tester (Codex finding 3, `market-data-codex1.txt:1280`).

### 5.8 Certification only: a hard gate

- The server refuses to start in production with any labelled account (rule 14, `:443-446`,
  `:478-479`); E1 builds it, with no override.
- The bot refuses to start unless `/v1/markets` shows `certification_liquidity.present`, `GET
  /v1/account` shows its own label, exactly one account is labelled, and its base URL is on its
  local and certification allow-list.
- A real-money phase needs a new plan citing a written market-making and conflicts policy the
  owner has approved (`specs/prod-requirements.md:45`).

### 5.9 Monitoring

Alarms sit on the exchange side, in plan 1zj's ops alarms (PR #255), so the bot host holds no
alarm credential: open orders but no request for 30 s; an order more than `w` + 0.1% from the
feed's mid; the daily loss passed; any 401 or 429 on its key. A daily report counts the bot's
fills against staff tester accounts.

Open, not settled here: rule 9's minimum resting share (`001-crypto-batch-demo.md:240-242`); the
soak reports how often the bot's lots set the price.

## 6. Exchange slices, in order

| # | Slice | For | Size |
| --- | --- | --- | --- |
| S1 | PR #246: typed 503, `Retry-After`, `/v1/status` | 5.6 | in review |
| S2 | PR #254: `reference`, `accepted` | 5.2 | in review |
| E1 | **new**: `FBX_CERT_LIQUIDITY_ACCOUNTS` (per environment), production refusal, `GET /v1/account` → `{account, certification_liquidity}`, `certification_liquidity: {present}` in `/v1/markets`, the page line | 5.7, 5.8 | M |
| S3 | 1r slice A (PR #145) | `fetchOrder`, `fetchMyTrades` | draft |
| S4 | 1r slice B: `chain`, `batches`, `trades`, no sign-in | book, trades | M |
| E2 | the 24 h share, if decision 3 is yes | 5.7 | S |
| S5 | 1r slice C: candles, ticker | candles, Freqtrade | S to M |

The bot can quote after S1, S2, E1 and S3. Sizes are builder estimates (S 1 to 2 days, M 3 to 5,
L over 2 weeks), not measurements.

## 7. fbx-ccxt slices and checks (each check fails before its code)

All tests run against a real local exchange (`deploy/compose.yaml` at a pinned fbx-exchange
commit, fake Coinbase and Kraken books over TLS), never a mock of it. A missing tool fails the run.

| # | Slice | Checks first | Size |
| --- | --- | --- | --- |
| C0 | plan: draft 4 updated to today's API and this plan | plan only | S |
| C1 | sync trading core | the published signing vectors (`001-api-and-accounts.md:324-332`); ccxt's base checks on real answers; A buys from B and both see the fill and exact balances | M |
| C2 | async class; register `fbx` in ccxt's lists | spike; a Freqtrade dry run with exchange `fbx` loads markets | S |
| C3 | book (section 4), ticker, trades, candles | a clear, a no-trade and a hold: the book equals the rest from the curves, uncrossed; no candle for an empty minute | S to M |
| C4 | the bot, K1, the gate | B1 planted breaches refused: 0.5 BTC size, two labelled accounts, a production URL, no label, a stale or split mid; B2 the inventory edge drops the bid; B3 a forced loss trips K1; B4 a tester pushes our reference 9% down and every bot quote still equals `m ± w` from its log | M |
| C5 | K2, the drill, the image | D1 quotes resting and one sealed: K2 revokes, cancels, waits, reports any sealed fill, ends with no open order; D2 `gitleaks` ([MIT](https://github.com/gitleaks/gitleaks)) finds no secret in the image, which holds no master, operator, AWS or internal TLS file; the bot cannot connect to the internal listener; the request log (PR #255) shows only `/v1` routes and its key | S to M |
| C6 | the onboarding guide | its Python blocks run in order on the local stack with `pytest-markdown-docs` ([repo](https://github.com/modal-labs/pytest-markdown-docs)) | S |
| C7 | soak | 2,400 batches at 500 ms, seeded mid walk and human-like orders (fixed seeds); 95% of marketable tester orders (limit within 0.6% of `m`) fill within 2 batches at a price within 0.6% of `m`; no breach; no 429 | M |
| C8 | run on certification | the 5.9 alarms fire on a staged stale bot; a K2 drill | S |
| C9 | later: Freqtrade example; upstream CCXT pull request | a dry run on 1 m candles; ccxt's test run | S; M to L |
| C10 | on demand: Hummingbot connector | after 1r's push stream | L |

The 0.6% and 95% targets are this plan's, set so a sensible marketable order meets a 0.5% quote.

## 8. The onboarding guide (C6)

`docs/onboarding.md` in fbx-ccxt: make a trade key without `withdraw`; `pip install`; connect to
certification; claim the faucet; place and cancel; read fills; refusals (each 409 code; `collar`
with `accepted`); unknown outcomes (same `client_id` for a place, read before any other resend);
rate limits; what data means here (no live book, one price per batch, fills at the seal, a flat
fee per aggressive order, rule 7, `001-crypto-batch-demo.md:162-167`).

## 9. Where it lives, CI and cost

- fbx-ccxt: package, bot, K2, guide, soak. fbx-exchange: E1, E2, 1r's routes, the alarms.
- CI: fbx-ccxt on `[self-hosted, dl380]`. Integration jobs build fbx-exchange from a pinned
  commit, so they need a read token for the private repo (decision 4).
- The bot's host is not the pilot host, which holds the exchange's secrets. Options: a container
  on a DL380, $0 more; or a t4g.nano at $0.0042 an hour ≈ $3.07 a month, plus 8 GB gp3 at $0.08 a
  GB-month = $0.64, plus a public IPv4 at $0.005 an hour ≈ $3.65: ≈ $7.36 a month at 730 hours
  ([EC2](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ec2-ondemand-without-sec-sel/US%20East%20(N.%20Virginia)/Linux/index.json),
  [EBS](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ebs.json),
  [VPC](https://aws.amazon.com/vpc/pricing/)).

## 10. Owner decisions

1. **Run the bot in certification on section 5's terms** (0.5% width, 0.005 BTC a side,
   0.01 to 0.09 BTC inventory, 250 USDT daily loss)? Recommended: yes.
2. **Host**: a DL380 container ($0; a role beside CI; home uptime) or a t4g.nano (≈ $7.36 a
   month)? Recommended: the DL380; move if uptime hurts.
3. **Disclosure**: the page line plus the 24 h share to 10%, only with 20 clears or more?
   Recommended: yes; else the line alone.
4. **A fine-grained read token** for fbx-exchange as an fbx-ccxt Actions secret? Recommended:
   yes, as for custody's CI key.

## 11. Risks

- The owner is also a tester and will often trade with the bot: a wash-trade look. The daily
  report counts it; the page names the operator's liquidity.
- The market looks deeper than its people; the share line answers that.
- Rule 9's cliff: a tester's limit can set a far price against the bot's rest. The bot does not
  follow, but our reference does for ten minutes.
- No quotes while Coinbase or Kraken fails, on purpose.
- Registering `fbx` in ccxt's lists may break on a ccxt release; C9 removes it.
- A DL380 at home may go down; the stale-bot alarm shows it.

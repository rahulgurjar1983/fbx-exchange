# Plan 1zl: an operator market maker and the reference integration for systematic traders

Status: draft plan, round 3 (after Codex round 1 and the owner's decisions of 2026-11-30), 2026-11-30. No code. Risk tier B: test money
only, but it touches rule 14 and a production start gate. Source: the owner's decision of
2026-11-29: run an operator market maker so the market shows depth, and "set it up using the
ccxt, or hummingbot, or other frameworks to enable showing how other systematic traders can be
onboarded". Read at fbx-exchange `origin/main` b1ebc784 and fbx-ccxt `origin/main` e53035c. No
cargo was run.

## 1. Two jobs

1. Give the pilot market honest, labelled test liquidity.
2. Be the reference integration: an outside trader connects with a standard framework and a
   short guide.

Conditions: Codex's market-data finding 1 (`~/claude/fbx-next/pilot-guide/design/market-data-codex1.txt:1276`).

## 2. What exists today

**fbx-ccxt has no client code**: `git ls-tree -r --name-only origin/main` lists the README and
doc checks only. Its plan (draft 4, PR #2) was closed on 2026-11-11; branch `spec/ccxt-client`
keeps it. CI runs on `[self-hosted, dl380]` (`.github/workflows/docs.yml:13`).

| Need | State | Evidence |
| --- | --- | --- |
| Trading keys | **exists**: HMAC-SHA256; scopes `read`, `trade`, `withdraw` (needs an IP range, `keys.rs:97`) | `crates/fbx-api/src/signing.rs:76`, `:124`; `crates/fbx-api/src/keys.rs:25-32` |
| Create, revoke | **exists**: page and `fbx-exchange key create/revoke` | `crates/fbx-api/src/http.rs:2399-2416`; `crates/fbx-api/src/main.rs:108` |
| Rate limits | **exists**: 20 a second per account, 100 per address | `specs/001-api-and-accounts.md:336-349` |
| Orders, cancel-all, open orders, balance, history, faucet | **exists** | `http.rs:2376-2398` |
| Faucet paying listed assets only (`faucet_assets`) | **exists** in the writer; the pilot's terms must list it | `crates/fbx-server/src/book.rs:1898-1905`; `specs/001zb-pilot-custody-deploy.md:1185`, `:1298` |
| Typed 503, `outcome`, `Retry-After` | PR #246 | `001-api-and-accounts.md` item 6 on `feat/1zg-slice1` |
| `reference`, `accepted` in `/v1/markets` | PR #254 | `specs/001zj-price-hints.md` section 4 |
| Request log, ops alarms | PR #255 | `specs/001zj-pilot-ops-visibility.md` |
| One order, fills, time | **missing**; 1r slice A, PR #145 | `specs/001r-order-views.md` section 3 |
| Public `chain`, `batches`, `trades` | **missing**: specified, not routed | `001-api-and-accounts.md:392-394`; `http.rs:2374-2393` |
| Candles, ticker | **missing**; 1r slice C | 1r section 5 |
| Rule 14 label, production refusal | **missing** | `git grep -n -i liquidity -- crates deploy` finds nothing; rule at `001-crypto-batch-demo.md:443-446`, `:478-479` |

Trading keys are built, so they are not a dependency. The owner decided on 2026-11-29 that public
data is served without sign-in; the spec marks those routes "anyone" (`001-api-and-accounts.md:390-394`).
Seal interval: 60,000 ms on the old cert host (`deploy/aws/ansible/host.yml:131`; spec 1,
`001-crypto-batch-demo.md:45-47`), 500 ms on the pilot (`deploy/aws/compose.pilot.yaml:29`). The
bot reads `seal_interval_ms`.

## 3. Build or buy (searched 2026-11-29)

| Option | Licence | Needs from us | Fit | Effort |
| --- | --- | --- | --- | --- |
| **CCXT**, own Python subclass | MIT ([LICENSE](https://raw.githubusercontent.com/ccxt/ccxt/master/LICENSE.txt)) | REST; "a subclass and override everything"; `has` marks each method true, `'emulated'` or false ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) | polling suits fixed seals | M |
| **CCXT**, in-tree | MIT | TypeScript in `ts/src`, "one PR per exchange" ([CONTRIBUTING](https://raw.githubusercontent.com/ccxt/ccxt/master/CONTRIBUTING.md)) | same | M to L |
| **Freqtrade** | GPLv3 ([LICENSE](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/LICENSE)) | the name in `ccxt.exchanges`, class from `ccxt.pro` or `ccxt.async_support` ([exchange_utils.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/exchange_utils.py)); `fetchOHLCV`, `fetchOrder`, and a book or ticker ([common.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/common.py)) | unverified: its pricing with no bid or ask | unproven |
| **Hummingbot** | Apache 2.0 ([LICENSE](https://raw.githubusercontent.com/hummingbot/hummingbot/master/LICENSE)) | its own connector, "WebSocket-based" ([CLOB](https://hummingbot.org/connectors/clob/)); no CCXT ([comparison](https://docs.ccxt.com/docs/comparisons/ccxt-vs-hummingbot)) | pure market making quotes off a book mid ([PMM](https://hummingbot.org/strategies/v1-strategies/pure-market-making/)), which we do not serve | L, unproven |
| **NautilusTrader** | LGPL-3.0 ([LICENSE](https://raw.githubusercontent.com/nautechsystems/nautilus_trader/develop/LICENSE)) | Rust clients, 10-phase guide ([adapters](https://nautilustrader.io/docs/latest/developer_guide/adapters/)) | possible | L |

**Decision.** CCXT first (Jesse, MIT, takes no outside exchanges: [exchanges](https://docs.jesse.trade/docs/supported-exchanges/)), as `fbx-ccxt`, sync and async; the bot is a small strategy on it.
Freqtrade and Hummingbot are unproven until a pinned-version end-to-end spike passes (C9, C10).
Freqtrade also needs `fbx` registered in ccxt's lists or merged into CCXT. A private Hummingbot
connector needs no listing vote. We serve no WebSocket, so `watch*` is false.

## 4. What the adapter exposes, honestly

Nothing about the open batch is public (rule 13, `001-crypto-batch-demo.md:346-351`); outcome data
is public once "segment confirmed" is journaled (`:385-395`). The curves are cumulative totals
(`:360-363`) and do not say which orders remain after allocation, IOC expiry or later cancels.

| ccxt | Answer |
| --- | --- |
| `fetchOrderBook`, `fetchL2OrderBook` | **`has` false**: there is no current book |
| `fetch_batch_curves(limit)` (FBX only) | the newest confirmed batches' `D(p)` and `S(p)` as curves, with price, volume, result and outcome time; named historical |
| `fetchTicker` | `last` and 24 h figures from clears; `bid`, `ask` `None` |
| `fetchTrades` | trade reports, one per filled buy, `side` `None`; a correction is CANC plus AMND (`:440-441`) and replaces the report by transaction id |
| `fetchOHLCV` | `1m`, `1h`, `1d`; an interval with no clear has no candle |
| `fetchOrder`, `fetchMyTrades` | 1r slice A |
| markets, balance, orders, cancels | as draft 4 |

So strategies needing a live book or bid and ask cannot run unchanged: Hummingbot's pure market
making, and Freqtrade pricing on them (which settings work is unverified). On a sealed batch a
strategy prices from its own reference or past clears; the guide says so.

## 5. Operating policy for the operator bot (approved by the owner, 2026-11-30)

This is the exchange's core promise: everyone in a batch trades on the same terms.

1. **Operator ownership is disclosed.** The page and guide say the exchange runs a bot on test
   funds, priced from Coinbase and Kraken, which can set the batch price and may trade with
   staff.
2. **It never crosses the outside mid.** Bid ≤ `m(1 − w)`, ask ≥ `m(1 + w)`, `m` the outside mid.
3. **It withdraws on divergence.** If our reference is more than 1% from `m`, it cancels all and
   quotes again only once they are within 0.5%.
4. **One commitment per batch.** It changes quotes only in a window starting 100 ms after a
   confirmed outcome, at most once per batch. A quote, once placed, stays to the next outcome: it
   never cancels inside a batch to dodge a fill when the outside price moves.
5. **No speed or location edge.** It runs off the exchange's host and region, over the public
   address, through the same limits as anyone.

**What remains.** In a thin market its presence moves price. A resting bot quote makes a
tester's limit the clearing price (rule 9 step 2, `001-crypto-batch-demo.md:226-229`,
`:235-242`), anywhere inside the band (10% from the reference, `:65-67`). That clear is the
reference for ten minutes (`:56-57`), and the next clear can move it again. Rules 2 and 3 above
cap this at about one clear outside 1%, after which the bot is out until the prices meet. The bot
also sees outside moves before our reference does; rule 4 removes the cancel advantage, not the
pricing advantage. Staff can trade with it. Rule 9's minimum resting share stays open (`:240-242`).

## 6. The bot

### 6.1 An ordinary client, and what can be proven

- `fbx_ccxt.maker` uses public routes and its own account's signed routes only.
- **Server gate** (E1): `FBX_CERT_LIQUIDITY_ACCOUNTS` and `FBX_OPERATOR_ACCOUNTS` are
  per-environment lists. Start fails closed if either is malformed, if the liquidity list is not
  empty in production (`main.rs:474`) or on a mainnet journal (`Ledgers::is_mainnet`,
  `crates/fbx-server/src/book.rs:579`), or if a liquidity account is not also an operator account.
  `/v1/markets` serves `environment` and `certification_liquidity: {present}` from that config.
- **Bot gate**: it starts only if `/v1/markets` says `certification` or `local`, its own account
  is labelled (`GET /v1/account`, E1) and exactly one account is.
- **Cross-account trades**: a batch has no pairs (the exchange is the counterparty, `:168-171`),
  so a daily journal audit counts batches where the bot and another declared operator account
  filled on opposite sides, and publishes the count in the operator report. Self-trade inside the
  account is refused by rule 6 (`:155-158`).
- **No privilege**: the image holds only listed files; the host holds no exchange secret; egress
  is allowed only to the public address, Coinbase, Kraken and NTP. **Cannot be proven**: that no
  person feeds it private information, or that staff own no undeclared account. Those are
  organisational controls, recorded as such.

### 6.2 Price source

Coinbase Exchange's BTC-USDT level-1 mid via ccxt `coinbaseexchange` (the book rule 3 uses,
`:56-61`), under 2 s old; Kraken's BTC/USDT ticker as a check. Over 0.5% apart or over 5 s old:
cancel all and pause. Never our clears or `reference` (it reads `reference` only for policy rule 3).

### 6.3 Exposure and limits

**Worst case.** Rule 6 reserves funds on acceptance (`:155-157`), so the bot can never lose more
than its account holds. Per side it keeps at most one live quote and one order with a queued
cancel or an unknown outcome: 2 × 0.005 BTC. All of these can fill, at the worst accepted price
(a buy at its limit, a sell at its limit), before any stop. Gaps are not bounded.

| Setting | Default | From |
| --- | --- | --- |
| size | 0.005 BTC a side, one level | about 297 USDT at 59,460 USDT (`specs/001zj-price-hints.md:13`) |
| width `w` | 0.5% | a pilot default; C7 measures it |
| inventory | no new bid if BTC ≥ start + 0.04, no ask if ≤ start − 0.04 | worst case adds 0.01 a side: ±0.05 BTC |
| loss trigger | 300 USDT marked to `m`, per UTC day | 0.05 BTC × 10% × 59,460 ≈ 297 |
| hard bound | the account's balance | rule 6 |
| requests | 6 a second average, 10 peak | limit 20 (`001-api-and-accounts.md:336`) |

The loss figure is a trigger, not a bound: a gap over 10% loses more, up to the balance.

### 6.4 Funding

- If the pilot's terms list `faucet_assets` `["USDT"]`, a claim pays 10,000 USDT only and BTC comes
  from a testnet4 deposit to the bot's own address (`GET /v1/deposit-address`, `http.rs:2379`).
- Otherwise a claim pays both, 0.1 BTC and 10,000 USDT (`specs/001za-tester-funds-on-rails.md:16-21`),
  and the inventory band above is relative to that start.
- The bot claims at most once a UTC day, like anyone. Its claims and deposits are its labelled
  account's records; the operator report shows the houses' faucet funds taken by the bot apart
  from testers'. No operator grant; none exists (`001za-tester-funds-on-rails.md:35-37`).

### 6.5 Stopping

1. Stop quoting (SIGTERM, stop file, trigger, divergence).
2. Cancel-all with the bot's own key (`DELETE /v1/orders`).
3. Resolve every unknown place by `client_id` and every queued cancel by the next outcome; poll
   until open orders are zero at a confirmed watermark. The account may still hold inventory:
   "no open orders", not "flat".
4. Only then, if the bot is retired, revoke its key. Revoking does not cancel orders; it fences
   requests not yet admitted (`001-api-and-accounts.md:251`).

- **Sealed orders cannot be recalled**: a queued cancel applies after the outcome unless the order
  filled (`001-crypto-batch-demo.md:103-105`, `:124-127`).
- **Cancel refused in a records outage** (`001-api-and-accounts.md:484-487`): no seal happens then
  (`001-crypto-batch-demo.md:47-49`), so nothing fills; retry after `Retry-After` until step 3.
- **Bot host gone**: the operator runs `check/liquidity_stop.py` from another machine with a second
  trade key on the account, kept off the bot host, then steps 2 to 4.
- **Dead-man**: the cancel-after timer, X2 (section 7.1), armed for 30 s and re-armed every 10 s.
- **Restart**: reconcile from its persistent log and history (step 3) before quoting.

PR #246's protocol holds: an `unknown` place is resent only with its `client_id`; an `unknown`
cancel never blind.

### 6.6 Journal, page and monitoring

- The journal holds every order, cancel, fill, claim and deposit (`001-api-and-accounts.md:436-440`).
  The bot's append-only log adds its config hash, each `m` used, each request and answer, each
  pause and stop.
- The page shows the disclosure, the outside mid beside our reference, and the bot's 24 h volume
  share to the nearest 10% with 20 clears or more (agreed by the owner, section 11). No per-batch operator lots
  (`market-data-codex1.txt:1280`).
- Alarms (PR #255, exchange side), from the journal, the request log and the exchange's own
  Coinbase fetch (`001-crypto-batch-demo.md:68-70`): loss; an order over `w` + 0.1% off; divergence
  over 1%; a 401 or 429; open orders with no request for 30 s.

## 7. Controls every systematic account gets

The owner, 2026-11-30: "I'd expect all systematic accounts want the following controls: cancel on
disconnect, mass cancellation of all their open orders, order and trade drop copy, configurable
price collars, configurable pre trade limits, uat and prod environment segregation". These are an
**exchange controls** track (X1 to X6). Outside traders and the operator bot use them the same
way; the bot gets nothing extra.

| Control | Today | Design in our API | Batch caveat | Slice; first failing check |
| --- | --- | --- | --- | --- |
| **Cancel on disconnect** | **missing** | REST has no connection to drop, so it is the cancel-after timer (X2, below), opt-in per key. When the push stream (1r slice C) ships, a key may also ask for cancel on the stream's loss | sealed orders are cancelled only after their outcome, unless filled | X2; `cancel_after_lapse_cancels_the_accounts_orders` |
| **Mass cancel** | **partly**: `DELETE /v1/orders` cancels the whole **account's** unsealed orders and queues cancels for sealed ones; the reply lists both (`http.rs:6070-6085`; `001-crypto-batch-demo.md:136-138`). One market, so per market is the same. Not per key, not per tag; a repeat is not idempotent (`001-api-and-accounts.md:426-435`) | X3: `?side=` filter; the reply also names orders already gone; per key and per client tag, and an idempotent `op` id, need orders and requests to carry a key or tag, a record format change, so they wait for that format | sealed orders: queued, as above | X3; `cancel_all_by_side_leaves_the_other_side` |
| **Drop copy** | **partly**: a `read` key (`keys.rs:25-32`) on the same account polls `GET /v1/history`, every record of the account in journal order, paged with no gaps (`001-api-and-accounts.md:398`, `:436-450`; rule 15, `001-crypto-batch-demo.md:463-467`) | X4: a typed event list `GET /v1/events?after=` over the same records (each order event and fill, its journal position as a gap-free sequence, replay from any position on the active chain, `off_chain` as in history); a consumer holds its own read key, independent of the trading key. Guarantee: complete and ordered for the account, at least once; the consumer drops repeats by position. Streaming later through 1r's push stream | an event shows only once the bucket holds it, so fills arrive about 1 s after the seal (`001-crypto-batch-demo.md:383-384`) | X4; `events_replay_equals_history_with_no_gap` |
| **Price collars per account** | **missing**; only the exchange's 10% band (`001-crypto-batch-demo.md:65-67`) | X5: `collar_percent` per account or per key, never looser than the band, set by an AAL2 session; checked in `fbx-api` against the published reference (PR #254) before the writer, so a refusal never reaches the journal: 409 `account_collar` | the reference used is at most one service step old (`specs/001zj-price-hints.md` section 4), so the writer's own band still applies after | X5; `account_collar_refuses_a_price_the_band_accepts` |
| **Pre-trade limits** | **exchange-wide only**: size, price range, value and open orders under rule version 2, journaled and signed by both operators (`001-crypto-batch-demo.md:37-41`); 20 requests a second per account (`001-api-and-accounts.md:336`) | X6: per account or per key, each only tighter: maximum order size, maximum notional, maximum open orders, maximum request rate, checked in `fbx-api` before the writer (409 `account_limit`, 429 `rate`). Maximum position per asset and an optional daily loss limit need the writer's state, so X6b checks them in the writer from limits carried by the request: a record format change, tier A | a position limit counts sealed orders as open, as funds do (`001-crypto-batch-demo.md:91-94`) | X6; `account_limit_refuses_an_order_over_the_set_size`; X6b later |
| **UAT and production segregation** | **partly**: `FBX_ENVIRONMENT` `local`, `certification` or `production` (`main.rs:474`); production refuses the faucet and key creation by page (`001-api-and-accounts.md:247-250`); every signature covers the journal's generation, so a request signed for one environment's journal is refused 401 `generation` on another's (`001-api-and-accounts.md:293-303`); separate hosts and key stores | X1: every answer carries `environment` beside `watermark` and `generation`; certification answers say test money; distinct base URLs listed in the guide; the CCXT adapter's `set_sandbox_mode(True)` ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) selects the certification URL and the adapter refuses any answer whose `environment` differs from the one chosen | none | X1; `every_answer_names_its_environment` |

Drop copy elsewhere: CME's is "a read-only interface that does not support order entry or
cancellation", sending acknowledgements, execution reports and fills
([CME FAQ](https://www.cmegroup.com/globex/trade-on-cme-globex/dropcopy-faq.html)); Coinbase
Exchange's FIX drop copy session receives "execution reports for all orders placed through any FIX
session or REST API associated with your API key"
([Coinbase](https://docs.cdp.coinbase.com/exchange/fix-api/drop-copy)). X4 matches both: read
only, every order event and fill, whatever placed it. Ours is per account, not per key.

**Who changes X5 and X6.** The account, through an AAL2 session only, never a trade key, so a
runaway program cannot loosen its own limits. Each change is a row in an append-only table in the
key store (who, when, old, new) and in the request log; journaling them is the same later format
change as X6b. If the settings cannot be read, orders are refused 503 `unavailable` with outcome
`not_applied`: fail closed.

### 7.1 X2: the cancel-after timer (the owner's hard gate)

- **Arm**: `POST /v1/orders/cancel-after {"timeout_ms": n}` with a `trade` key whose
  `cancel_after` option is on. The answer is `{armed_until}`, server time. Each call re-arms; `0`
  disarms. Bounds are `fbx-budget` constants: `CANCEL_AFTER_MIN_MS` 5,000, `CANCEL_AFTER_MAX_MS`
  600,000; outside them 400 `range`. Kraken's equivalent advises a call every 15 to 30 s with a
  60 s timeout ([Kraken](https://docs.kraken.com/api/docs/rest-api/cancel-all-orders-after)); the
  bot uses 30,000 ms, re-armed every 10,000.
- **Lapse**: the service loop checks deadlines each turn. A lapsed timer submits the account's
  cancel-all; its record carries `cause: "cancel_after"` and the key id. Orders carry no key, so
  it cancels the whole account. Adding `cause` is a record format change (tier A).
- **Sealed orders**: cancelled at once if unsealed; queued if sealed, applied after the outcome
  unless filled. So at most one batch can still fill.
- **Outage and restart**: the deadline is written to the key store before the arm is answered,
  and kept in memory. A restart loads every deadline, and any that lapsed while down fires before
  the first seal after the start. In a records outage the cancel waits, and no seal happens until
  it is taken. If the key store fails, arms are refused 503, and timers already in memory still
  lapse.
- **Checks (each fails first)**: arm 5,000 and stop: one `cancel_all` with the cause within the
  deadline plus one turn; a sealed order's queued cancel applies after its outcome; kill the
  server while armed, wait past the deadline, restart: the cancel precedes the first seal; a
  records outage across the deadline: the cancel precedes the first seal after it; re-arm extends;
  `0` disarms; a key without the option is refused 403 `scope`.

## 8. Slices and gates

Each slice starts only when its gates are merged on `main`. Sizes are builder estimates (S 1-2
days, M 3-5, L over 2 weeks). The exchange controls come first; the bot uses them as any client.

| # | Repo | Slice | Gates | Size |
| --- | --- | --- | --- | --- |
| X1 | exchange | `environment` in every answer | none | S |
| X2 | exchange | cancel-after timer, with the record field | none | L, tier A |
| X3 | exchange | mass cancel by side, fuller reply | none | S |
| X4 | exchange | drop copy event list | 1r slice A | S to M |
| X5 | exchange | account price collars | #254 | M |
| X6 | exchange | account pre-trade limits (per order, rate) | none | M |
| E1 | exchange | liquidity and operator lists, start refusals, `GET /v1/account`, disclosure, outside mid on the page | X1 | M |
| E2 | exchange | 24 h share | E1 | S |
| X6b | exchange | position and daily loss in the writer | a record format | L, tier A |
| C0 | ccxt | plan: draft 4 updated | this plan | S |
| C1 | ccxt | sync trading core, sandbox switch | X1, #246 | M |
| C2 | ccxt | async class, ccxt registration | C1 | S |
| C3 | ccxt | curves, ticker, trades, candles | 1r slices B and C | S to M |
| C4 | ccxt | bot, policy, limits through X5 and X6, stop | C1, X2, X5, X6, E1, #254, 1r slice A | M |
| C5 | ccxt | stop and dead-man drill, image and egress | C4, #255 | S to M |
| C6 | ccxt | guide, every control in it; its Python blocks run by `pytest-markdown-docs` ([repo](https://github.com/modal-labs/pytest-markdown-docs)) | C1, X1 to X6 | S |
| C7 | ccxt | soak | C4 | M |
| C8 | ccxt | run on the home server | C5, C7, #255 | S |
| C9 | ccxt | Freqtrade spike; upstream CCXT PR | C2, C3 | S; M to L |
| C10 | ccxt | Hummingbot spike, on demand | C3 | L |

The bot runs nowhere before X2 is merged and deployed (owner, 2026-11-30).

## 9. Checks (each fails before its code, with a planted counterexample)

All run against a real local exchange (`deploy/compose.yaml` at a pinned commit) with fake
Coinbase and Kraken books over TLS driven by a fixed seed. No mock of the exchange. The controls'
own checks are in section 7.

| Property | Input | Planted failure that must go red |
| --- | --- | --- |
| No book claimed | `has`; a clear, a no-trade and a hold | `fetchOrderBook` returning curves |
| Clearing-price effect | a seeded tester walks the price down 9% against the bot | a bot with policy rule 3 off: more than one clear outside 1% |
| One commitment per batch | the outside mid jumps inside a batch | a bot that cancels mid-batch |
| Off-market quotes | the fake books and the bot's log | a bot priced from our `reference` |
| Loss | a 20% gap in the fake books | a bot with the trigger off |
| Stop | quotes resting, one sealed, one place with its answer dropped by a proxy | revoke before cancel: the drill reports the orders left |
| Dead-man | the bot container killed, then the home line cut | no cancel within 30 s plus one outcome |
| 401, 429 | its key revoked; a second key on the account sending 25 a second | a bot that keeps quoting |
| Privilege | the built image and the container's network | an operator key file in the image; egress to the internal listener allowed |
| Alarms | each fault above | an alarm rule removed |
| Soak (C7) | 2,400 batches at 500 ms and 240 at 60,000 ms, seeded human-like orders | 95% of marketable orders (within 0.6% of `m`) fill within 2 batches near `m`; no breach |
| Freqtrade (C9) | its `test_ccxt_compat.py` ([repo](https://github.com/freqtrade/freqtrade/blob/develop/tests/exchange_online/test_ccxt_compat.py)) and a dry-run strategy at a pinned version | any failure keeps it unproven |

## 10. Hosting: a home server (owner, 2026-11-30)

The owner chose a home server (a DL380) over AWS, on his condition: "cancel-after timer must
protect from orders resting on exchange." So X2 is a hard gate. The pilot host is out: it holds
the exchange's secrets.

| | DL380 at home (chosen) | t4g.nano (not chosen) |
| --- | --- | --- |
| Money | no new bill | ≈ $7.36 a month: $3.07 instance, $0.64 for 8 GB gp3, $3.65 public IPv4 ([EC2](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ec2-ondemand-without-sec-sel/US%20East%20(N.%20Virginia)/Linux/index.json), [EBS](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ebs.json), [VPC](https://aws.amazon.com/vpc/pricing/)); traffic about 8 GB a month, under 100 GB free ([EC2 pricing](https://aws.amazon.com/ec2/pricing/on-demand/)) |
| Risks accepted | power, home line and CI reboots stop the bot; the box also holds CI secrets | n/a |
| Protection | X2 cancels within 30 s plus one outcome; K2 from the operator's laptop | same |
| Clock | chrony checked at start and each minute: signing allows 5 s (`001-api-and-accounts.md:313-315`), the mid 2 s; out of bounds, the bot stops | Amazon Time Sync |

The key file goes once over SSH into a root-only 0600 file, mounted read-only, outside the CI
runner's account. systemd restarts the container, which reconciles before quoting. Egress: the
public address, Coinbase, Kraken and NTP only.

## 11. Owner decisions (2026-11-30)

1. Policy (section 5) and limits (6.3): **approved**.
2. Host: **a home DL380**, with X2 as a hard gate (section 10).
3. Disclosure and the outside mid beside our reference: **agreed** (E1, E2).
4. CI access to fbx-exchange: **agreed**. fbx-custody uses a read-only deploy key in the secret
   `FBX_EXCHANGE_DEPLOY_KEY` (fbx-custody `.github/workflows/ci.yml:90`), so fbx-ccxt uses the
   same, which reaches that one repo only. The owner's steps:
   1. On his own machine: `ssh-keygen -t ed25519 -N "" -C fbx-ccxt-ci -f fbx-ccxt-ci`.
   2. fbx-exchange on GitHub → Settings → Deploy keys → Add deploy key: title `fbx-ccxt CI`, paste
      `fbx-ccxt-ci.pub`, leave "Allow write access" off.
   3. fbx-ccxt → Settings → Secrets and variables → Actions → New repository secret: name
      `FBX_EXCHANGE_DEPLOY_KEY`, paste the private file `fbx-ccxt-ci`.
   4. Delete both local files. Never paste the key in chat.

## 12. Risks

- The bot moves price in a thin market (section 5, "What remains").
- A home outage stops quoting; X2 removes its orders, sealed ones after their outcome.

## Codex review round 1 and rulings

Review: `~/claude/fbx-next/design-review-2026-11-18/plan-1zl-codex1.txt`. All eight accepted.

1. Price and conflicts (P1): false bound removed; policy, section 5.
2. Limits and stopping (P1): worst case and balance bound (6.3); cancel before revoke (6.5).
3. Gate and ordinary client (P1): fail-closed server lists, declared accounts, audit (6.1).
4. Order book (P1): `fetchOrderBook` false, curves as curves (section 4).
5. Funding (P2): both faucet modes, bot claims shown apart (6.4).
6. Delivery (P2): 500 ms and 60,000 ms cited and soaked; gates on merged slices (section 8).
7. Checks (P2): each with its input and a planted failure (section 9).
8. Hosting (P2): full comparison, secrets, restart, dead-man; a decision (section 10).

Owner decisions of 2026-11-30: section 11; controls: section 7.

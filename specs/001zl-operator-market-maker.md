# Plan 1zl: an operator market maker and the reference integration for systematic traders

Status: draft plan, round 2 (after Codex round 1), 2026-11-30. No code. Risk tier B: test money
only, but it touches rule 14 and a production start gate. Source: the owner's decision of
2026-11-29: run an operator market maker so the market shows depth, and "set it up using the
ccxt, or hummingbot, or other frameworks to enable showing how other systematic traders can be
onboarded". Read at fbx-exchange `origin/main` b1ebc784 and fbx-ccxt `origin/main` e53035c. No
cargo was run.

## 1. Two jobs

1. Give the pilot market honest, labelled test liquidity.
2. Be the reference integration: an outside trader connects with a standard framework and a
   short guide.

The conditions are Codex's market-data finding 1
(`~/claude/fbx-next/pilot-guide/design/market-data-codex1.txt:1276`), restated in plan 1zk open
decision 1 (`specs/001zk-page-design.md:542`, PR #253).

## 2. What exists today

**fbx-ccxt has no client code**: `git ls-tree -r --name-only origin/main` lists the README and
doc checks only. Its plan (draft 4, PR #2) was closed on 2026-11-11; branch `spec/ccxt-client`
keeps it. CI runs on `[self-hosted, dl380]` (`.github/workflows/docs.yml:13`).

| Need | State | Evidence |
| --- | --- | --- |
| Trading keys | **exists**: HMAC-SHA256; scopes `read`, `trade`, `withdraw` | `crates/fbx-api/src/signing.rs:76`, `:124`; `crates/fbx-api/src/keys.rs:25-32` |
| No withdrawal by default | **exists**: `withdraw` needs an IP range | `keys.rs:97` |
| Create, revoke | **exists**: page and `fbx-exchange key create/revoke` | `crates/fbx-api/src/http.rs:2399-2416`; `crates/fbx-api/src/main.rs:108` |
| Rate limits | **exists**: 20 a second per account, 100 per address | `specs/001-api-and-accounts.md:336-349` |
| Orders, cancel-all, open orders, balance, history, faucet | **exists** | `http.rs:2376-2398` |
| Idempotent place by `client_id` | **exists** | `specs/001-crypto-batch-demo.md:52-53` |
| Faucet paying listed assets only (`faucet_assets`) | **exists** in the writer; the pilot's terms must list it | `crates/fbx-server/src/book.rs:1898-1905`; `specs/001zb-pilot-custody-deploy.md:1185`, `:1298` |
| Typed 503, `outcome`, `Retry-After` | PR #246 | `001-api-and-accounts.md` item 6 on `feat/1zg-slice1` |
| `reference`, `accepted` in `/v1/markets` | PR #254 | `specs/001zj-price-hints.md` section 4 |
| Request log, ops alarms | PR #255 | `specs/001zj-pilot-ops-visibility.md` |
| One order, fills, time | **missing**; 1r slice A, PR #145 | `specs/001r-order-views.md` section 3 |
| Public `chain`, `batches`, `trades` | **missing**: specified, not routed | `001-api-and-accounts.md:392-394`; `http.rs:2374-2393` |
| Candles, ticker | **missing**; 1r slice C | 1r section 5 |
| Rule 14 label, production refusal, cancel-after timer | **missing** | `git grep -n -i liquidity -- crates deploy` finds nothing; rule at `001-crypto-batch-demo.md:443-446`, `:478-479` |

Trading keys are built, so they are not a dependency. The owner decided on 2026-11-29 that public
data is served without sign-in; the spec marks those routes "anyone" (`001-api-and-accounts.md:390-394`).
The seal interval: spec 1 says certification starts at 1 minute (`001-crypto-batch-demo.md:45-47`)
and the old cert host sets 60,000 ms (`deploy/aws/ansible/host.yml:131`); the pilot sets 500 ms
(`deploy/aws/compose.pilot.yaml:29`, `deploy/aws/ansible/pilot-phase.yml:173`). The bot reads
`seal_interval_ms` and never assumes one.

## 3. Build or buy (searched 2026-11-29)

| Option | Licence | Needs from us | Fit | Effort |
| --- | --- | --- | --- | --- |
| **CCXT**, own Python subclass | MIT ([LICENSE](https://raw.githubusercontent.com/ccxt/ccxt/master/LICENSE.txt)) | REST; "a subclass and override everything"; `has` marks each method true, `'emulated'` or false ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) | polling suits fixed seals | M |
| **CCXT**, in-tree | MIT | TypeScript in `ts/src`, "one PR per exchange" ([CONTRIBUTING](https://raw.githubusercontent.com/ccxt/ccxt/master/CONTRIBUTING.md)) | same | M to L |
| **Freqtrade** | GPLv3 ([LICENSE](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/LICENSE)) | the name in `ccxt.exchanges`, class from `ccxt.pro` or `ccxt.async_support` ([exchange_utils.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/exchange_utils.py)); `fetchOHLCV`, `fetchOrder`, and a book or ticker ([common.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/common.py)) | unverified: its pricing with no bid or ask | unproven |
| **Hummingbot** | Apache 2.0 ([LICENSE](https://raw.githubusercontent.com/hummingbot/hummingbot/master/LICENSE)) | its own connector, "WebSocket-based" ([CLOB](https://hummingbot.org/connectors/clob/)); no CCXT ([comparison](https://docs.ccxt.com/docs/comparisons/ccxt-vs-hummingbot)) | pure market making quotes off a book mid ([PMM](https://hummingbot.org/strategies/v1-strategies/pure-market-making/)), which we do not serve | L, unproven |
| **NautilusTrader** | LGPL-3.0 ([LICENSE](https://raw.githubusercontent.com/nautechsystems/nautilus_trader/develop/LICENSE)) | Rust clients, 10-phase guide ([adapters](https://nautilustrader.io/docs/latest/developer_guide/adapters/)) | possible | L |
| **Jesse** | MIT ([LICENSE](https://raw.githubusercontent.com/jesse-ai/jesse/master/LICENSE)) | fixed list ([exchanges](https://docs.jesse.trade/docs/supported-exchanges/)) | n/a | closed |

**Decision.** CCXT first, as `fbx-ccxt`, sync and async; the bot is a small strategy on it.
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

So generic strategies that need a live book or a bid and ask cannot run unchanged: Hummingbot's
pure market making, and any Freqtrade pricing on the book or bid/ask (unverified which settings
work). That is the honest answer for a sealed batch: a strategy must price from its own
reference or from past clears. The guide says so.

## 5. Operating policy for the operator bot (for the owner to approve)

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
- **Dead-man (E3)**: `POST /v1/orders/cancel-after {timeout}` for any account, like Kraken's
  "Dead Man's Switch" ([Kraken](https://docs.kraken.com/api/docs/rest-api/cancel-all-orders-after)).
  The bot refreshes it every 10 s with 30 s. If it lapses, the server journals an ordinary
  cancel-all for the account. Not during a records outage, when nothing fills.
- **Restart**: reconcile from its persistent log and history (step 3) before quoting.

The 503 protocol (PR #246) applies throughout: a place with an `unknown` outcome is resent only
with its `client_id`; an `unknown` cancel is never resent blind.

### 6.6 Journal, page and monitoring

- The journal holds every order, cancel, fill, claim and deposit (`001-api-and-accounts.md:436-440`).
  The bot's append-only log adds its config hash, each `m` used, each request and answer, each
  pause and stop.
- The page shows the disclosure, the outside mid beside our reference, and the bot's 24 h volume
  share to the nearest 10% with 20 clears or more (decision 3). No per-batch operator lots
  (`market-data-codex1.txt:1280`).
- Alarms (PR #255, exchange side): data from the journal, the request log and the exchange's own
  Coinbase fetch (rule 3, `001-crypto-batch-demo.md:68-70`): bot loss marked to that price; an
  order over `w` + 0.1% from it; divergence over 1%; any 401 or 429 on its key; no request for
  30 s with open orders.

## 7. Slices and gates

Each slice starts only when its gates are merged on `main`. Sizes are builder estimates (S 1-2
days, M 3-5, L over 2 weeks).

| # | Repo | Slice | Gates | Size |
| --- | --- | --- | --- | --- |
| E1 | exchange | label and operator lists, start refusals, `environment`, `GET /v1/account`, page disclosure | none | M |
| E3 | exchange | cancel-after timer | none | M |
| E2 | exchange | 24 h share, outside mid on the page | E1, decision 3 | S |
| C0 | ccxt | plan: draft 4 updated | this plan | S |
| C1 | ccxt | sync trading core | C0, #246 | M |
| C2 | ccxt | async class, ccxt registration | C1 | S |
| C3 | ccxt | curves, ticker, trades, candles | 1r slices B and C | S to M |
| C4 | ccxt | bot, policy, limits, stop | C1, E1, E3, #254, 1r slice A | M |
| C5 | ccxt | stop drill, image and egress | C4, #255 | S to M |
| C6 | ccxt | guide | C1 | S |
| C7 | ccxt | soak | C4 | M |
| C8 | ccxt | run on the pilot | C5, C7, #255, decision 2 | S |
| C9 | ccxt | Freqtrade spike; upstream CCXT PR | C2, C3 | S; M to L |
| C10 | ccxt | Hummingbot spike, on demand | C3 | L |

## 8. Checks (each fails before its code, with a planted counterexample)

All run against a real local exchange (`deploy/compose.yaml` at a pinned commit) with fake
Coinbase and Kraken books over TLS driven by a fixed seed. No mock of the exchange.

| Property | Input | Planted failure that must go red |
| --- | --- | --- |
| Signing, units, errors | published vectors (`001-api-and-accounts.md:324-332`), real answers | a wrong body hash |
| No book claimed | `has` and C3 fixture of a clear, a no-trade and a hold | `fetchOrderBook` returning curves |
| Clearing-price effect | seeded tester walks the price down 9% against the bot | a bot with rule 3 disabled: more than one clear outside 1% |
| One commitment per batch | outside mid jumps inside a batch | a bot that cancels mid-batch |
| Off-market quotes | the fake books and the bot's log | a bot priced from our `reference` |
| Loss | a 20% gap in the fake books | a bot with the trigger off |
| Stop | quotes resting, one sealed, one place with its answer dropped by a proxy | revoke before cancel leaves orders: the drill reports them |
| Dead-man | the bot container killed | no cancel within 30 s plus one outcome |
| 401, 429 | its key revoked; a second key on the account sending 25 a second | a bot that keeps quoting |
| Privilege | the built image and the container's network | an operator key file in the image; egress to the internal listener allowed |
| Alarms | each fault above, on the stack | an alarm rule removed |
| Guide | its Python blocks via `pytest-markdown-docs` ([repo](https://github.com/modal-labs/pytest-markdown-docs)) | a broken step |
| Soak (C7) | 2,400 batches at 500 ms and 240 at 60,000 ms, seeded human-like orders | 95% of marketable orders (within 0.6% of `m`) fill within 2 batches near `m`; no breach |
| Freqtrade (C9) | its `test_ccxt_compat.py` ([repo](https://github.com/freqtrade/freqtrade/blob/develop/tests/exchange_online/test_ccxt_compat.py)) and a dry-run strategy at a pinned version | any failure keeps it unproven |

## 9. Hosting and cost

The pilot host is out: it holds the exchange's secrets.

| | DL380 at home | t4g.nano, another region |
| --- | --- | --- |
| Money | no new bill | $0.0042 an hour ≈ $3.07, 8 GB gp3 $0.64, public IPv4 $0.005 an hour ≈ $3.65: ≈ $7.36 a month ([EC2](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ec2-ondemand-without-sec-sel/US%20East%20(N.%20Virginia)/Linux/index.json), [EBS](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ebs.json), [VPC](https://aws.amazon.com/vpc/pricing/); us-east-1 prices, the other region's to confirm) |
| Traffic | home line | about 8 GB a month out (6 requests a second × 0.5 KB, an estimate), under the 100 GB free ([EC2 pricing](https://aws.amazon.com/ec2/pricing/on-demand/)) |
| Uptime | power, line and CI reboots; CI secrets on the same box | a managed instance |
| Clock | chrony needed: signing allows 5 s (`001-api-and-accounts.md:313-315`), the mid 2 s | Amazon Time Sync |
| Monitoring | exchange-side alarms (6.6) | the same; basic instance metrics |

Either way: the key file is copied once over SSH into a root-only 0600 file and mounted
read-only; systemd restarts the container, which reconciles before quoting; E3 cancels if it
dies; K2 runs from the operator's laptop.

## 10. Owner decisions

1. **Approve section 5's policy and run the bot in certification** on 6.3's limits? Recommended:
   yes.
2. **Host**: a t4g.nano in a region other than the exchange's (≈ $7.36 a month), or a DL380 (no
   bill, home uptime, beside CI secrets)? Recommended: the t4g.nano.
3. **Disclosure**: the page line, the outside mid beside our reference, and the 24 h share?
   Recommended: yes.
4. **A fine-grained read token** for fbx-exchange as an fbx-ccxt Actions secret, for C1 onward?
   Recommended: yes.

## 11. Risks

- The bot moves price in a thin market (section 5, "What remains").
- The owner is a tester and will trade with it; the audit counts it and the page says so.
- No quotes while Coinbase or Kraken fails, on purpose.
- ccxt registration may break on a release; the upstream PR removes it.

## Codex review round 1 and rulings

Review: `~/claude/fbx-next/design-review-2026-11-18/plan-1zl-codex1.txt`. All eight accepted.

1. Price and conflicts (P1): the false bound is removed; policy section 5 with what remains.
2. Limits and stopping (P1): worst-case exposure and balance bound (6.3); cancel before revoke,
   outage, dead-man (6.5).
3. Gate and ordinary client (P1): server lists fail closed by environment and mainnet; operator
   accounts declared; audit; what cannot be proven (6.1).
4. Order book (P1): `fetchOrderBook` false, curves as curves, no bid or ask (section 4).
5. Funding (P2): both faucet modes, band relative to the start, bot claims shown apart (6.4).
6. Delivery (P2): 500 ms and 60,000 ms cited and soaked; gates on merged slices (section 7).
7. Checks (P2): each with its input and a planted failure (section 8).
8. Hosting (P2): full comparison, secrets, restart, dead-man; a decision (section 9).

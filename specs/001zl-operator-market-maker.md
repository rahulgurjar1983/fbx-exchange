# Plan 1zl: an operator market maker and the reference integration for systematic traders

Status: draft plan, round 4 (Codex rounds 1 and 2; owner decisions of 2026-11-30). No code. Tier
B for the bot; tier A for every journal change (section 7). Source: the owner's decision of
2026-11-29: run an operator market maker so the market shows depth, and "set it up using the
ccxt, or hummingbot, or other frameworks to enable showing how other systematic traders can be
onboarded". Read at fbx-exchange `origin/main` b1ebc784 and fbx-ccxt `origin/main` e53035c. No
cargo was run.

## 1. Two jobs

1. Give the pilot market honest, labelled test liquidity.
2. Be the reference integration: an outside trader connects with a standard framework and a
   short guide.

## 2. What exists today

**fbx-ccxt has no client code** (`git ls-tree -r --name-only origin/main`: README and doc checks).
Its plan, draft 4 (PR #2), was closed on 2026-11-11; branch `spec/ccxt-client` keeps it. CI runs
on `[self-hosted, dl380]` (`.github/workflows/docs.yml:13`).

| Exchange API | State | Evidence |
| --- | --- | --- |
| Trading keys: HMAC-SHA256, scopes `read`, `trade`, `withdraw` (IP range required); create, revoke | **exists** | `crates/fbx-api/src/signing.rs:76`, `:124`; `crates/fbx-api/src/keys.rs:25-32`, `:97`; `crates/fbx-api/src/http.rs:2399-2416`; `crates/fbx-api/src/main.rs:108` |
| Orders, cancel-all, open orders, balance, history, faucet; 20 requests a second per account | **exists** | `http.rs:2376-2398`; `specs/001-api-and-accounts.md:336-349` |
| Faucet paying listed assets only | **exists** in the writer; the pilot's terms must list it | `crates/fbx-server/src/book.rs:1898-1905`; `specs/001zb-pilot-custody-deploy.md:1185` |
| Typed 503 (PR #246); `reference`, `accepted` (PR #254); request log and alarms (PR #255) | in review | those PRs' plans |
| One order, fills, time (1r slice A, PR #145); public `chain`, `batches`, `trades`; candles, ticker | **missing** | `specs/001r-order-views.md`; `001-api-and-accounts.md:392-394`; absent from `http.rs:2374-2393` |
| Rule 14 label, production refusal | **missing** | `git grep -n -i liquidity -- crates deploy` finds nothing; `001-crypto-batch-demo.md:443-446`, `:478-479` |

Trading keys are built, so they are not a dependency. Public data is served without sign-in
(owner, 2026-11-29; "anyone", `001-api-and-accounts.md:390-394`). Seals: 60,000 ms on the old cert
host (`deploy/aws/ansible/host.yml:131`), 500 ms on the pilot (`deploy/aws/compose.pilot.yaml:29`);
the bot reads `seal_interval_ms`.

## 3. Build or buy (searched 2026-11-29)

| Option | Licence | Needs from us | Fit | Effort |
| --- | --- | --- | --- | --- |
| **CCXT**, own Python subclass | MIT ([LICENSE](https://raw.githubusercontent.com/ccxt/ccxt/master/LICENSE.txt)) | REST; "a subclass and override everything"; `has` marks each method true, `'emulated'` or false ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) | polling suits fixed seals | M |
| **CCXT**, in-tree | MIT | TypeScript in `ts/src`, "one PR per exchange" ([CONTRIBUTING](https://raw.githubusercontent.com/ccxt/ccxt/master/CONTRIBUTING.md)) | same | M to L |
| **Freqtrade** | GPLv3 ([LICENSE](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/LICENSE)) | the name in `ccxt.exchanges`, class from `ccxt.pro` or `ccxt.async_support` ([exchange_utils.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/exchange_utils.py)); `fetchOHLCV`, `fetchOrder`, and a book or ticker ([common.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/common.py)) | unverified: its pricing with no bid or ask | unproven |
| **Hummingbot** | Apache 2.0 ([LICENSE](https://raw.githubusercontent.com/hummingbot/hummingbot/master/LICENSE)) | its own connector, "WebSocket-based" ([CLOB](https://hummingbot.org/connectors/clob/)); no CCXT ([comparison](https://docs.ccxt.com/docs/comparisons/ccxt-vs-hummingbot)) | pure market making quotes off a book mid ([PMM](https://hummingbot.org/strategies/v1-strategies/pure-market-making/)), which we do not serve | L, unproven |
| **NautilusTrader** | LGPL-3.0 ([LICENSE](https://raw.githubusercontent.com/nautechsystems/nautilus_trader/develop/LICENSE)) | Rust clients, 10-phase guide ([adapters](https://nautilustrader.io/docs/latest/developer_guide/adapters/)) | possible | L |

**Decision.** CCXT first, as `fbx-ccxt`, sync and async; the bot is a small strategy on it. Jesse
takes no outside exchanges ([exchanges](https://docs.jesse.trade/docs/supported-exchanges/)).
Freqtrade (which also needs `fbx` registered in ccxt or merged upstream) and Hummingbot stay
unproven until pinned-version spikes pass (C9, C10). No WebSocket, so `watch*` is false.

## 4. What the adapter exposes, honestly

Nothing about the open batch is public (`001-crypto-batch-demo.md:346-351`). Outcomes publish at
"segment confirmed" (`:385-395`). Curves are cumulative (`:360-363`), not what remains after a clear.

| ccxt | Answer |
| --- | --- |
| `fetchOrderBook`, `fetchL2OrderBook` | **`has` false**: there is no current book |
| `fetch_batch_curves(limit)` (FBX only) | the newest confirmed batches' `D(p)` and `S(p)` as curves, with price, volume, result and outcome time; named historical |
| `fetchTicker` | `last` and 24 h figures from clears; `bid`, `ask` `None` |
| `fetchTrades` | trade reports, one per filled buy, `side` `None`; a correction is CANC plus AMND (`:440-441`) and replaces the report by transaction id |
| `fetchOHLCV` | `1m`, `1h`, `1d`; an interval with no clear has no candle |
| `fetchOrder`, `fetchMyTrades` | 1r slice A |
| markets, balance, orders, cancels | as draft 4 |

Strategies needing a live book or bid and ask (Hummingbot's pure market making; Freqtrade pricing
on them, unverified) cannot run unchanged; here a strategy prices from its own reference.

## 5. Operating policy for the operator bot (approved by the owner, 2026-11-30)

This is the exchange's core promise: everyone in a batch trades on the same terms.

1. **Operator ownership is disclosed.** The page and guide say the exchange runs a bot on test
   funds, priced from Coinbase and Kraken, which can set the batch price and may trade with
   staff.
2. **It never crosses the outside mid.** Bid ≤ `m(1 − w)`, ask ≥ `m(1 + w)`, `m` the outside mid.
3. **It withdraws on divergence.** If our reference is more than 1% from `m`, it cancels all and
   quotes again only once they are within 0.5%.
4. **One commitment per batch, for quote management.** It changes quotes only in a window
   starting 100 ms after a confirmed outcome, at most once per batch. To reprice, it never cancels
   inside a batch to dodge a fill. **Safety stops override this**: divergence (rule 3), a stale or
   split outside price, a limit trigger and the kill switch cancel at once. Each is logged with its
   cause, counted in the operator report, and the page says the bot may withdraw at once for
   safety. (Amended after Codex round 2; the owner to confirm.)
5. **No speed or location edge.** It runs off the exchange's host and region, over the public
   address, through the same limits as anyone.

**What remains.** In a thin market the bot moves price. A resting bot quote makes a tester's limit
the clearing price (rule 9 step 2, `001-crypto-batch-demo.md:226-229`, `:235-242`), anywhere in the
10% band (`:65-67`), and that clear is the reference for ten minutes (`:56-57`). Rule 3 withdraws
the bot past 1%, but nothing caps how many clears come first: a delayed confirmation, a fast
outside move or an unadmitted cancel leaves its quotes in. The bound is in size, not price: 2 ×
0.005 BTC per side per batch (6.3), and its balance. It sees outside moves before our reference
does; rule 4 removes the cancel edge, not the pricing edge. Staff can trade with it. Rule 9's
minimum resting share stays open (`:240-242`).

## 6. The bot

### 6.1 An ordinary client, and what can be proven

- `fbx_ccxt.maker` uses public routes and its own account's signed routes only.
- **Server gate** (E1): per-environment lists `FBX_CERT_LIQUIDITY_ACCOUNTS` and
  `FBX_OPERATOR_ACCOUNTS`. Start fails closed if either is malformed, if a liquidity account is
  not an operator account, or if the liquidity list is not empty in production (`main.rs:474`) or
  on a mainnet journal (`crates/fbx-server/src/book.rs:579`).
- **Bot gate**: it starts only if answers say `certification` or `local` (X1), its account is
  labelled (`GET /v1/account`, E1) and exactly one account is.
- **Cross-account trades**: a batch has no pairs (the exchange is the counterparty, `:168-171`),
  so a daily journal audit counts batches where the bot and another operator account filled on
  opposite sides. Rule 6 refuses self-trade inside the account (`:155-158`).
- **No privilege**: listed image files only, no exchange secret on the host, egress to the public
  address, Coinbase, Kraken and NTP only. **Cannot be proven**: that no person feeds it private
  information, or that staff hold no undeclared account. Those stay organisational controls.

### 6.2 Price source

Coinbase's BTC-USDT level-1 mid via ccxt `coinbaseexchange` (rule 3's book, `:56-61`), under 2 s
old; Kraken's ticker as a check. Over 0.5% apart or 5 s old: cancel and pause. It reads our
`reference` only for policy rule 3.

### 6.3 Exposure and limits

**Worst case.** Rule 6 reserves funds on acceptance (`001-crypto-batch-demo.md:155-157`), so the
bot never loses more than its account holds. Per side it keeps at most one live quote and one
order with a queued cancel or unknown outcome, 2 × 0.005 BTC; all can fill at their limits before
any stop. Gaps are unbounded.

| Setting | Default | From |
| --- | --- | --- |
| size | 0.005 BTC a side | ≈ 297 USDT at 59,460 (`specs/001zj-price-hints.md:13`) |
| width `w` | 0.5% | C7 measures it |
| inventory | no bid at start + 0.04 BTC, no ask at start − 0.04 | ±0.05 BTC worst case |
| loss trigger | 300 USDT marked to `m`, per UTC day | 0.05 × 10% × 59,460 ≈ 297 |
| requests | 6 a second, 10 peak | limit 20 |

The loss figure is a trigger, not a bound; the bound is the balance.

### 6.4 Funding

- With `faucet_assets` `["USDT"]` in the pilot's terms, a claim pays 10,000 USDT and BTC comes by
  testnet4 deposit to the bot's own address (`http.rs:2379`); otherwise a claim pays 0.1 BTC and
  10,000 USDT (`specs/001za-tester-funds-on-rails.md:16-21`) and the band is relative to that.
- One claim a UTC day, like anyone; the operator report shows the bot's faucet take apart from
  testers'. No operator grant exists (`001za-tester-funds-on-rails.md:35-37`) or is added.

### 6.5 Stopping

1. Stop quoting (SIGTERM, stop file, trigger, divergence).
2. Cancel-all with the bot's own key.
3. Resolve unknown places by `client_id` and queued cancels by the next outcome, until open orders
   are zero at a confirmed watermark ("no open orders", not "flat": inventory may remain).
4. Only then, if retiring the bot, revoke its key: revoking fences requests not yet admitted and
   cancels nothing (`001-api-and-accounts.md:251`).

- A sealed order's cancel applies after its outcome unless it filled (`001-crypto-batch-demo.md:124-127`).
- In a records outage cancels are refused (`001-api-and-accounts.md:484-487`) while a sealed batch
  can still fill; retry after `Retry-After`.
- Bot host gone: the operator runs `check/liquidity_stop.py` elsewhere with a second trade key,
  kept off the bot host, then steps 2 to 4.
- Dead-man: X2 (7.1), 30 s, re-armed every 10 s. Restart: step 3 before quoting.
- PR #246: an `unknown` place is resent only with its `client_id`; an `unknown` cancel never blind.

### 6.6 Journal, page and monitoring

- The journal holds every order, cancel, fill, claim and deposit (`001-api-and-accounts.md:436-440`);
  the bot's append-only log adds its config hash, each `m`, each request and answer, each stop.
- The page: the disclosure, the outside mid beside our reference, and the bot's 24 h share to 10%
  with 20 clears or more (owner, section 11). No per-batch operator lots (`market-data-codex1.txt:1280`).
- Alarms (PR #255), from the journal, the request log and the exchange's own Coinbase fetch
  (`001-crypto-batch-demo.md:68-70`): loss; an order over `w` + 0.1% off; divergence over 1%; a 401
  or 429; open orders with no request for 30 s.

## 7. Controls every systematic account gets

The owner, 2026-11-30: "I'd expect all systematic accounts want the following controls: cancel on
disconnect, mass cancellation of all their open orders, order and trade drop copy, configurable
price collars, configurable pre trade limits, uat and prod environment segregation". Later that
day he added flood protection (7.5). These are an **exchange controls** track, X1 to X7; outside
traders and the bot use them alike.

**State.** Every control that decides an order's fate (X2, X3, X5, X6) lives in the journal and is
decided by the writer in the same serialized step that takes the order, so replay reproduces it
and nothing races it; the key store decides nothing. That needs **record format 3**, which format 2
names for control events (`specs/001c-record-format-2.md:280`), with a `format_upgrade` path. Every
such slice is **tier A**.

| Control | Today | Design; state; takes effect | Batch caveat | Slice |
| --- | --- | --- | --- | --- |
| Cancel on disconnect | **missing** | REST has no connection, so it is the timer (7.1), opt-in per key; stream loss later; journal, from the arm | a sealed order's cancel applies after its outcome unless filled (`001-crypto-batch-demo.md:124-127`) | X2 |
| Mass cancel | **partly**: `DELETE /v1/orders`, the whole account, one market; queues cancels for sealed orders; reply lists both (`http.rs:6070-6085`; `001-crypto-batch-demo.md:136-138`); no side, key or tag; a repeat is not idempotent (`001-api-and-accounts.md:426-435`) | `side` and `key` filters, an `op` id whose repeat returns the first answer; the reply lists orders already gone; journal, at the record | as above | X3 |
| Drop copy | **partly**: a `read` key polls `GET /v1/history` (`001-api-and-accounts.md:398`, `:436-450`; `http.rs:6898`) | 7.3; derived from the journal | rule 13's moment | X4 |
| Price collar | **missing**; only the 10% band (`001-crypto-batch-demo.md:65-67`) | `collar_bp` (7.2); journal, from the settings record; 409 `account_collar` | against the reference the writer uses for the band in that step (`:68-70`) | X5 |
| Pre-trade limits | **exchange-wide only**: rule version 2 limits (`001-crypto-batch-demo.md:37-41`); 20 requests a second (`001-api-and-accounts.md:336`) | account and key ceilings (7.2); 409 `account_limit` | sealed orders count as open (`001-crypto-batch-demo.md:91-94`) | X6 |
| UAT and production | **partly**: `FBX_ENVIRONMENT` (`main.rs:474`); production refuses the faucet and page keys (`001-api-and-accounts.md:247-250`); the signed generation (`:293-303`) does **not** segregate keys: the secret's holder can sign for the other journal's public generation | 7.4 | none | X1 |
| Flood protection | **partly** | 7.5 | none | X7 |

### 7.1 X2: the cancel-after timer (the owner's hard gate)

The timer belongs to the **account**: one armed deadline at a time, arm sequence `a` only rising.

| Step | Rule |
| --- | --- |
| Arm | `POST /v1/orders/cancel-after {"timeout_ms": n}` from any `trade` key of the account with the `cancel_after` option, or an AAL2 session; a key arms only its own account. The writer journals `timer_armed {account, a, key, deadline}`, `deadline` = the record's timestamp + `n`. `fbx-budget` bounds `CANCEL_AFTER_MIN_MS` 5,000 and `CANCEL_AFTER_MAX_MS` 600,000, else 400 `range`. `n = 0` journals `timer_disarmed {account, a, key}`. Answer `{a, deadline}` once the record is in the bucket |
| Supersession | each arm or disarm replaces the one before; only the newest arm can lapse |
| Lapse | at each writer step, and always before writing a seal, the writer compares the newest arm's `deadline` with the timestamp it is about to stamp, `T`. If `T ≥ deadline` it journals `timer_lapsed {account, a, at: T}` and, in the same transaction, the account's cancel-all with `cause: "cancel_after"`. An arm or disarm journaled before that step wins |
| Scope | every open order accepted before the `timer_lapsed` record; an order after it is never touched by that `a` |
| Seal fence | a deadline at or before a scheduled seal lapses before that seal's record |
| Time | the writer's clock that stamps every record and is journaled in clock samples (`001-api-and-accounts.md:477-481`). In a clock fault no seal happens (`001-crypto-batch-demo.md:47-49`), lapses are still taken, as cancels are, and marked time uncertain (`:423-430`) |
| Outage, failover | in a records outage no request is taken (`001-api-and-accounts.md:484-487`), but a sealed batch can still reach its outcome. On resume every due lapse is journaled first, ahead of that account's queued requests and before any new order or seal. A new writer under the lease rebuilds deadlines from the journal only |
| Replay | applies `timer_lapsed` as journaled and checks its `a` is the newest arm before it and `at ≥ deadline`; it never reads a clock. A missing or early lapse fails replay |
| Sealed orders | their cancels are queued and apply after the outcome unless filled |

**Checks, red first:** arm 5,000 and stop: a lapse before the next seal past the deadline; B's
arm supersedes A's; a re-arm a step early wins; an order after a lapse survives; failover past the
deadline: the lapse precedes the first seal; an outage with a sealed batch: it may fill, then the
lapse comes first; replay without the lapse fails; a key without the option gets 403 `scope`.

### 7.2 X5 and X6: account settings

- **Record**: `account_settings {account, version, collar_bp, max_lots, max_notional,
  max_open, max_btc_held, max_rate, keys: {key: {same fields}}}`, version rising, journaled by the writer
  on a change from an AAL2 session only. A trade key cannot loosen its own limits.
- **Ceilings**: each account value may only be tighter than the exchange's rule-version limit; each
  key value only tighter than its account's. Orders carry the key id (format 3) so the writer
  knows which key ceiling applies.
- **Effect**: from the record's position. The writer checks at admission, in the same step that
  writes the order: collar against the reference it uses for the band; `max_open` counting
  unsealed and sealed orders; `max_btc_held` = BTC held plus every open buy's lots plus this
  order's, so the worst case, all buys filled, stays within it.
- **Fail closed**: an account with an unreadable or invalid settings record takes no order.
- **Later plan**: a daily loss limit needs a mark price, valuation of reserved funds and a reset
  rule; it is not in this plan.

### 7.3 X4: drop copy

- `GET /v1/events?after=<n>&limit=`, any key of the account, `read` enough. Each event is one of the
  account's records with `n`, the account's own sequence (1, 2, 3 in journal order on the active
  chain, derived, gap-free), and `id`, its journal position, stable.
- **Published** only at or below the safe watermark `W`: the newest position up to which every
  record is covered by a journaled "segment confirmed" (rule 13, `001-crypto-batch-demo.md:385-395`).
  So a later event never comes before an earlier withheld fill. Each page returns `W`.
- **Delivery**: at least once; `after` exclusive; repeats dropped by `id`; an orphaning recovery
  answers `off_chain`, as history does.
- **Seen**: only the key's account's records (orders, requests, fills, fees, balances, claims,
  deposits, settings, timer records); no other account, no curves.
- **Retention**: from the account's first record while the journal is kept (7 years in production,
  `001-crypto-batch-demo.md:717`).

Like CME's, "a read-only interface"
([CME](https://www.cmegroup.com/globex/trade-on-cme-globex/dropcopy-faq.html)), and Coinbase's,
covering orders from any route ([Coinbase](https://docs.cdp.coinbase.com/exchange/fix-api/drop-copy));
ours is per account. Streaming later via 1r's push stream.

### 7.4 X1: environment segregation

- **Separate stores by deployment**: each environment's `fbx-api` has its own database and master
  key; the deploy check fails if two environments name the same database host or key file.
- **The key carries its environment**: new key ids start with a tag (`t` certification, `p`
  production, `l` local; none a hex digit) plus 31 hex, and the signed message gains a seventh
  field, the environment name. A tag or signed environment not the server's own is refused 401
  `environment` before lookup. Production accepts only this form.
- Every answer carries `environment`; certification answers say test money. The adapter's
  `set_sandbox_mode(True)` ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md))
  picks the certification URL and refuses another environment's answers.
- **Check, red first**: a certification key re-signed with production's generation and
  `production` is refused in production.

### 7.5 X7: flood protection and rate limits

The owner, 2026-11-30: "One more control - denial of service control. At the server level, we
must protect against a single client sending a flood of packets. The client may want to set
tighter limits for themselves."

| Layer | Today | Missing; design |
| --- | --- | --- |
| Network, connections | AWS Shield Standard, "at no extra cost", layers 3 and 4 ([Shield](https://aws.amazon.com/shield/)); security group: 80 and 443 open, 22 to the operator (`deploy/aws/terraform/main.tf:27-48`); Caddy 2.10.2 defaults: headers 16 KiB, header read 1 m, idle 5 m, no body or write timeout ([options](https://caddyserver.com/docs/caddyfile/options)); `deploy/aws/Caddyfile.pilot.j2` sets none | Caddy `timeouts` (read_header 5 s, read_body 10 s, write 30 s, idle 60 s), `max_header_size` 8 KiB, a `/v1` body limit; connections per address (64) and new-connection rate by `nftables` on the host, since Caddy has no such setting. A volumetric flood fills one small host's link whatever we do: decision 5 |
| Per address, before auth | 100 signed requests a second per address (`001-api-and-accounts.md:347-349`); sign-in limits (`:350-375`) | the same bucket for unsigned public reads. Build or buy: Caddy's rate limiter is "not an official repository" and needs an `xcaddy` build ([caddy-ratelimit](https://github.com/mholt/caddy-ratelimit)), against our pinned binary, so it stays in `fbx-api`, which has the buckets (`http.rs:4744-4753`) |
| Per key and account | 20 a second per account (`001-api-and-accounts.md:336-339`), 429 `rate` | `Retry-After` on 429; key buckets inside the account's |
| Orders | 200 open orders per account (`001-crypto-batch-demo.md:35`); a due seal waits for at most one queued request (`REQUESTS_PER_TURN`, `crates/fbx-budget/src/lib.rs:58-60`), so no flood holds a seal back; one first-come queue of 1,024 for everyone (`:61-62`; `http.rs:1989`) | no batch has an order capacity, so there is no "full batch" rule; account limits bound each account. Missing: fairness in the shared queue, one slot per account at a time (round robin), so one account's flood cannot delay another's admission. Order-to-fill ratios: reported daily, not enforced |

- **Never** keyed only on the address (shared addresses) or only on the key (unauthenticated
  floods): both buckets stay.
- **Client-set**: `max_rate` per account and per key in the 7.2 settings, only tighter; checked in
  `fbx-api` from the newest journaled settings (it decides no order's fate); refused 429
  `account_rate`, distinct from `rate`.
- **Checks, red first**: one client floods (signed at 10 times its limit, unsigned at 10 times the
  address limit, from 64 keys) while another places one order a second: its admission p99 stays
  under 250 ms, its fills match an unflooded run, the flooder gets typed 429s, no seal is skipped;
  a slow header is cut at 5 s; a 65th connection is refused. No bound is widened.

## 8. Slices and gates

A slice starts when its gates are merged on `main`. Sizes are estimates (S 1-2 days, M 3-5, L
over 2 weeks). Controls come first; the bot uses them as any client.

| # | Repo | Slice | Gates | Tier, size |
| --- | --- | --- | --- | --- |
| X1 | exchange | environment in answers, tagged keys, signed environment, separate stores | none | A, M |
| F3 | exchange | record format 3: timer, settings, `cancel_all` filters, key on orders, upgrade path | X1 | A, L |
| X2 | exchange | cancel-after timer | F3 | A, L |
| X3 | exchange | mass cancel by side and key, `op` id | F3 | A, S |
| X5, X6 | exchange | account and key settings in the writer | F3, #254 | A, M |
| X4 | exchange | drop copy | 1r slice A | B, S to M |
| X7 | exchange | Caddy and host limits, public-read bucket, `Retry-After` on 429, fair queue, client rate | X6 | B, M |
| E1, E2 | exchange | liquidity lists, refusals, disclosure, outside mid; 24 h share | X1 | B, M; S |
| C0 to C3 | ccxt | plan; core with sandbox; async and registration; market data | X1, #246; 1r B and C for C3 | B, S to M each |
| C4 | ccxt | bot, using X2, X5, X6 like any client | C1, X2, X5, X6, E1, #254, 1r A | B, M |
| C5 | ccxt | stop and dead-man drill, image, egress | C4, #255 | B, S to M |
| C6 | ccxt | guide covering X1 to X7, run by `pytest-markdown-docs` ([repo](https://github.com/modal-labs/pytest-markdown-docs)) | C1, X1 to X7 | B, S |
| C7 | ccxt | soak | C5 | B, M |
| C8 | ccxt | run on the home server | C7, #255 | B, S |
| C9, C10 | ccxt | Freqtrade spike and upstream CCXT PR; Hummingbot spike on demand | C2, C3 | B, S to L |

The bot runs nowhere before X2 is merged and deployed (owner, 2026-11-30).

## 9. Checks (each fails before its code, with a planted counterexample)

Against a real local exchange (`deploy/compose.yaml`, pinned) and seeded fake Coinbase and Kraken
books over TLS; no mock. Control checks are in section 7.

| Property | Input | Planted failure that must go red |
| --- | --- | --- |
| Price effect | a seeded tester walks the price down 9% | a bot with policy rule 3 off still quoting past 1% |
| One commitment per batch | the outside mid jumps inside a batch | a bot that cancels mid-batch |
| Off-market quotes | the fake books and the bot's log | a bot priced from our `reference` |
| Loss | a 20% gap in the fake books | a bot with the trigger off |
| Stop | resting and sealed quotes; a place whose answer a proxy drops | revoke before cancel leaves orders, reported |
| Dead-man | the bot container killed, then the home line cut | no cancel within 30 s plus one outcome |
| 401, 429 | key revoked; a second key sending 25 a second | the bot keeps quoting |
| Privilege | the built image and the container's network | an operator key file in the image; egress to the internal listener allowed |
| Alarms | each fault above | an alarm rule removed |
| Race: lapse, re-arm | a re-arm one step before and one after the deadline | a lapse cancels an order after a later arm |
| Race: settings, admission | a tightening between two places in one turn | the second admitted under the old limit |
| Race: open-order limit | 20 concurrent places at `max_open` − 1 | more than one admitted |
| Soak (C7) | 2,400 batches at 500 ms, 240 at 60,000 ms, seeded orders | under 95% of marketable orders (within 0.6% of `m`) filled within 2 batches, or a breach |
| Freqtrade (C9) | `test_ccxt_compat.py` ([repo](https://github.com/freqtrade/freqtrade/blob/develop/tests/exchange_online/test_ccxt_compat.py)), a pinned dry run | any failure: unproven |

## 10. Hosting: a home server (owner, 2026-11-30)

The owner chose a home DL380 over AWS, on his condition: "cancel-after timer must protect from
orders resting on exchange." So X2 is a hard gate. The pilot host is out: it holds the exchange's
secrets.

| | DL380 at home (chosen) | t4g.nano (not chosen) |
| --- | --- | --- |
| Money | no new bill | ≈ $7.36 a month ([EC2](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ec2-ondemand-without-sec-sel/US%20East%20(N.%20Virginia)/Linux/index.json) $3.07, [EBS](https://b0.p.awsstatic.com/pricing/2.0/meteredUnitMaps/ec2/USD/current/ebs.json) $0.64, [IPv4](https://aws.amazon.com/vpc/pricing/) $3.65); about 8 GB traffic, under 100 GB free ([EC2](https://aws.amazon.com/ec2/pricing/on-demand/)) |
| Risks accepted | power, home line and CI reboots stop it; CI secrets on the same box | n/a |
| Clock | chrony checked each minute (signing allows 5 s, `001-api-and-accounts.md:313-315`; the mid 2 s); out of bounds, it stops | Amazon Time Sync |

Both: the key file goes once over SSH into a root-only 0600 file, mounted read-only, outside the CI
runner's account; systemd restarts the container, which reconciles first; X2 and K2 cover a dead
host.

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
5. **Open: an upstream flood service** (7.5), not built here: Cloudflare Free, $0 with "Unmetered
   DDoS Protection", or Pro, $20 a month yearly ([Cloudflare](https://www.cloudflare.com/plans/network-cdn/)),
   which terminates TLS and so sees every request; or AWS WAF, $5 a web ACL, $1 a rule a month,
   $0.60 a million requests ([WAF](https://aws.amazon.com/waf/pricing/)), behind CloudFront or a
   load balancer. Recommended: Shield Standard only in certification; decide before real money.

The owner switched off paid secret scanning on the old repo (verified off 2026-11-30); nothing here
depends on it.

## 12. Risks

- The bot moves price in a thin market (section 5, "What remains").
- A home outage stops quoting; X2 removes its orders, sealed ones after their outcome.
- Record format 3 is large: X2, X3, X5 and X6 wait on it.

## Codex review round 1 and rulings

`plan-1zl-codex1.txt`, all eight accepted: 1 price (section 5); 2 limits and stopping (6.3, 6.5); 3
gates (6.1); 4 no book (4); 5 funding (6.4); 6 delivery (8); 7 checks (9); 8 hosting (10).

## Codex review round 2 and rulings

`plan-1zl-codex2.txt`, all eight accepted:

1. Timer ordering (P1): account timer, rising `a`, newest arm lapses, scope by position (7.1).
2. Timer outage (P1): sealed batches can fill; lapses first on resume (7.1, 6.5).
3. Timer replay (P1): all timer records journaled; format 3, tier A (7.1).
4. Settings (P1): journaled ceilings checked in the writer; daily loss to a later plan (7.2).
5. Drop copy (P1): per-account sequence, safe watermark, retention, scope (7.3).
6. Environments (P2): separate stores, tagged keys, signed environment (7.4).
7. Fairness and stops (P2): safety stops override; bound in size (5).
8. Tiers and gates (P2): tier A for journal changes; gates; races (8, 9).

Owner decisions of 2026-11-30: section 11; X7 added the same day.

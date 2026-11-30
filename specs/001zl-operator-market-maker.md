# Plan 1zl: an operator market maker and the reference integration for systematic traders

Status: draft plan, round 5 (Codex rounds 1 to 3; owner decisions of 2026-11-30). No code. Tier
B for the bot; tier A for anything that touches signing, the journal or replay (section 9).
Source: the owner, 2026-11-29: run an operator market maker so the market shows depth, and "set
it up using the ccxt, or hummingbot, or other frameworks to enable showing how other systematic
traders can be onboarded". Read at fbx-exchange `origin/main` b1ebc784 and fbx-ccxt `origin/main`
e53035c. No cargo was run. "Spike" marks a third-party answer pinned on 2026-11-30.

## 1. Two jobs

Give the pilot honest, labelled test liquidity, and be the reference integration: an outside
trader connects with a standard framework and a short guide.

## 2. What exists today

**fbx-ccxt has no client code** (`git ls-tree -r --name-only origin/main`: README and doc
checks); its closed plan (PR #2) is on branch `spec/ccxt-client`.

| Exchange API | State | Evidence |
| --- | --- | --- |
| Trading keys (HMAC-SHA256; `read`, `trade`, `withdraw`) | **exists** | `crates/fbx-api/src/signing.rs:76`; `keys.rs:25-32`; `http.rs:2399-2416` |
| Orders, cancel-all, open orders, history, faucet; 20 requests a second per account | **exists** | `http.rs:2376-2398`; `specs/001-api-and-accounts.md:336-349` |
| Typed 503 (#246); `reference` (#254); request log and alarms (#255) | in review | those PRs |
| One order, fills (1r slice A, #145); public `batches`, `trades`; candles | **missing** | `specs/001r-order-views.md` |
| Rule 14 liquidity label | **missing** | `git grep -n -i liquidity -- crates deploy` finds nothing |

Seals: 500 ms on the pilot (`deploy/aws/compose.pilot.yaml:29`).

## 3. Build or buy (searched 2026-11-29 and 2026-11-30)

| Option | Licence | Fit | Effort |
| --- | --- | --- | --- |
| **CCXT**, own Python subclass | MIT ([LICENSE](https://raw.githubusercontent.com/ccxt/ccxt/master/LICENSE.txt)) | REST; `has` marks each method true, `'emulated'` or false ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) | M |
| **Freqtrade** | GPLv3 | needs a book or ticker ([common.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/common.py)) | unproven |
| **Hummingbot** | Apache 2.0 | own WebSocket connector ([CLOB](https://hummingbot.org/connectors/clob/)), quotes off a book mid | L, unproven |

**Decision.** CCXT first, as `fbx-ccxt`; the bot is a small strategy on it. Freqtrade and
Hummingbot stay unproven until pinned spikes pass (C9, C10). **Controls** follow standards: the
timer is Kraken's `CancelAllOrdersAfter` ("timeout" in seconds, "0" turns it off, all orders
cancelled on lapse, then off until a new timeout;
[Kraken](https://docs.kraken.com/api/docs/rest-api/cancel-all-orders-after)); flood limits use
Caddy's own options and nftables (7.6), no custom proxy build.

## 4. What the adapter exposes, honestly

Nothing about the open batch is public (`001-crypto-batch-demo.md:346-351`); outcomes publish at
"segment confirmed" (`:385-395`).

| ccxt | Answer |
| --- | --- |
| `fetchOrderBook` | **`has` false**: there is no current book |
| `fetch_batch_curves(limit)` (FBX only) | confirmed batches' cumulative `D(p)` and `S(p)`, named historical |
| `fetchTicker` | `last` and 24 h figures from clears; `bid`, `ask` `None` |
| `fetchTrades`, `fetchOHLCV` | trade reports (`side` `None`); candles only where a clear happened |
| `fetchOrder`, `fetchMyTrades` | 1r slice A |

## 5. Operating policy for the operator bot (approved by the owner, 2026-11-30)

1. **Ownership is disclosed.** The page and guide say the exchange runs a bot on test funds,
   priced from Coinbase and Kraken, which can set the batch price and may trade with staff.
2. **It never crosses the outside mid.** Bid ≤ `m(1 − w)`, ask ≥ `m(1 + w)`.
3. **It withdraws on divergence.** If our reference is more than 1% from `m`, it cancels all and
   quotes again only within 0.5%.
4. **One commitment per batch.** It changes quotes only from 100 ms after a confirmed outcome, at
   most once per batch, and never cancels inside a batch to dodge a fill. **Safety stops may
   cancel at once** (divergence, a stale or split outside price, a limit trigger, the kill
   switch); each is logged and counted, and the page says so.
5. **No speed or location edge.** It runs off the exchange's host, through the public address and
   the same limits as anyone.

**What remains.** In a thin market the bot moves price: a resting bot quote can make a tester's
limit the clearing price (rule 9, `001-crypto-batch-demo.md:226-242`) anywhere in the 10% band
(`:65-67`). The bound is in size: 2 × 0.005 BTC per side per batch, and its balance. Rule 4
removes the cancel edge, not the pricing edge.

## 6. The bot

### 6.1 An ordinary client

- `fbx_ccxt.maker` uses public routes and its own account's signed routes only.
- **Server gate** (E1): lists `FBX_CERT_LIQUIDITY_ACCOUNTS` and `FBX_OPERATOR_ACCOUNTS`; start
  fails closed if either is malformed, a liquidity account is not an operator account, or the
  liquidity list is not empty in production (`main.rs:474`) or on a mainnet journal
  (`crates/fbx-server/src/book.rs:579`).
- **Bot gate**: it starts only in `certification` or `local` (X1), as the one labelled account
  (E1), with its X2 timer armed.
- **Cross-account trades**: a daily audit counts batches where the bot and another operator
  account filled on opposite sides.
- **No privilege**: no exchange secret on its host; egress to the public address, Coinbase, Kraken
  and NTP only. That no person feeds it private information stays an organisational control.

### 6.2 Price source

Coinbase's BTC-USDT mid (ccxt `coinbaseexchange`), under 2 s old, checked against Kraken's
ticker. Over 0.5% apart or 5 s old: cancel and pause.

### 6.3 Exposure and limits

Rule 6 reserves funds on acceptance (`001-crypto-batch-demo.md:155-157`), so the bot never loses
more than its account holds. Per side: one live quote and at most one order pending.

| Setting | Default | From |
| --- | --- | --- |
| size | 0.005 BTC a side | ≈ 297 USDT at 59,460 (`specs/001zj-price-hints.md:13`) |
| width `w` | 0.5% | C7 measures it |
| inventory | ±0.04 BTC from start | ±0.05 BTC worst case |
| loss trigger | 300 USDT marked to `m`, per UTC day | 0.05 × 10% × 59,460 ≈ 297 |
| requests | 6 a second, 10 peak | limit 20 |

These limits live in the bot until the format 3 plan (section 8).

### 6.4 Funding

One faucet claim a UTC day, like anyone (`specs/001za-tester-funds-on-rails.md:16-21`); BTC by
testnet4 deposit when the faucet pays only USDT. No operator grant; the report shows the bot's take.

### 6.5 Stopping

1. Stop quoting (SIGTERM, stop file, trigger, divergence).
2. Cancel-all with the bot's own key.
3. Resolve unknown places by `client_id` and queued cancels by the next outcome, until no orders
   are open at a confirmed watermark.
4. Only then, if retiring, disarm X2 and revoke the key: revoking cancels nothing
   (`001-api-and-accounts.md:251`).

Dead-man: X2 at 30 s, re-armed every 10 s, a heartbeat well inside the timeout as Kraken
advises. Host gone: the timer cancels; the operator can also run `check/liquidity_stop.py`
elsewhere with a second trade key.

### 6.6 Page and monitoring

The page shows the disclosure, the outside mid beside our reference, and the bot's 24 h share.
The bot logs each `m`, request, answer and stop. Alarms (#255): loss; an order over `w` + 0.1%
off; divergence over 1%; a 401 or 429; a lapse.

## 7. Controls every systematic account gets

The owner, 2026-11-30: "cancel on disconnect, mass cancellation of all their open orders, order
and trade drop copy, configurable price collars, configurable pre trade limits, uat and prod
environment segregation", and "denial of service control. At the server level, we must protect
against a single client sending a flood of packets. The client may want to set tighter limits for
themselves."

**Rule.** A control ships here only if it changes no record. A `cancel_all` holds exactly
`cancelled` and `queued` (`crates/fbx-journal/src/kinds.rs:771-776`); an `order_accepted` holds no
key (`kinds.rs:711-714`).

| Control | Today | Here, no format change | Format 3 plan |
| --- | --- | --- | --- |
| Cancel on disconnect | missing | X2 timer (7.1) | journaled lapse origin |
| Mass cancel | whole account; `op` refused (`http.rs:5604-5611`) | X3: `op` in the key store (7.2) | by side, key or tag |
| Drop copy | history by position | X4 (7.3) | none |
| UAT and production | `FBX_ENVIRONMENT` only | X1 (7.4) | none |
| Price collar | the 10% band only | client-side in the adapter | X5 |
| Pre-trade limits | exchange-wide (`001-crypto-batch-demo.md:37-41`) | X6a: per-key rate and order size (7.5) | X6, X6b |
| Flood | per-address and per-account buckets | X7 (7.6) | none |

### 7.1 X2: the cancel-after timer (the owner's hard gate)

**Shape.** The timer is an automated client of the exchange. Its state is in the key store, the
API's Postgres database (`FBX_KEYS_URL`, `main.rs:8`), which holds keys, accounts and key
addresses (`crates/fbx-api/migrations/V1` to `V9`) but no limits: those are journaled. A lapse is
one ordinary cancel-all through the normal admission path; the journal records only that.

**Why replay stays exact.** Replay turns a `cancel_all` record into `Request::CancelAll(account)`
(`crates/fbx-server/src/replay.rs:918`), runs it, and the records written must equal the
journal's "field for field and hash for hash" (`replay.rs:19-24`). The engine's `cancel_all`
reads only its own live orders (`crates/fbx-core/src/engine.rs:756-780`). So a lapse replays like
any client's cancel-all: no timer logic, no outside state.

**Store.** Migration `V10__cancel_after.sql`: `cancel_after (account PK, arm, state, deadline,
timeout_ms, op, key)` and `cancel_after_event (account, arm, kind, key, op, at, position)`. Each
write passes the key store's fence, so a process that lost the writer lease cannot arm or lapse
(`keys.rs:495-529`). The timer has its own connection: the key table's one client is behind a
mutex every signed request's nonce uses (`keys.rs:369-373`).

**Request.** `POST /v1/orders/cancel-after {"timeout_ms": n, "expect": a, "op": "<32 hex>"}`
from any `trade` key or trade session of the account; `expect` is the arm number last seen (0
at first). `CANCEL_AFTER_MIN` 5,000 ms and `CANCEL_AFTER_MAX` 600,000 ms (proposed, `fbx-budget`).
The row commits before the answer.

| Case | Answer |
| --- | --- |
| `n` in range, `expect` = arm | 200 `{arm: a+1, state: "armed", deadline, timeout_ms}` |
| `n` = 0, `expect` = arm | 200 `{arm: a+1, state: "disarmed"}` |
| the newest change's `op` again, same body | its first answer, no change |
| same `op`, other body | 409 `op_conflict` |
| `expect` ≠ arm | 409 `arm_stale` with the row; after a lapse 409 `timer_lapsed` with its position |
| bad `n` or no `expect` | 400 `range` or `body` |
| a `read` key | 403 `scope` |
| a new arm with `TIMER_ACCOUNTS_MAX` armed | 409 `timer_full` |
| time untrusted | 503 `clock` for an arm; a disarm is taken |
| key store down | 503 `key_store`; resend with the same `op` |

`GET /v1/orders/cancel-after` returns the row. A delayed retry cannot replace a newer change:
its `expect` is stale. Arms count in the account's 20 a second.

**The rule in six lines.**

1. A deadline runs on the process's monotonic clock; the store also keeps it on the trusted wall clock.
2. When due, the timer task moves the row `armed` → `lapsing` (arm + 1) by compare-and-set on the arm.
3. A re-arm committed first wins; a lapse committed first wins, and the re-arm gets `timer_lapsed`.
4. While `lapsing`, the account's places and modifies get 409 `timer_lapsed`; cancels pass.
5. The task submits one cancel-all, resends it until taken, then writes `lapsed` with its position.
6. At restart, failover or recovery, a deadline that may have passed lapses; a spurious cancel is accepted.

**Which orders.** The cancel-all's record fixes the set: every order open for the account when
the writer takes it, listed by id (`crates/fbx-journal/src/record.rs:209-216`;
`crates/fbx-server/src/book.rs:1876-1891`). Sealed ones get queued cancels that apply after the
outcome unless they filled (`001-crypto-batch-demo.md:124-136`). A place already past the API
check when the row moved may be taken before the cancel-all (then cancelled) or after (then
kept). Orders taken after the cancel-all are not touched. A resend after a lost answer is safe,
since places are refused while `lapsing`; at worst its queued cancels answer "already cancelled".

**Clock.** While running, the monotonic clock decides; it never goes back
(`crates/fbx-api/src/clock.rs:40-46`), so "may have passed" is exact. Arms are refused while the
clock is in a fault (error over 1 ms or lost sync, `clock.rs:19-24`) or the wall clock has stepped
against the monotonic one; refused re-arms make each timer lapse within its own timeout. A new
process admits nothing before a trusted clock (`START_BOUND` includes the clock wait,
`crates/fbx-budget/src/lib.rs:43-47`). It then lapses every row due by now plus
`TIMER_RESTART_MARGIN` (proposed 1,000 ms) and resends every `lapsing` row. After a
`region_loss_recovery` (`http.rs:1978-1982`) every armed row lapses, since the store may be older
than the journal. **This narrows the direction** "fire whenever time is untrusted": elapsed time
stays known in a fault, so firing then cancels every armed account for nothing.

**Outage.** In a records outage every request, cancels included, is refused
(`crates/fbx-api/src/service.rs:1166-1168`) and seals are skipped (`001-api-and-accounts.md:483-487`).
A due lapse stays `lapsing`, places stay refused, and on resume the cancel lane (7.6) goes first.
What can still fill: a batch sealed before the outage, and orders sealed by the first seal after
it if that seal beats the lapse. In a clock fault cancels are taken (`service.rs:1169-1171`).

**Capacity.** Proposed constants: `TIMER_ACCOUNTS_MAX` 256, `LAPSES_PER_SECOND` 32,
`TIMER_CHECK_EVERY` = `TICK`.

- A lapse is a request, never part of `step()`, so the 50 ms `TICK` and 5 s `WEDGED`
  (`lib.rs:49-51`) are untouched. A due seal waits for at most `REQUESTS_PER_TURN` = 1 request
  (`lib.rs:58-60`; `http.rs:2677`), so a burst delays no seal by more than one request.
- 32 a second is 16 per 500 ms seal (`MIN_SEAL_INTERVAL`, `lib.rs:11`) and under 2 per tick; all
  256 due together drain in 256 / 32 = 8 s.
- The cancel lane alternates with the main lane, so other accounts keep every second turn.
- Store: 256 accounts re-arming every 10 s is 25.6 writes a second.

**Cause and audit.** The `cancel_all` record has no origin field. `cancel_after_event` holds each
arm, disarm and lapse with key, `op` and the cancel-all's position; the account sees it as
`cause: "cancel_after"` on that drop-copy entry (7.3), operators in the request log and alarm. A
journaled origin is for the format 3 plan.

**Scope.** One timer per account; any trade key may arm or disarm it; a lapse cancels all the
account's orders. That is safe: a dead process may have placed through any key, and orders do not
record their key.

**Checks, red first** (real exchange, test clock): a stopped heartbeat gives one `cancel_all`
listing every open order; a re-arm committed first wins; a stale `expect` gets `arm_stale`; an
order after the lapse survives; an outage's lapse is served first on resume; a restart past a
deadline lapses before any place; 256 deadlines at once lapse within 8 s with a bystander's p99
under 250 ms; a journal with two lapses replays equal to the live run.

### 7.2 X3: mass cancel without a format change

Spec 1 part 2 refuses `op` because the journal cannot hold it (`001-api-and-accounts.md:426-435`).
This plan amends that item: the key store holds it, as `api_key` already holds a per-account
`operation_id` (`migrations/V5__production_keys.sql`, `UNIQUE (account, operation_id)`).

- `DELETE /v1/orders {"op": "<32 hex>"}`: the row `(account, op, body hash, state, answer)` is
  written `pending` before the cancel-all is submitted and `done` with the answer after.
- A `done` op repeated returns the first answer. A `pending` one is 409 `op_pending` while in
  flight and 409 `op_unknown` after a restart; the client reads open orders and history, as today.
  Another body is 409 `op_conflict`. No repeat acts twice.
- Scope per account; kept `OP_RETENTION` 86,400,000 ms (proposed), then 409 `op_expired`.

### 7.3 X4: drop copy

- `GET /v1/events?gen=&seq=&n=&limit=`, any key of the account. Each entry is one of the
  account's records, whole, as history serves it (`001-api-and-accounts.md:436-450`), with its
  position `(gen, seq)` and `n`, the account's sequence on the active chain.
- **Cursor** `{gen, seq, n}`: the server checks the position is on the active chain, the check
  history already makes (`http.rs:6878-6898`); off it, 409 `off_chain` with `recovery`
  (`001-api-and-accounts.md:448`). A known position with another `n` is 409 `cursor`.
- **Rewind**: after `off_chain` the client drops entries from the branch point (they did not
  happen, `001-crypto-batch-demo.md:687-688`) and reads on from the recovery.
- **Deduplication** by position; delivery at least once.
- **What waits**: entries up to the archive's acknowledged position, stopping before the first
  `outcome` whose `segment_confirmed` is not committed. Segments without an outcome get no
  confirmation (`specs/001c-record-format-2.md:39`), so non-fill entries never wait for one.
- **Order acknowledgements** stay on their own path: the write's answer after the archive
  acknowledges it (`001-api-and-accounts.md:420-425`). Drop copy is a second copy.
- **Latency targets**: a non-fill entry p99 within 1 s of its answer; a fill as rule 13's fill
  replies, p99 under 1 s from the scheduled seal, all within 5 s (`001-crypto-batch-demo.md:383-385`).
  A 100 ms poller over 2,400 batches, an idle hour, an outage and a recovery fails on any breach.
- Retention: as the journal (7 years in production, `001-crypto-batch-demo.md:717`).

### 7.4 X1: environment segregation

- Each environment's `fbx-api` has its own key store and master key; the deploy check fails if
  two name the same database host or key file.
- The environment is in the key's text, not its id: ids stay 16 bytes, as the store
  (`V1__api_keys.sql`) and the journal (`crates/fbx-server/src/ledgers.rs:486-497`) hold them. The
  text gains a prefix (`c_`, `p_`, `l_`) and the signed message a seventh field, the environment;
  another environment's is 401 `environment` before lookup. Production takes only this form.
- Every answer carries `environment`; the adapter refuses another environment's answers.
- **Check, red first**: a certification key re-signed with production's generation and
  `production` is refused in production.

### 7.5 X6a: the pre-trade limits that can ship now

Round 2 rejected money limits checked in the API: concurrent requests race the writer's state.
Checks that read only the request and a setting have no such race:

- **Per-key request rate**, tighter than the account's 20 a second; 429 `key_rate`.
- **Per-key largest order**: lots and price × lots of one place or modify; 409 `key_order_size`.

Settings live in the key store, change only from an AAL2 session, and only tighten. A refusal
writes no record, so replay is unaffected; the linearization point is the API's check. A relative
collar needs the writer's reference as it takes the order, and open, holding and loss limits its
state, so they wait (section 8); the adapter offers a client-side collar meanwhile. This delays
collars and pre-trade limits, honestly: a raced money limit would be a false promise.

### 7.6 X7: flood protection

**Envelope.** One misbehaving or buggy client, and small floods one host absorbs. Not a
distributed volumetric attack: the owner deferred that to before real money (decision 5).

**Before the API.**

| Layer | Limit | Source |
| --- | --- | --- |
| Caddy 2.10.2, stock | `timeouts` read_header 5 s, read_body 10 s, write 30 s, idle 60 s; `max_header_size` 8 KiB; `request_body max_size` 64 KiB on `/v1`; `max_conns_per_host` 256 to the API | [options](https://caddyserver.com/docs/caddyfile/options); spike: `caddy adapt` takes each, exit 0 |
| HTTP/2 streams | no Caddyfile setting (spike: "unrecognized servers option"); Go's default "at least 100" per connection | [x/net/http2](https://pkg.go.dev/golang.org/x/net/http2#Server) |
| Host nftables | per address: over 64 connections to 443 dropped (`ct count`); over 20 new a second, burst 40, dropped; this bounds TLS handshakes | [Meters](https://wiki.nftables.org/wiki-nftables/index.php/Meters); spike: nftables 1.0.9 loads it, exit 0 |

The pilot publishes `443:8443` through Docker (`deploy/aws/compose.cert.yaml:25-27`), so the rules
sit in their own table, `inet fbx_flood`, on the prerouting hook at priority −150: after
conntrack, before Docker's NAT. The pilot's Ansible installs it; `ansible --check` shows drift.
With no load balancer, the packet's source is the client; Caddy passes it over loopback, the only
hop the API trusts (`main.rs:1120`; `http.rs:5229-5236`). **NAT**: clients sharing an address share
these limits; the per-account buckets separate them after sign-in.

**In the API.** Today: 100 signed requests a second per address unit before key lookup and 20 per
account (`http.rs:4741-4757`); one first-come queue of 1,024 (`lib.rs:61-62`; `http.rs:1989`) whose
senders wait while it is full (`http.rs:4713-4721`). Added:

- the per-address bucket for unsigned public reads; `Retry-After` on every 429;
- a **cancel lane** of 256 slots (proposed) for cancels, cancel-alls and lapses, served before
  the main lane and alternating when both wait;
- **fair scheduling**: at most `QUEUE_PER_ACCOUNT` 16 (proposed) waiting per account, round robin
  between accounts; over it, 429 `queue`;
- fail closed: a limiter or setting that cannot be read refuses the request.

Seals use their own database connections; Caddy's 256 upstream connections bound the API's
sockets; pilot sign-up is by invite (`deploy/compose.invites.yaml`), which bounds accounts.

**Load test, red first** (pinned seeds): connection churn, slow headers, handshake floods, 64
keys, one account at 10 times its limit, unsigned reads at 10 times the address limit, each layer
saturated in turn. A bystander placing one order a second keeps admission p99 under 250 ms and
unflooded fills; no seal is skipped; a 65th connection drops; a slow header is cut at 5 s; a cancel
under saturation is admitted within 1 s.

## 8. Depends on the record format 3 plan

These need records format 2 does not have; format 2 already gave control events to format 3
(`001c-record-format-2.md:280`). They are a separate tier A plan.

- **X5 account collars.** An order more than `collar_bp` from the reference the writer uses for
  the band in that step is refused. Open: which settings version a queued modify on a sealed
  order sees (format 2 already separates this for limits, `001c-record-format-2.md:402`).
- **X6 pre-trade limits.** Per account and key: `max_open`, open lots, `max_btc_held` (held plus
  open buys plus this order), checked by the writer as it takes the order. Open: who owns an order
  modified by another key; how key limits add up; legacy orders with no key; a limit lowered below
  current exposure; a change between seal and outcome.
- **X6b position and loss limits.** Needs a mark price and a reset rule.
- **Mass cancel by side, key or tag; journaled `op` and lapse origin.** A filtered cancel-all
  cancels a subset, which today's replay rejects, since it recomputes the whole set.

That plan must specify each new record's grammar; `format_upgrade` from formats 1 and 2, including
between a seal and its outcome; defaults for accounts and keys without settings; orders without
key ids; snapshot encoding; strict validators; vectors and oracles; and replay of formats 1, 2 and
3 across an upgrade with open and sealed orders and pending requests.

## 9. Slices, in three tracks

Gates merge on `main` first; checks fail before code. S 1-2 days, M 3-5, L over 2 weeks.

**Track 1: controls with no format change.**

| # | Slice | Gates | Tier, size |
| --- | --- | --- | --- |
| X1 | environment in answers, key prefix, signed environment, separate stores | none | A (signing), M |
| X2 | timer store, request, task, cancel lane | X1 | A (submits cancels), M |
| X3 | `op` in the key store | X2 | B, S |
| X4 | drop copy | 1r slice A | B, S to M |
| X6a | per-key rate and order size | X1 | B, S |
| X7 | Caddy and nftables limits, public bucket, `Retry-After`, fair queue | X2 | B, M |
| E1, E2 | liquidity lists, refusals, disclosure, outside mid; 24 h share | X1 | B, M; S |

**Track 2: client and bot.**

| # | Slice | Gates | Tier, size |
| --- | --- | --- | --- |
| C0 to C2 | plan; trading core with sandbox; async and registration | X1, #246 | B, S to M each |
| C3 | market data | 1r B and C (public routes) | B, M |
| C4 | bot | C1, X2, E1, #254, 1r A | B, M |
| C5 | stop and dead-man drill, image, egress | C4, #255 | B, S to M |
| C6 | guide for track 1, run by `pytest-markdown-docs` | C1, track 1 | B, S |
| C7 | soak | C5 | B, M |
| C8 | pilot run on the home server | C7, X2 and E1 **deployed** | B, S |
| C9, C10 | Freqtrade spike and upstream PR; Hummingbot spike | C2, C3 | B, S to L |

The bot runs nowhere before X2 is merged and deployed (owner, 2026-11-30).

**Track 3: format 3 controls** (X5, X6, X6b, filtered mass cancel): the separate plan (section 8).

## 10. Bot checks (each fails before its code, with a planted counterexample)

Against a real local exchange (`deploy/compose.yaml`) and seeded fake Coinbase and Kraken books;
no mock.

| Property | Input | Planted failure that must go red |
| --- | --- | --- |
| Price effect | a tester walks the price down 9% | rule 3 off, still quoting past 1% |
| One commitment | the outside mid jumps inside a batch | a bot that cancels mid-batch |
| Loss | a 20% gap in the fake books | the trigger off |
| Stop | resting and sealed quotes; a dropped place answer | revoke before cancel |
| Dead-man | the container killed, then the home line cut | no `cancel_all` within 30 s plus one tick and one outcome |
| 401, 429 | key revoked; a second key at 25 a second | the bot keeps quoting |
| Privilege | the image and its network | a key file in the image |
| Soak (C7) | 2,400 batches at 500 ms, 240 at 60,000 ms | under 95% of marketable orders filled within 2 batches |

## 11. Hosting: a home server (owner, 2026-11-30)

The owner chose a home DL380 on his condition: "cancel-after timer must protect from orders
resting on exchange." So X2 is a hard gate.

- **Cost**: no new bill; the t4g.nano not chosen was ≈ $7.36 a month ([EC2](https://aws.amazon.com/ec2/pricing/on-demand/) $3.07, EBS $0.64, [IPv4](https://aws.amazon.com/vpc/pricing/) $3.65).
- **Risks accepted**: power, home line and CI reboots stop it; CI secrets share the box.
- **Clock**: chrony checked each minute (signing allows 5 s, `lib.rs:74`); out of bounds, it stops.

The key goes once over SSH into a root-only 0600 file, mounted read-only, outside the CI runner's
account; systemd restarts the container, which reconciles first.

## 12. Owner decisions (2026-11-30)

1. Policy (section 5) and limits (6.3): **approved**; safety stops may cancel at once.
2. Host: **a home DL380**, with X2 as a hard gate.
3. Disclosure with the outside price shown: **agreed** (E1, E2).
4. CI access: **agreed**, a read-only deploy key as fbx-custody uses (fbx-custody
   `.github/workflows/ci.yml:90`). The owner runs `ssh-keygen -t ed25519 -N "" -C fbx-ccxt-ci -f
   fbx-ccxt-ci`, adds the `.pub` to fbx-exchange's deploy keys (write off), adds the private file
   as fbx-ccxt's secret `FBX_EXCHANGE_DEPLOY_KEY`, and deletes both files.
5. **No upstream flood service during certification.** Before real money: Cloudflare Free or Pro
   ([plans](https://www.cloudflare.com/plans/network-cdn/)) or AWS WAF
   ([pricing](https://aws.amazon.com/waf/pricing/)).

## 13. Risks

The bot moves price in a thin market. A home outage stops quoting; a lapse waits through a records
outage. Restarts cause spurious lapses. Collars and money limits wait for format 3. A volumetric
attack is outside X7's envelope.

## Codex review round 1 and rulings

`plan-1zl-codex1.txt`: eight findings, all accepted: price policy, limits and stopping, gates,
no book, funding, delivery, checks, hosting.

## Codex review round 2 and rulings

`plan-1zl-codex2.txt`: eight findings, all accepted: an account timer with a rising arm number,
honest outages, settings in the writer, a drop-copy sequence, segregated environments, safety
stops over rule 4, tiers. Round 3 showed that journaling every arm was too heavy.

## Codex review round 3 and rulings

`plan-1zl-codex3.txt`: eight findings, all accepted; the timer was redesigned, not patched.

1. Unbounded timer work (P1): lapses leave the writer's step; accounts and lapse rate capped (7.1).
2. Heartbeat journaling (P1): arms go to the key store; only the cancel-all is journaled (7.1).
3. Clock (P1): monotonic while running, fail-safe at restart, arms refused on untrusted time (7.1).
4. Format 3 contract (P1): its own plan, with what it must specify (8).
5. Drop-copy cursor (P2): position plus `n`, `off_chain`, rewind, latency targets (7.3).
6. Settings linearization (P2): questions handed to the format 3 plan; X6a stateless only (7.5, 8).
7. Flood isolation (P2): envelope, limits before the API, cancel lane, fair queue (7.6).
8. Operation semantics (P2): `expect` and `op` on arms; mass-cancel `op` scope and retention;
   targets fixed by the record; repeated lapses replay as records (7.1, 7.2).

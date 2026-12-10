# Plan 1zu: a bound on the book's open orders, so an outcome always fits a segment (G15, #295)

Status: third revision, 2026-12-10. Class A: matching and journal. Fixes issue #295.
Revision 2 puts the refusal after the account's own refusals (section 4), keeps the test limit
bounded so no code can raise it or refuse every order (section 6), says which tests are guards (section 8), and adds a
per-account cap for open sign-up, `FBX_ACCOUNT_OPEN_MAX` (section 10).
Revision 3 bounds the requests that wait for a sealed batch's outcome, `QUEUED_MAX` (section 12),
and says what this plan bounds and what it does not (sections 9 and 12.5).

An outcome record carries one curve point for every distinct price in the sealed book. Nothing
bounds the number of open orders in the whole book, so a deep enough book writes an outcome that
is bigger than one archive segment. The archive then cannot cut a segment, and the watermark stops
there. This plan puts a limit on the open orders in the book, checked when the live writer admits
an order, small enough that the largest outcome always fits.

What it bounds is the size of one record, the outcome. It does not bound the outcome's
transaction in time: section 12 bounds the part of that transaction that requests waiting for the
outcome add, and section 12.5 says what is still unbounded.

## 1. Facts from the code

| Fact | Where it is, and a command that shows it |
| --- | --- |
| A segment body is at most 4 MiB, 4,194,304 bytes | `grep -n SEGMENT_BODY_MAX crates/fbx-budget/src/lib.rs` |
| The cutter ends a segment at the last record that fits. With no record that fits, it returns nothing and `generation_end` fails with "first record is missing or exceeds the segment body limit". The archive loop passes that error up, so every pass fails at the same record and nothing after it is acknowledged | `crates/fbx-io/migrations/V17__bounded_generation_end.sql`, `generation_end` and `define_segment` in `crates/fbx-io/src/db.rs`, the loop at `crates/fbx-io/src/archive.rs` line 176 |
| The cutter counts records, not transactions: `fbx_generation_end` adds one line at a time and stops at the last that fits, and the archive acknowledges each segment as it is put. So one transaction's records can end up in two segments | `crates/fbx-io/migrations/V17__bounded_generation_end.sql` lines 9-22, `crates/fbx-io/src/archive.rs` lines 172-185 |
| An outcome carries `curves`, one `[price, D, S]` point for each distinct limit price among the orders open at the seal | `curves` in `crates/fbx-core/src/outcome.rs`, `settle` in `crates/fbx-server/src/book.rs`, the encoding in `crates/fbx-journal/src/kinds.rs` |
| So the points are at most the open orders at the seal. Replacing an order keeps the count | `check_and_open` in `crates/fbx-core/src/engine.rs` |
| An account may hold at most `max_open` orders, at most 200 (market limits, record format 2 section 9). Nothing bounds the number of accounts, so nothing bounds the book | `MarketLimits::check` in `crates/fbx-journal/src/custody.rs` |
| No other record scales with book depth: a fill, an expiry and a balance are one account each; `cancel_all` lists at most one account's 200 orders; a snapshot record holds a digest | `crates/fbx-journal/src/kinds.rs` |
| A cancel or modify of a sealed order, and a cancel-all's cancel of each sealed order, waits in a queue with no limit; a second cancel of the same sealed order queues again. The outcome's transaction then writes each waiting request's final record and its account's changed balances | `cancel`, `modify`, `cancel_all` and `apply_queued` in `crates/fbx-core/src/engine.rs`; `settle` and `drain` in `crates/fbx-server/src/book.rs` |
| Live requests enter by `Writer::handle`. A replay calls the book directly, so a check in `Writer::handle` never runs on replay | `crates/fbx-server/src/writer.rs`, `crates/fbx-server/src/replay.rs` |
| Replay feeds every order record back through `Book::request` and the engine, and refuses the journal if the records it makes differ from the ones it read (`same(records, i, &tx.records)`) | `grep -n "same(records" crates/fbx-server/src/replay.rs` |

## 2. Derivation

Measured by `cargo test -p fbx-server --lib outcome_size_tests`, which cuts a real segment from a
real outcome record:

- One point at its widest is `[9007199254740991,"100000000000","100000000000"],`, 49 bytes. The
  price is at most 2^53 - 1 (16 digits; the pilot's rule limits it to 10^10, 11 digits). A total is
  at most the book limit times the largest order, 10,000 x 10,000,000 lots = 10^11 (12 digits).
- The record, its line break and the segment trailer cost 548 bytes beyond the points: a segment
  of one point is 597 bytes, of two is 646 bytes, so 49 bytes a point.
- A segment therefore holds at most (4,194,304 - 548) / 49 = 85,586 points.
  Check: `python3 -c 'print((4*1024*1024-548)//49)'`.

## 3. The limit and its proof

`BOOK_OPEN_MAX = 10,000` open orders in the whole book (`fbx_budget`).

- The most points an outcome can hold is 10,000, so at most 490,548 bytes, 11.7% of a segment.
  The test asserts at least an 8-fold margin (85,586 / 10,000 = 8.5).
- The same test shape at 9 times the limit, 90,000 points, is 4,410,548 bytes and overflows. So the
  margin is real: the limit is not far below the failure it prevents.
- Why 10,000 and not the 85,586 maximum: the 8-fold margin leaves room for a longer record
  envelope and wider numbers later, and a book of that size is also far above any use. With
  invitations, the pilot has four seats of at most 200 orders each, 800 open orders. With open
  sign-up, 50 funded accounts of 200 orders fill the book; section 10 is the operator's answer.

## 4. The refusal

The live writer refuses a new order with `Reason::BookFull` when the book holds `BOOK_OPEN_MAX` or
more open orders. The API answers 409 `book_full`. The check is `>=`, so the order that would be
number 10,001 is refused and number 10,000 is taken.

The order of the checks for a new order (`Book::admit`, called by `Writer::handle` before the
order reaches the engine):

1. A stopped writer answers `stopped` (`running()`, the first line of `Writer::handle`).
2. A repeat of a client order id that already has an answer returns that answer.
3. On a mainnet journal, an account that is not enrolled answers `not_enrolled`, and a closing rail
   `rail_closing`, as before.
4. An account that is not open, a frozen account, and an engine with an outcome still draining
   are left to the engine, which journals its own rejection (`unknown_account`, `frozen`,
   `outcome_pending`) as before.
5. The account's own cap, section 10: `too_many_open`.
6. The book's limit: `book_full`.

So a full book never hides a refusal that says what is wrong with the account or the exchange.
"Draining" (an outcome applied with queued requests not yet run) cannot be seen by a request
through the writer, because the drain runs in the outcome's own transaction; the check still
defers to it so that the order stays right if that changes.

- A modify that replaces an order, a cancel, and every other request are not affected.
- The refusal writes nothing: no record, and no remembered answer, so the same client id may be
  sent again once there is room. This is the pattern of `rail_closing` and `not_enrolled`.
- The new code is in `deploy/front/site/openapi.json`, the docs table and the page's messages.

## 5. Replay

The limit lives in `Writer::handle`, which a replay never calls. A restart or a snapshot restore
starts the writer with the limit and replays the journal without it. Orders admitted before this
change, in any number, replay unchanged, and the live pilot journal (about 3 million rows) replays
as it does today. The test builds a journal of 10,001 open orders by the book directly and
replays it. If a book is already above the limit after a restart, new orders are refused until
cancels bring it below the limit; its outcomes are as large as that book. Not measured: the open
orders on the pilot today, which this plan does not call the pilot host to read.

## 6. Is it a format change? No

No record kind, key, `journal_lines.py` grammar line, snapshot encoding or migration changes. The
limit is a writer setting set at start, and a refusal is not journaled. Tests lower it with
`Writer::set_book_open_max`, which takes a `BookOpenMax`: a number from 1 to `BOOK_OPEN_MAX`,
so no caller can raise the limit past what a segment holds or set 0 and refuse every order. The
exchange never calls it and no setting reaches it. It is not compiled out for tests only, as
`fbx-io` does with its `test-util` feature: `fbx-server` allows no `#[cfg]` other than
`#[cfg(test)]` above a module (`check/lints_deny.py`, rule 5, which keeps the wildcard-match lint
on every line of the crate), and an integration test or `fbx-api`'s tests cannot see a
`#[cfg(test)]` item. PRs #348 and #328, which change the journal format and
migrations, do not conflict. A journaled, operator-changeable limit would be a format change and
is not needed.

## 7. Build versus buy

Searched 2026-12-08 for an existing tool or standard for bounding open orders. Exchanges bound
them by rejecting at admission once an account or port holds a maximum: Binance's `MAX_NUM_ORDERS`
and `EXCHANGE_MAX_NUM_ORDERS` filters, and Cboe's "Maximum Open Order Limits" (a port-wide count
that rejects new orders until it falls). No library fits: this is one counter in the writer.
The chunked-outcome alternative from the issue would change the record format, so it is not
chosen. Section 10's per-account cap is Binance's `MAX_NUM_ORDERS` shape (a per-account count
checked at admission) set by the operator; it is one comparison, so again no library fits.

## 8. Tests

Proofs fail on behaviour when the code is taken out: the admission call removed from
`Writer::handle`, or the checks put back in their first revision's order. Guards protect a
property that held before this change and must keep holding; each guard's sensitivity was shown
by planting the fault it guards against.

| Outcome | Test | Kind |
| --- | --- | --- |
| The widest outcome at the limit fits a segment 8 times over; 9 times the limit overflows | both tests in `crates/fbx-server/src/book/outcome_size_tests.rs` | Guard: they check the constant against the segment size and fail only if `BOOK_OPEN_MAX` grows past what a segment holds, not on the writer's behaviour |
| A journal past the limit replays unchanged | `a_journal_with_more_open_orders_than_the_book_limit_replays_unchanged` in `crates/fbx-server/src/replay.rs` | Guard: replay never applied a limit. Planting `Book::admit` before `book.request` in replay's order path turns it red (section 11) |
| An order at the limit is refused `book_full`, nothing written, one below is accepted; a repeat, a replacement and a retry work | `an_order_at_the_book_open_limit_is_refused_book_full_and_one_below_it_is_accepted` in `crates/fbx-server/tests/writer.rs` | Proof |
| A book filled to the limit seals, clears, archives and restarts | `a_book_filled_to_the_limit_seals_clears_archives_and_restarts` in the same file | Proof |
| A frozen account answers `frozen` at a full book and at its own cap | `a_frozen_account_at_a_full_book_or_its_own_cap_is_answered_frozen` in the same file | Proof (red with the first revision's order) |
| On a mainnet journal a full book answers `not_enrolled` and `rail_closing` first | `a_full_book_answers_not_enrolled_and_rail_closing_first` in `crates/fbx-server/src/book/place_tests.rs` | Proof (red with the first revision's order) |
| The API answers 409 `book_full` and writes nothing | `an_order_past_the_book_open_limit_is_answered_book_full_and_writes_nothing` in `crates/fbx-api/tests/http.rs` | Proof |
| A book limit is from 1 to `BOOK_OPEN_MAX` and an account cap from 1 to 200 | `a_book_open_max_is_from_1_to_the_book_limit_and_an_account_open_max_from_1_to_200` in `crates/fbx-server/tests/writer.rs` | Proof |
| The code is in the openapi file | `python3 check/openapi_check.py` | Check |

Section 10's tests are in section 10.4.

## 9. Not proven

This plan bounds the outcome record (sections 2 and 3) and the records the waiting requests add
to the outcome's transaction (section 12). It does not prove that the outcome's transaction
commits within `WRITER_TRANSACTION_BOUND` (2 s) for a full book: that transaction also writes a
fill for each filled order, an expiry and a fee release for each order they touch, and up to two
balances for each account in the batch, so it grows with the book (section 12.5).
The stall itself is shown from the code and the sizes above, not by a failing archive run on a
book of 86,000 orders. The limit is not tested at its production value through the database
(the writer test uses 600 and the book-level test uses 10,001). Snapshot objects in the bucket also
grow with the book; they are not segments and are out of scope.

## 10. A per-account cap for open sign-up: `FBX_ACCOUNT_OPEN_MAX`

### 10.1 The problem

An account may hold `max_open` orders, 200 by default, so 10,000 / 200 = 50 accounts fill the
book, and the faucet makes that free. With the book full every new order is refused `book_full`,
the operator's quotes and taker orders included, and GTC orders never expire. The pilot's journal
has no launch terms (`FBX_LAUNCH_TERMS` is unset), so no market limits are in force and a
`limits_changed` record cannot lower `max_open` there. The operator needs a deploy setting.

### 10.2 The setting

`FBX_ACCOUNT_OPEN_MAX`, optional, a whole number from 1 to 200. Unset, nothing changes. Set, the
live writer refuses a new order (`Request::Place`; not a replacement, a cancel or a cancel-all)
when the account already holds that many open orders. The effective limit is the smaller of the
setting and the limit in force (the market's `max_open`, else 200).

- When the setting is below the limit in force, the refusal is typed `Reason::TooManyOpen`, the
  API answers 409 `too_many_open`, and nothing is written: no record, no held funds, no
  remembered client id. It reuses the engine's refusal code: its OpenAPI meaning ("The account
  already has the most open orders it may have.") and its order-form sentence ("you have too many
  open orders") say the same thing. `check/page_e2e.py` asks every typed reason for a funds-form
  sentence too, so the page's funds table gets one.
- When the setting is at or above the limit in force, the engine's own check is the one that
  binds, and it journals its rejection as before.
- The check runs at step 5 of section 4: after the repeat, the mainnet checks and the account's
  state, before the book's limit.
- An invalid value stops the exchange at start, before anything connects: `0`, `201`, text, and
  a set but empty value, each with a message naming `FBX_ACCOUNT_OPEN_MAX`. The parsing is
  `setting()` and `number()` of `crates/fbx-api/src/main.rs`, like `FBX_RATE`.
- `GET /v1/markets` reports the effective limit in `max_open_orders`, and in
  `max_open_orders_next` when a change waits, so clients and the page see the truth.

### 10.3 Why replay, restore and a standby cannot disagree with the primary

The engine's own per-account check (`check_and_open`, `open >= max_open_per_account`) runs on
replay too: replay feeds each `order_accepted` back through `Book::request` and the engine, and
then compares the records it made with the journal's (section 1, last row). A setting that lowered
the engine's limit would make a journal whose account holds more orders than the new limit replay
an `order_rejected` where it reads an `order_accepted`; replay would refuse the journal and the
exchange would not start, and a standby started with another value would build a different book.
So the new check is not in the engine.

It lives where `book_full` lives: `Book::admit`, called only by `Writer::handle`, which serves live
requests and is never called by replay (`replay.rs`), snapshot restore (`snapshot.rs` and
`restore4.rs`, which rebuild the engine from the snapshot and replay the tail the same way) or a
standby's takeover (the same `Writer::start` path). Its refusal writes nothing, so the journal
holds no trace of the setting. What a journal replays to is a function of its records alone; a
restart with the setting changed, removed or added replays to the same book, and an account above
the new cap keeps its orders, can cancel, cancel all and modify them, and places again once it is
below the cap.

### 10.4 Tests

| Outcome | Test | Kind |
| --- | --- | --- |
| An account at the cap is refused `too_many_open` writing nothing; another account still places; a repeat returns its first answer; a replacement and a cancel-all work; the refused client id places once below the cap | `an_account_at_its_open_max_is_refused_too_many_open_writing_nothing` in `crates/fbx-server/tests/writer.rs` | Proof |
| A journal in which an account holds more than the cap replays unchanged; it cancels, modifies and places again below the cap; a restart without the setting replays the same records and orders | `a_journal_past_the_account_open_max_replays_unchanged_and_the_account_places_again_below_it` in the same file | Proof (its replay half is a guard) |
| The API answers 409 `too_many_open` writing nothing, and `/v1/markets` shows the cap as `max_open_orders` | `an_account_at_its_open_max_is_answered_too_many_open_and_markets_shows_the_cap` in `crates/fbx-api/tests/http.rs` | Proof |
| `0`, `201`, `-1`, text and an empty value stop the start naming the setting; `20` serves | `an_account_open_max_outside_1_to_200_stops_the_start_naming_it` in `crates/fbx-api/tests/binary.rs` | Proof |
| The rollout's settings comparison sees the name; an input file may name it | plant `account-open-max-set` in `check/pilot_rollout_selftest.py` (exit 31 when it changes unexpected) | Proof |
| `pilot-play.sh` passes `account_open_max=20` to the play and refuses `0`, `201` and text | `check/pilot_deploy.sh` | Proof |

### 10.5 Deploy

The pilot play writes `FBX_ACCOUNT_OPEN_MAX=<n>` into `/opt/fbx/host.env`, beside
`FBX_OPEN_REGISTRATION`, only when the play variable `account_open_max` is given; it asserts that
the value is a whole number from 1 to 200. `deploy/aws/pilot-play.sh` takes `account_open_max=<n>`
as a break variable. `compose.pilot.yaml` passes `FBX_ACCOUNT_OPEN_MAX` to the exchange with no
value, so Compose passes it only when host.env sets it (spiked on server 1, Docker Compose
v5.1.3: a bare `FBX_ACCOUNT_OPEN_MAX:` key gives the container no such variable when it is unset,
and `FBX_ACCOUNT_OPEN_MAX=20` when it is `20`). Default unset: today's host.env and the
exchange's environment are unchanged.

The one-command rollout learns the name: `deploy/aws/rollout/host/settings.sh` prints
`SET FBX_ACCOUNT_OPEN_MAX <count>`, `compare.py` lists it in `SET_NAMES` and `required.py`
requires the line. A rollout that adds the setting names it in `expected_new_settings`, which
`HOST_ENV_NAMES` and the `SET` lines both honour; one that does not name it fails with exit 31.
This plan does not couple it with `FBX_OPEN_REGISTRATION`; branch `feat/rollout-open-signup`
adds a `sign_up` input key separately.

### 10.6 The value to use with open sign-up, and what is still missing

At 20 orders an account, 10,000 / 20 = 500 accounts fill the book. Open sign-up takes at most
`OPEN_REGISTRATIONS_PER_DAY` = 200 new accounts a day, and the faucet pays at most
`FAUCET_CLAIMS_PER_DAY` = 500 claims a day across the exchange, so filling the book with new
accounts takes at least three days of the whole sign-up allowance, against one day at 200 orders
an account. Check: `grep -n "OPEN_REGISTRATIONS_PER_DAY\|FAUCET_CLAIMS_PER_DAY" crates/fbx-budget/src/lib.rs`
and `python3 -c 'n=10000//20; print(n, -(-n//200))'` (prints `500 3`).

This slows a deliberate fill; it does not stop one. A per-account share of the book, or room kept
for the operator's own orders, is out of scope here and is needed before real money.

## 11. Evidence

Recorded in the PR: for each proof, the failing line at the test commit and at head with the
admission taken out or put back in the first revision's order, and green at head. For the replay
guard, the failing line with `Book::admit` planted in replay's order path.

For section 12: the failing line at the test commit, and at head with the `admit_queued` call
taken out of `Writer::handle`; green at head.

## 12. A bound on the requests waiting for an outcome: `QUEUED_MAX`

### 12.1 The problem

Between a seal and its outcome, a cancel or modify of a sealed order is queued, and a cancel-all
queues a cancel for each of the account's sealed orders. Nothing limits the queue: the same sealed
order may be cancelled again and again, and each cancel queues (section 1). The outcome then drains
every queued request in its own transaction. With one open order, a long enough queue gives a
transaction of any size.

The exchange's service cannot do this today: it seals and journals the outcome in one turn
(`Service::seal`, `crates/fbx-api/src/service.rs`, `self.writer.seal(...)` then
`self.writer.outcome(...)`), and `Writer::start` journals the outcome of a batch left sealed before
it returns a writer. So no API request ever meets a sealed batch. But `Writer::handle` takes a
request between `Writer::seal` and `Writer::outcome`, and a later service could leave that gap.
This plan closes it at the writer, as section 4 defers to "draining" for the same reason.

### 12.2 The bound and its arithmetic

`QUEUED_MAX = 200` requests may wait for one outcome (`fbx_budget`).

- One waiting request adds at most 3 records to the outcome's transaction: its final answer
  (`order_cancelled`, `order_modified`, `order_replaced` or `request_refused`) and at most one
  balance record for each of the account's two assets (`drain` and `balances` in
  `crates/fbx-server/src/book.rs`). The writer test below measures it on a drained queue.
- So the queue adds at most 3 x 200 = 600 records. Check: `python3 -c 'print(3*200)'`.
- At the pilot's measured cost of about 1 ms a journal row (plan 1zm, slice 2:
  `grep -n "1 ms on the pilot" specs/001zm-bounded-start-statements.md`), 600 rows take about
  0.6 s of the writer's 2 s `transaction_timeout` (`WRITER_TRANSACTION_BOUND`). On the 16 ms a row
  of a cold rehearsal disk they would not fit; neither does a large outcome (section 12.5).
- 200 is the most open orders one account may hold (`max_open_per_account` in
  `EngineConfig::spec1`, and `AccountOpenMax::MOST`). So one account's kill switch, a cancel-all
  of all its orders while they are sealed, always fits an empty queue. A test checks that
  `QUEUED_MAX` equals that number.

### 12.3 The refusal

The live writer refuses, typed `Reason::QueueFull`, a cancel, a modify or a cancel-all that would
queue when the requests already queued and the ones it would add are more than `QUEUED_MAX`. The
API would answer 409 `queue_full`. A cancel-all adds one request for each of the account's sealed
orders; a cancel or modify adds one when its order is the account's and sealed, else none.

- It writes nothing: no record, no change to the book or a balance. Nothing waits and nothing is
  remembered, so the same request may be sent again after the outcome.
- A request that would not queue is never refused by it: a cancel or modify of an order in the
  open batch, a cancel-all of an account with no sealed order, a new order, a faucet claim.
- Its order of checks follows `Book::request`: a mainnet modify answers `mainnet_unavailable` and
  an account not enrolled answers `not_enrolled` first. The engine's own answers (an order that is
  not the account's, an outcome still draining) are left to the engine, since such a request
  would not queue.
- The check is `Book::admit_queued`, called only by `Writer::handle`; replay, a snapshot restore
  and a standby never call it (section 10.3). A journal that already holds a longer queue replays
  and drains it unchanged. Tests lower the bound with `Writer::set_queued_max`, which takes a
  `QueuedMax` from 1 to `QUEUED_MAX`, as `BookOpenMax` does.
- No record kind, grammar line, snapshot encoding or migration changes (section 6).

The code is in `deploy/front/site/openapi.json`, the docs table and the page's messages, since
every typed reason is. No API test answers 409 `queue_full`, because no API request can meet a
sealed batch (section 12.1).

### 12.4 Tests

| Outcome | Test | Kind |
| --- | --- | --- |
| A first cancel and a modify of a sealed order queue; a cancel, and a cancel-all that would pass the bound, are refused `queue_full` writing nothing; a cancel and a new order in the open batch are taken; each drained request adds at most 3 records; after the outcome the refused cancel is taken | `a_request_that_would_queue_past_the_queued_max_is_refused_queue_full_writing_nothing` in `crates/fbx-server/tests/writer.rs` | Proof |
| A journal holding a longer queue than the bound drains it at the next start, unchanged | `a_journal_with_a_longer_queue_than_the_queued_max_drains_it_at_start` in the same file | Guard: replay and start never applied a bound |
| A queued max is from 1 to `QUEUED_MAX`, and `QUEUED_MAX` is one account's most open orders | `a_queued_max_is_from_1_to_the_queue_limit_one_accounts_most_open_orders` in the same file | Proof |
| On a mainnet journal a full queue answers `not_enrolled` and `mainnet_unavailable` first | `a_full_queue_answers_not_enrolled_and_mainnet_first` in `crates/fbx-server/src/book/place_tests.rs` | Proof |

### 12.5 What is still not bounded

- A journal that already holds a queue longer than `QUEUED_MAX` (only a writer driven outside the
  service could have made one) drains all of it in the outcome's transaction at the next start.
- The outcome's own records grow with the batch: up to a fill, an expiry and a fee release per
  sealed order and two balances per account. With `BOOK_OPEN_MAX` = 10,000 orders that is far
  more than the 2,000 rows (2,000 ms / 1 ms) that fit `WRITER_TRANSACTION_BOUND` at 1 ms a row. Plan 1zm listed it
  as unbounded ("a cap is a market-rule decision"); this plan does not change that, and a full
  book that clears in full is not measured against the bound.

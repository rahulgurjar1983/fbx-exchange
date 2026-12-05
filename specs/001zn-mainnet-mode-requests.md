# Plan 1zn: cancel and cancel-all on a mainnet journal

Status: draft plan, 2026-12-04. Risk class A: money, matching and the journal. Issue #292. It
changes no record kind, no market rule, no limit and no time bound.

## 1. Problem

`Book::request` (`crates/fbx-server/src/book.rs`, `request`) lets only `OpenAccount` and `Place`
past `require_pilot_state` when the ledgers are mainnet. Every other request is refused with
`Reason::Mainnet`, "mainnet custody state is not implemented". So an enrolled, funded account on a
mainnet journal can rest an order it can never cancel. Spec 1m section 9 step 2 needs each seat to
cancel all its orders at closeout, and Done-when row 28 needs cancel-all to empty the book.

Replay runs the same `Book::request` for every order record (`replay.rs`, `request_of`), so today a
mainnet journal that holds a cancel does not replay either.

## 2. Why the guard was there

`git log -S require_pilot_state` names one commit: `5d3069a0` (2026-11-16, spec 1m step 0, PR
#131). It added the mainnet record kinds, the enrolment and closing checks on `order_accepted`
(`Ledgers::order_accepted_check`), the faucet refusal, and this guard. At that point no mainnet
rule for any other request had been written, so the step refused them all: "not implemented" meant
"spec 1m's rules for this request are not built yet", not "the ledgers lack state". `9a8eba2a`
(2026-11-19, spec 1s section 4) only typed the refusal as `Reason::Mainnet`.

What has been built since, read from the code:

- Enrolment (`Ledgers::require_enrolled`) and the closing check on orders.
- Rail flags (paused, closing, funding stop), owner inventory, mainnet credits with `origin`,
  withdrawals to the inventory, authorizations and fencing, snapshot encoding 4.
- Conservation after every commit (`Writer::commit` calls `Book::conserved`, section 4 of spec 1c).

A cancel touches none of the custody state. It moves an account's reserve (and a buy's fee
reserve) back to `available` inside the engine and writes `balance` records. No rail, house,
suspense, hold or limit changes. So nothing mainnet mode lacks is needed.

## 3. Every request on a mainnet journal

`require_pilot_state` is called only from `Book::request`. The other writer entries never pass it;
they carry their own mainnet rules, listed for completeness.

| Entry | Certification | Mainnet on `main` | Mainnet after this plan | State it needs |
| --- | --- | --- | --- | --- |
| `OpenAccount` | taken | taken | taken | none |
| `Place` | taken | taken if enrolled and no rail closing | unchanged | enrolment, rail flags |
| `Cancel` | taken | refused `Mainnet` | **taken if enrolled** | the engine's order and reserve |
| `CancelAll` | taken | refused `Mainnet` | **taken if enrolled** | the engine's orders and reserves |
| `Modify` | taken | refused `Mainnet` | refused `Mainnet` (section 5) | closing at the outcome |
| `Faucet` | taken (houses pay) | refused `Mainnet`, and `faucet` refuses again | unchanged | none: no free real money |
| `address` | taken | enrolled, rail open | unchanged | inventory, flags |
| `credit_from`, `suspense_credited` | taken | spec 1m gates | unchanged | origin, flags |
| `request_withdrawal` | taken | inventory address, limits | unchanged | inventory |
| `authorize`, `prepared`, sends | test rules | fenced | unchanged | lease, fence |
| `seal`, `outcome` | taken | taken | unchanged | none |
| `snapshot` | encoding 4 | encoding 4 with `pilot` | unchanged | none |

## 4. What is enabled and why it is safe

**Cancel.** On a mainnet journal a cancel by an enrolled account goes to the engine as in
certification. Invariants:

1. Conservation of each asset: a cancel moves value only between `reserved` and `available` of one
   account; the sum of every holding is unchanged. The writer checks spec 1c's equation after the
   commit.
2. The order's whole reserve goes back: a sell's satoshis, a buy's micro-USDT at its limit, and a
   buy's fee reserve while its batch has no outcome (`Engine::release`).
3. A cancel of a sealed order is queued (`request_queued`) and applied at the outcome, after the
   fills, by `Book::drain`, with `queued_at` naming the request. A cancel never takes value out of
   a batch that is clearing.
4. A cancel of an order that is not the account's, or is gone, is refused by the engine as today.
5. An account that is not enrolled is refused with `Reason::NotEnrolled` and writes nothing (spec 1m
   section 1, "Only enrolled accounts act"). Enrolment is never revoked, so every order on a mainnet
   journal is an enrolled account's.
6. Paused and closing rails do not stop a cancel: closing is when spec 1m needs it most.

**Cancel-all.** The same gate, then `Engine::cancel_all`: every unsealed order of the account is
cancelled at once and every sealed one queued, so none is skipped. When the batch's outcome is
journaled, the queued cancels apply and the account has no open order and no reserve.

**Replay.** The rule lives in `Book::request`, which replay runs for each order record, so the
writer and replay take and refuse the same requests. A restart rebuilds the same open orders,
balances and reserves.

## 5. What stays refused

- **The faucet.** Spec 1m section 1: a mainnet journal has no faucet, and replay refuses
  `faucet_credit`. `Request::Faucet` stays refused with `Reason::Mainnet` before anything is read,
  and `Book::faucet` keeps its own refusal.
- **Modify.** Spec 1m does not need it: its closeout is cancel-all. A modify that changes the price
  or raises the size replaces the order (`order_replaced`), which is a new order. A modify queued
  behind a seal is applied in `Book::drain` after the outcome, where the closing check of `Place`
  does not run, so a replacement could enter the book after `rail_closing`. The page has no modify
  control. Until a plan gives modify the closing and enrolment rules at the request and at the
  drain, it stays refused with `Reason::Mainnet`: a user cancels and places again.

`Reason::Mainnet`'s meaning becomes "a mainnet journal refuses the faucet and order modifies".

## 6. Tests first

Each new test fails on `main` with the `Mainnet` refusal. Red runs go to
`~/claude/fbx-next/design-review-2026-11-18/mainnet-292-red.txt`.

Unit tests (`crates/fbx-server/src/book/tests.rs`), on the mainnet fixture
(`crates/fbx-journal/tests/record_lines_mainnet.json`) replayed in memory:

- U1 a mainnet cancel releases the order's whole reserve and conserves each asset.
- U2 a mainnet cancel-all of a sealed order queues it, and a cancel-all of an open-batch order
  cancels it at once.
- U3 a mainnet cancel is taken while a rail is closing and while one is paused.
- U4 a mainnet cancel or cancel-all by an account not enrolled is refused `NotEnrolled`.
- U5 a mainnet journal refuses the faucet and a modify with `Mainnet` and takes a cancel.

The journey (`crates/fbx-server/tests/writer.rs`), with the test PostgreSQL and MinIO: a writer
replayed from the fixture's first 63 records (both seats enrolled, every rail open, `a001` funded
and resting a sell). `a002` is funded by a real `deposit_credited` from an active owner wallet
through `Writer::pilot_inventory`, the custody service's call. No faucet.

1. `a002` gets a deposit address and 30,000 satoshis from the inventory.
2. `a001` places two resting buys; `a002` sells one lot that crosses one of them; seal and
   outcome: one fill.
3. `a001` cancels a resting buy: its USDT reserve and fee reserve come back exactly.
4. A modify is refused `Mainnet` and writes nothing; the faucet is refused `Mainnet`.
5. `a001` places two buys and `a002` a sell that crosses one; the batch seals; `a001` cancels
   both: two `request_queued`.
6. Restart with the batch sealed and the cancels queued: the start journals the batch's outcome
   (spec 1 Records 4), which applies the cancel of the order that did not trade and refuses the
   one of the order that filled; only the fixture's sell rests. A second cancel of an order
   already cancelled is refused (`request_refused`). Restart again with no batch sealed: open
   orders, queued requests, balances, reserves and holds are equal before and after.
7. `a001` places a buy; the batch seals; `a001` places another; both operators sign
   `rail_closing` on each rail; a new order is refused `Closing`; each seat cancels all: the open
   one at once, the sealed ones queued. Restart before the outcome: the start journals it and the
   queued cancels apply.
8. Closeout: no open order, every reserve 0; `a002` requests a withdrawal of its 10,000 satoshis to
   an active owner wallet and it is taken.
9. Restart again: the same state. Conservation is recomputed from the journal alone: per asset,
   the sum over every account of the last `balance` record's available, held and reserved, minus
   the same sum at the fixture's cut, equals the satoshis credited in the journey.

The HTTP route (`crates/fbx-api/tests/http.rs`): on the mainnet fixture `DELETE /v1/orders/56`
answers `200 cancelled`, and `PATCH` answers `409 mainnet_unavailable`.

Four existing tests used a cancel as their example of a mainnet refusal (`writer.rs`
`a_refused_request_on_a_mainnet_journal_leaves_the_writer_running` and
`a_failed_commit_after_a_refused_request_still_stops_the_writer`, `service.rs`
`the_service_passes_a_refusals_reason_on_and_answers_a_bare_refusal_ledger_id`, and the HTTP
test above). Their outcome stays; the refused request becomes a modify, and the request after it
becomes a cancel, so each fails on `main`.

**Why not the Python oracle.** `check/journal_lines.py` does not model a buy's reserve (its
`on_order_accepted` fails the record), and any fill needs a buy. The journey's conservation is
therefore recomputed from the journal's own `balance` records in the test, independent of
`Ledgers` and the engine, and replay at each restart rebuilds every record from scratch.

## 7. Wrong builds

Each is applied to the code, the named tests run, and each must go red; logs in
`~/claude/fbx-next/design-review-2026-11-18/mainnet-292-wrong-builds.txt`.

- (a) A cancel that does not release the reserve (`Engine::cancel_now` without `release`): U1, the
  journey.
- (b) The faucet allowed on mainnet (both refusals removed): U5, the journey.
- (c) Cancel-all that skips an order in a sealed batch: U2, the journey.

## 8. Not in this plan

- Modify on mainnet (section 5).
- Issue #296: the engine clone per mainnet place. Reported, not changed.
- The page's test-money wording in mainnet mode. Reported for the next slice.
- **Rollback.** A build before this plan refuses a cancel when it replays a mainnet journal. Once
  a mainnet journal holds a cancel or a cancel-all, rolling the exchange back to such a build
  stops it at start. No mainnet journal exists yet; from its launch, a rollback goes only to a
  build that holds this plan.

## 9. Build or buy

Web search, 2026-12-04: `exchange "cancel-only mode" matching engine open source`. No open-source
engine offers it as a part to reuse. The practice is standard: Coinbase's trading rules
(coinbase.com/legal/trading_rules) and Polymarket's docs (docs.polymarket.com/perps/trading) define
a cancel-only mode where new orders are refused and cancels are kept. Spec 1m's closing rail is
that mode, and this plan follows it: cancels are kept in every rail state. The engine already has
cancel and cancel-all, so nothing new is built.

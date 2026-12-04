# Plan 1zn, part 2: a mainnet order is checked for enrolment and closing first

Status: draft plan, 2026-12-04. Risk class A: matching and the journal. Follows plan 1zn (PR
#315, issue #292). It changes no record kind, no market rule and no limit.

## 1. Problem

`Book::place` (`crates/fbx-server/src/book.rs`) on a mainnet journal clones the engine, places the
order on the clone, and runs `Ledgers::order_accepted_check` (enrolment, then no rail closing)
only when the clone accepts the order. When the engine would reject it (no funds, outside the
collar or the market limits), the check never runs and the writer journals `order_rejected`.

So today, on a mainnet journal:

- An account that is not enrolled gets an `order_rejected` record for any order it cannot pay
  for. Spec 1m section 1: the writer refuses "an order" for an account not enrolled, and an
  account not enrolled holds nothing, so every one of its orders lands here.
- While a rail is closing, an order the engine rejects is answered with the engine's reason
  (`insufficient`, `collar`, ...) and journaled, instead of `rail_closing` with nothing written.
  Spec 1m section 9: "While any rail is closing, the writer refuses new orders."

Found while building plan 1zn's journey: a buy placed during closing by a seat whose USDT was
reserved came back `Rejected(Funds)` with a record, not `Closing`.

## 2. The rule

On a mainnet journal, after a repeated client order id is answered with its first answer (rule
15, unchanged), the writer runs `order_accepted_check` before the engine sees the order. A
refusal there is typed (`NotEnrolled` or `Closing`), writes nothing and leaves the writer running.
Only an order that passes it reaches the engine, which accepts or rejects it as today.

Order of answers: not enrolled, then closing, then the engine's own reasons. An account not
enrolled never gets an order record of any kind; a closing rail answers `Closing` whatever else
is wrong with the order.

Replay runs the same `Book::place`, so replay of a mainnet journal now refuses an
`order_rejected` of an account not enrolled or one written while a rail is closing. No mainnet
journal exists yet: a mainnet launch comes only from the key ceremony (`launch_terms.rs` refuses a
mainnet rail in the settings), and the ceremony (gate G13) has not run. The mainnet fixture holds
no `order_rejected`. From the first mainnet launch on, this rule is part of the journal's history.

**The clone.** The clone existed only to decide whether to run the check. With the check first
and unconditional, it has no use and is removed. Issue #296 lists it among other costs; its
benchmarks and other items are not touched here.

## 3. Tests first

Unit tests in `crates/fbx-server/src/book/place_tests.rs`, on the mainnet fixture replayed in
memory (`crates/fbx-journal/tests/record_lines_mainnet.json`): before its `rail_closing` (record
63) and after it.

- P1 an account not enrolled gets no order record: an order it cannot pay for and one outside
  the collar are each refused `NotEnrolled` and write nothing; in the same book an enrolled
  account's valid order is accepted and its unpaid one is journaled `order_rejected` (the engine's
  reasons still apply to enrolled accounts).
- P2 a closing rail answers `Closing` to every order: a valid one, one it cannot pay for and one
  outside the collar; nothing is written. A repeated client order id of an order accepted before
  the closing still answers its first answer and writes nothing (rule 15).

Each fails on `main` for the right reason: the engine's rejection is answered and journaled.

## 4. Wrong builds

- (a) The check after the engine (today's code): P1 and P2 red.
- (b) Enrolment first, but closing only when the engine accepts: P2 red.
- (c) Closing first, but enrolment only when the engine accepts: P1 red.

## 5. Build or buy

No tool decides an exchange's own order checks. Pre-trade checks before the matching engine are
the standard shape (FIX "pre-trade risk checks"; SEC Rule 15c3-5 requires them before an order
reaches the market); this plan follows that shape.

# Plan 1zzc: a `not_paid` never refunds while one of our attempts can still pay (issue #471)

Status: plan, draft 1, 2026-12-22. Class A (money, journal, custody). Issue fbx-exchange #471,
related fbx-custody #34. Read at fbx-exchange `8e5fa1c6` (origin/main); line numbers are there.
Amends plan 1zo ("The rule", item 3) and record format 2's "Resolving an ambiguous failure". No
product code changes before this plan is approved. Must land before gate G5 lifts
`PILOT_LAUNCH_LATER`.

## 1. Problem, with evidence

A withdrawal is `ambiguous` when custody reports a failure whose proof the writer cannot relate to
our own attempts (plan 1zo). From there both operators may sign `attempt_resolved` `not_paid`, and
the writer returns the hold (`ledgers.rs:4978-4983`, `resolve_ambiguous`). That function checks
that the attempt is named by the proof, the occurrence, and that no outcome of the attempt is live
(`ledgers.rs:4894-4932`). It never asks whether any other send or bump of the withdrawal can still
be mined. On `BTC/bitcoin` every authorized attempt of an `ambiguous` withdrawal is live
(`ledgers.rs:323-324`), and a prepared attempt's bytes are in the journal, so anyone who reads it
can broadcast them (record format 2, the state machine, `001c-record-format-2.md:153`).

So: a send is prepared and its bytes went out earlier (or may have). Custody reports a failure that
names a stranger's transaction (custody PR #33's fixture `UnsentNamedElsewhere` names one that
spends none of our coins). Both operators sign `not_paid`, the hold returns, then the send
confirms. The customer has the refund and the payment.

Nothing books that payment after the fact. A `withdrawal_completed` is refused from `failed`
(`ledgers.rs:5150-5154`), and a `withdrawal_paid_twice` needs a live completion (`001c:153`). The
payment shows only as a reconciliation shortage, which pauses the rail; the house takes the loss
with `house_adjusted`. So the rule has to prevent the double payment; no record can book it later.

Custody PR #33 stops custody broadcasting while ambiguous, but it cannot recall bytes already
sent. Custody #34 adds a read-then-act window: the pass reads a withdrawal as not ambiguous and
sends its bytes after it turned ambiguous.

## 2. What already exists, so the rule does not repeat it

- **A failure that relates** (1zo rule 1; `relates`, `ledgers.rs:5998-6028`). If every spender is
  one of our own prepared attempts that shares an outpoint or nonce and is not a send or bump of
  this withdrawal, for example our own final cancel, the writer returns the hold. From `ambiguous`
  this is taken as the next occurrence (`ledgers.rs:6078`). This is already the "dead by our own
  spend" proof, so the rule below adds no second form of it.
- **A completion from `ambiguous`** (`ledgers.rs:5150`): if the send confirms first, it is booked
  once.
- **`paid` from `ambiguous`**: both operators book a payment. Unchanged.
- **Ethereum nonce deaths**: a live `attempt_execution_failed` kills every attempt at its nonce
  (`executed`, `ledgers.rs:5210-5216`; `live` excludes it, `ledgers.rs:5231-5240`), and a live
  `not_paid` with a receipt kills its nonce (`live_authorization`, `ledgers.rs:326-331`).
- **Gas on Ethereum resolutions**: the live writer already refuses a pilot-rules Ethereum
  resolution without a receipt (`ETH_RESOLUTION_GAS_NEEDED`, `book.rs:490-493`).
- **`paid_twice`** covers two of our attempts both paid after a completion. It does not cover a
  payment after a refund (section 1).

## 3. Dead, per rail

An attempt is **dead** when no bytes of it can ever be mined again. "Never broadcast" is not dead.
The journal cannot prove it: journaled bytes can be broadcast by anyone who reads the journal
(`001c:153`), and an authorized attempt that was never prepared may still have a signature
(`001c:177`; `001zs` section 2.3). A later send also proves the claim false. Dead is different: once
an input is spent at finality, no later send can bring the attempt back. So the rule below holds
however the journal orders a resolution and a send (section 7).

- **Bitcoin.** One outpoint of its authorization is spent, at 6 confirmations (`001m:310`), by
  another transaction. The journal can show this only when the spender is our own journaled attempt.
  Custody reports that as a failure that relates (section 2), and that failure already ends the
  ambiguity. A stranger's spend cannot be shown by any record: the writer sees no chain, and a
  proof spender is only a block and a txid (`custody_kinds.rs:67-81`). So while a Bitcoin
  withdrawal is `ambiguous`, none of its live sends or bumps is ever dead by a record.
- **Ethereum (USDT/ethereum and house operations).** Its nonce is consumed at or below the agreed
  finalized cut (`001m:310`) by any transaction from the house. The records that show it are a live
  `attempt_execution_failed` (custody's `execution_failed` route) or the receipt that the
  `not_paid` itself carries (plan 1zr check 8: a mined, reverted attempt at that nonce). The
  receipt's gas and fee are checked against the attempt's terms (`receipt_within`,
  `ledgers.rs:5007`).

No new record kind and no new field: the evidence is custody's existing `failed` and
`execution_failed` routes and the operators' existing `attempt_resolved`.

## 4. The rule

In a pilot-rules journal, the live writer accepts an `attempt_resolved` `not_paid` of an
`ambiguous` withdrawal only when every live authorized `send` and `bump` of it, prepared or not, is
dead by a record (section 3). For each rail:

1. **Bitcoin:** refused. The withdrawal ends by a failure that relates (after our own cancel,
   section 5), by a completion, or by both operators' `paid`.
2. **Ethereum:** taken only when the resolution carries its receipt (already so, `book.rs:490-493`)
   and every live authorized `send` and `bump` of the withdrawal shares the named attempt's nonce.
   With two live nonces (a reopening revived one, `001c:184`), it is refused, as a resolution
   outside `ambiguous` already is (`ledgers.rs:4790-4796`).

`paid` and the format of every record stay as they are. A live `cancel` does not block a `not_paid`:
it pays only the house. If it lands after the refund, that is a house gain that reconciliation
shows.

## 5. Killing a live attempt: our own cancel, from `ambiguous`

A Bitcoin attempt whose coins are unspent stays live for ever, even if its bytes were never sent.
The only way to end it is to spend its coins to ourselves. Today that is refused from `ambiguous`:
`may_authorize` and `prepare_check` take nothing there (`ledgers.rs:1303-1310`, `4041-4048`), and
the line checker agrees (`check/journal_lines.py:2052-2060`; `001c:180`, "an attempt, a
preparation and a cancel are refused").

Change (record format 2 semantics, no grammar change): from `ambiguous`, an `attempt_authorized`
of kind `cancel` and its `withdrawal_prepared` are taken, on a paused rail too (the cancel exemption
already in `prepare_check`, `ledgers.rs:4021-4029`). They move no money, and the withdrawal **stays
`ambiguous`**, where every other preparation makes it `sending` (`ledgers.rs:4613`). Its hold and
its live failure stay. A `send` or `bump` authorization from `ambiguous` stays refused. The existing
conflict rule gives the cancel at least one outpoint of every earlier authorized attempt (Bitcoin)
or a live nonce (Ethereum) (`001c:181`). Its `withdrawal_broadcast` is taken in any state
(`ledgers.rs:4672-4697`).

The procedure, run by the custody service and recorded by existing routes:

1. `POST /internal/v1/authorize` a `cancel` that spends the unspent outpoints of the live attempts,
   to the rail's house address, at a fee above every earlier attempt's (Bitcoin Core's replacement
   rules; the manual adapter has the owner sign it on the device, `001zs` section 2.3).
2. `POST /internal/v1/prepared`, then `POST /internal/v1/broadcast`.
3. If the cancel is final at 6 confirmations, `POST /internal/v1/failed` with a proof naming the
   cancel as the spender of each live send and bump. That proof relates, so `failed` follows, the
   hold returns once, and the house pays the cancel's fee (`ledgers.rs:6163-6196`).
4. If our send confirms instead, `POST /internal/v1/completed` books the payment (`ledgers.rs:5150`).
   The cancel is dead and nothing is refunded.

On Ethereum the same cancel at the live nonce works, and so does step 3's failure in plan 1zr's gas
form. Both operators' receipt `not_paid` (section 4.2) is the other way out.

## 6. The refusal, and what the operator sees

- The writer refuses before it clones its ledgers. It writes nothing, moves no balance and leaves
  the state `ambiguous`. The operator listener answers 409 `{"code": "refused", "reason": …}`
  (`internal_protocol.rs:2356-2359`). The reason is a new constant in `ledgers.rs`, beside
  `KILLED` and `RECEIPT_ONCE` (`ledgers.rs:447-476`):
  `NOT_PAID_LIVE = "a not_paid of an ambiguous withdrawal needs every send and bump dead"`,
  followed by `: attempt <n> (<kind>, <txid or "unprepared">) can still be mined`. Tests match the
  constant.
- The operator tool's text for a `not_paid` (`fbx-operator/src/lib.rs:705-720`) gains one sentence
  before anyone signs: "The writer takes this only if no send or bump of the withdrawal can still be
  mined; on Bitcoin, end it with our own cancel instead." A refusal is printed as it is today
  (`lib.rs:993`), reason included. The nonce the signatures used is not consumed, because nothing
  was written.

## 7. The custody window (#34)

**What the exchange guarantees.** Each custody or operator call runs its checks and its write in
one writer turn (`Writer::custody_call`, `writer.rs:2775`), so the journal orders every broadcast,
failure and resolution one after another. Under this rule a refund comes only from a record that
says the attempt cannot be mined again:

- **Bitcoin:** the refund needs our own cancel final, so the send's outpoint is gone. A late send
  either loses to the cancel (then it is dead, and the refund is right) or wins (then the cancel is
  dead, the completion is booked, and the failure naming the cancel is never true). Exactly one
  happens. A `withdrawal_broadcast` of the late send is still taken as a fact in any state, and it
  changes nothing.
- **Ethereum:** the refund needs the only live nonce consumed. Bytes sent later at that nonce are
  invalid.

**Where the race is not closed.**

1. The writer still trusts custody's "final" (as plan 1zo does). A reorganisation deeper than 6
   blocks, or a hostile service, can still double pay. The backstop is reconciliation's shortage
   pause and G11's alarm.
2. **Theft:** a stranger spends every outpoint of a live attempt (our key leaked). The attempt
   really is dead, but no record can show it, and no cancel can be authorized (no outpoint is left
   to share). The hold stays `ambiguous`. See section 13.
3. An authorized attempt that was never prepared, mined while the withdrawal is `ambiguous`, cannot
   be journaled. Plan 1zs's R1x recovery preparation is taken only from `requested`, `sending` or
   `in_flight` (`001zs` section 2.4). Nothing double pays: the cancel can never be final, so no
   refund comes. But the withdrawal stays `ambiguous` until R1x is extended (not in this plan).
4. Custody's own read-then-send still needs custody PR #33's rule (no bytes but a cancel's while
   ambiguous) and a fresh read before each send. The exchange rule makes a late send harmless; it
   does not make custody's read atomic.

## 8. Compatibility and format

- **No journal format change.** No kind, field or grammar changes. The vectors do not change: the
  `attempt_resolved` lines in `record_lines_mainnet.json` and `record_lines_pilot_eth.json` are
  all `paid` (`grep -c attempt_resolved crates/fbx-journal/tests/*.json` gives 1 and 2). So
  `APPEND_FUZZ_V21_*` do not move.
- **Section 4's rule is live-writer only,** in `Book::pilot_inventory` beside
  `refuse_without_gas` (`book.rs:490-493` for record format 2's form, `book.rs:549` for plan 1zr's).
  It is not in `Ledgers::resolve`, which replay runs (`ledgers.rs:2865`). This follows plan 1zr S6
  row 3's precedent: a stricter writer rule, so every journal the writer books still passes the line
  checker. A journal that holds a `not_paid` taken under the old rule replays to the same state.
- **Section 5's cancel is a loosening of replay and of the line checker.** No old journal holds
  one (it was refused), so every old journal replays the same. A journal with one would be refused
  by a release from before it (001zn, one release back). That costs nothing now: no pilot-rules
  journal can launch (`pilot_launch_refusal`, `writer.rs:313-326`). It needs the 1c text, the
  checker and `check/journal_lines_selftest.py`.
- **Which journals.** Only pilot-rules journals can be ambiguous. In a test journal every proof
  relates (`ledgers.rs:5999-6001`). The pilot runs test-rules journals, so nothing on the pilot
  changes. The rule is tied to pilot rules, not to a record-format version.

## 9. Build or buy

This is our own state machine's rule. Plan 1zo recorded the search: custody vendors send an
unexplained outcome to manual review, and no library holds this rule. The cancel is Bitcoin's
standard replace-by-fee double spend to ourselves. Bitcoin Core builds and relays it; we write no
transaction logic.

## 10. Acceptance tests (each red on main unless marked)

Writer tests (`crates/fbx-server/tests/writer.rs`) use the mainnet vector's BTC withdrawal 27
(`w27_ambiguous`, `writer.rs:18228`) and the plan 1zr Ethereum vector. Each test ends with a
restart from the launch, then compares watch, withdrawals, funds and holds:

| # | Test | Red on main because |
|---|---|---|
| T1 | `a_bitcoin_not_paid_of_an_ambiguous_withdrawal_is_refused_and_changes_nothing`: both keys; reason starts with `NOT_PAID_LIVE`; record count, funds, holds and state are unchanged; a later `paid` of the same attempt is still taken | main returns the hold |
| T2 | `an_ambiguous_bitcoin_withdrawal_ends_by_its_own_final_cancel_once`: cancel authorized and prepared from `ambiguous` (state stays `ambiguous`, hold unchanged), a `bump` authorization refused, the failure naming the cancel returns the hold once, its repeat writes nothing | main refuses the cancel |
| T3 | `a_late_send_that_beats_the_cancel_pays_once_and_never_refunds`: after T2's cancel, the send's broadcast and completion are taken (`completed`, paid once); a failure naming the cancel is then refused | main refuses the cancel |
| T4 | `an_ethereum_not_paid_needs_every_live_attempt_at_its_receipt_nonce`: two live nonces (a reopened execution) refused; one nonce taken, the hold returns once | main takes both |
| T5 | `the_live_writer_refuses_a_not_paid_that_replay_still_takes`: an old-rule Bitcoin `not_paid` appended as raw lines replays to `failed` with the hold returned; the same body on the operator route of a twin writer is refused | main's route takes it |
| T6 | `the_operator_tool_shows_why_a_not_paid_was_refused` (`fbx-operator/tests/operator.rs`): the shown text has the new sentence; a refused submit prints the reason | main takes it |
| T7 | `check/journal_lines_selftest.py`: a planted journal with a cancel from `ambiguous` passes; one with a `send` from `ambiguous` is refused | main's checker refuses the cancel |

Existing tests whose expectation this plan reverses on purpose: `writer.rs` 18351, 18468 and 18759
(Bitcoin `not_paid` taken from `ambiguous`), and `fbx-api/tests/http.rs:17368` (watch of a Bitcoin
`not_paid`, made by the live writer). Each moves to the Ethereum vector, or to T5's replayed
journal, keeping what it asserts. The test diff names each one in its commit.

## 11. Wrong builds (each turns a named test red)

| # | Wrong build | Red |
|---|---|---|
| W1 | the Bitcoin refusal left out | T1, T6 |
| W2 | the Ethereum check counts only prepared attempts, or only the named one | T4 |
| W3 | the rule put in `Ledgers::resolve` (replay too) | T5 |
| W4 | a cancel's preparation from `ambiguous` makes it `sending` | T2, T3 |
| W5 | any kind authorized from `ambiguous`, not only `cancel` | T2, T7 |
| W6 | the refusal written, or the hold moved before the refusal | T1 |

## 12. Prove-on

- fbx-exchange CI `quick` and `check` jobs. Locally, one cargo at a time:
  `cargo +1.96.0 test -p fbx-server --test writer ambiguous`, the fbx-operator and fbx-api suites,
  `python3 check/journal_lines.py` (vectors unchanged, exit 0) and
  `python3 check/journal_lines_selftest.py`.
- A production-shaped rehearsal in fbx-custody (S3): a real pilot-rules journal on regtest with the
  pinned exchange (custody's `PilotWorld`). Run 1: an ambiguous withdrawal whose send bytes reached
  the node; custody cancels, mines 6 blocks, the hold returns once, and the send never confirms.
  Run 2: the send is mined first; it completes, the cancel is dead, and nothing is refunded. Both
  operators' `not_paid` on Bitcoin is refused in both runs.

## 13. Slices (at most two in flight)

1. **S1, fbx-exchange, class A: the cancel from `ambiguous`.** Changes `may_authorize`,
   `prepare_check` and the state after a preparation in `ledgers.rs`, the checker and its
   self-test, and the 1c "Ambiguous failure" bullet and plan 1zo item 3. Tests T2, T3, T7 first,
   then code.
2. **S2, fbx-exchange, class A, after S1: the `not_paid` rule.** Changes `Book::pilot_inventory`,
   adds `NOT_PAID_LIVE`, and changes the operator tool text. Tests T1, T4, T5, T6 and the reversed
   tests first, then code. 1c's "Resolving an ambiguous failure" gains the live-writer sentence.
3. **S3, fbx-custody, class A, after S2: kill instead of asking for `not_paid`.** While a
   withdrawal is ambiguous, custody broadcasts a cancel's bytes (and only those). It authorizes
   and prepares the cancel when its node shows an unspent outpoint of every live attempt. It pages
   "theft" when it cannot. `Dispatch::Resolve { paid: false }` on Bitcoin becomes the cancel. It
   reverses PR #33's `a_pilot_journal_ends_its_ambiguity_on_two_keys_once` and
   `..._never_broadcasts_an_ambiguous_attempt_the_operators_refund` (both rely on a Bitcoin
   `not_paid`), moves the exchange pin, and closes custody #34 with section 7.

## 14. Open decision for the owner

**Theft on Bitcoin (section 7, item 2): when a stranger has spent every coin of a live attempt,
does the hold stay `ambiguous` until a later record format adds a record for it?** Recommended:
yes, for the pilot. A stranger spending our coins means a key leaked, and that stops the pilot
anyway. The testers are the owner and one named tester, under the pilot caps. Any two-key escape
that the writer cannot check brings back this issue's hazard for a false proof. The alternative is
to take a two-key `not_paid` on Bitcoin when every proof spender is a stranger's and the rail is
paused. That reopens #471 for a proof like `UnsentNamedElsewhere`.

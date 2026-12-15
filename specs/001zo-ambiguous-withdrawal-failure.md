# Plan 1zo: a failure the writer cannot prove never releases a hold (gate G3, issue #293)

Status: plan, 2026-12-04. Class A (money, custody records). Measured on `origin/main` 357e5701.

## Problem

In a mainnet journal the writer takes any `withdrawal_failed` whose proof names every live
authorized `send` and `bump` and whose `network_fee` adds up, and returns the hold to the account
(`ledgers.rs` `fail_check`, `book.rs` `fail`). The spenders in the proof are only a `block` and a
`txid` each, and the writer sees no chain (record format 2, "What replay cannot check"). Its own
unit test takes a proof whose spenders it cannot relate to any attempt
(`failure_proofs_name_every_live_send_and_bump_but_the_writer_cannot_check_the_spenders`), and it
also takes a proof whose spender is the send's own `txid`: the report itself says the payment is
in a block. A faulty or hostile custody report, or a plain mistake, therefore refunds a withdrawal
that was paid: the customer is paid and refunded.

## The rule (mainnet journals only)

A spender **relates** to an entry of a failure proof when its `txid` is the `txid` of a journaled
prepared attempt P (any withdrawal, the same network) such that P is not a `send` or `bump` of
this withdrawal (those pay its destination: a cancel of this withdrawal pays the house, and an
attempt of another withdrawal is accounted for under that withdrawal), and P's authorized
`inputs_or_nonce` share an outpoint or the nonce with the entry attempt's authorized
`inputs_or_nonce`. A proof **relates** when every spender of every entry relates. A proof with no
entries relates (every attempt is dead by a live `not_paid` resolution, which two operators
signed).

1. A `withdrawal_failed` whose proof relates is taken as today: `failed`, the hold returns, the fee
   coin's house pays `network_fee`.
2. A `withdrawal_failed` whose proof does not relate is still journaled (it passes every check it
   passes today: key, occurrence, state, proof entries, fee sum), so the journal keeps the report,
   but it **moves nothing**: no balance block, the hold stays, the house pays nothing. The
   withdrawal is **`ambiguous`**. Its failure is live (so `watch` returns it and reconciliation
   leaves its attempts out of `final_unjournaled_out`: if the payment went out, the next
   reconciliation shows a shortage of the paid amount and its fee, and the shortage pauses the
   rail, section 4 and 1m section 5).
3. From `ambiguous` only these are taken:
   - a repeat of the same `failed` call: answered with the first record;
   - a `withdrawal_failed` whose proof relates (the next occurrence): the ambiguous failure ends,
     the new one is live, the withdrawal is `failed` and the hold returns, once;
   - a `withdrawal_completed` of a prepared `send` or `bump`: the ambiguous failure ends, the
     withdrawal is `completed` as from `in_flight`;
   - an `attempt_resolved` signed by **both** operators (the existing pilot signature rule: every
     signed pilot kind but a service `rail_paused` needs both keys, `custody_kinds.rs:1063`), on
     any rail, paused or not. It names an attempt of the ambiguous failure's proof. `paid` needs a
     prepared `send` or `bump` and books it as a completion (the ambiguous failure ends,
     `completed`). `not_paid` makes the ambiguous failure the withdrawal's failure, booked as one that
     relates: `failed`, the hold returns, the house pays that failure's `network_fee` once (the
     resolution's own fee is 0). A stranger's spend of our coins is a house loss, booked with
     `house_adjusted`;
   - `withdrawal_broadcast` (any state, as today).
   Everything else is refused: a different proof that does not relate, a reversal of the
   ambiguous failure, a new attempt or preparation, a cancel by the user, a one-key resolution.
4. A resolution made from `ambiguous` is undone only as follows: a `paid` one is reopened as a
   paid resolution is today, but the withdrawal goes to `in_flight`, never back to `ambiguous`; a
   `not_paid` one is not reopened, and the failure it made is not reversed by a
   `withdrawal_failure_reversed`: both operators decided it, so one custody report cannot take
   the hold back or free the attempt again (Codex review 1, P1); a correction is the
   operators' `house_adjusted`. The custody listener's `watch` view reports the resolution
   explicitly, in `resolutions`: the decision, the `attempt_resolved` record's position, and
   that both operators signed it, so the service does not infer it from whether a proof relates
   (spec 1o section 3).
5. Test journals are unchanged: no real money, and spec 3a-3's test-journal rule fails an attempt
   a stranger's spend killed.

So a hold is released only by a failure the writer can relate to its own attempts, or by both
operators. One custody report, or one operator, cannot release it.

## Format decision

No new kind and no new field: every line keeps its grammar, so the Rust line vectors, the
signatures and `record_lines_mainnet.json` are unchanged (it holds no `withdrawal_failed`). It is
an amendment of record format 2's mainnet semantics: the state machine gains `ambiguous`, and a
`withdrawal_failed`'s money moves depend on whether its proof relates. That needs, in this order:
the 1c text (mainnet "Failure" and "Resolution" bullets, the state list), the line checker
(`check/journal_lines.py`) and its self-test (`check/journal_lines_selftest.py`, planted journals
that pass and breaches it refuses), then encoding 4's `state` value `ambiguous` and the
resolution's `before` (`check/snapshot_encoding_4.md`, `.py`, `state4.rs`). No mainnet journal or
snapshot exists yet (`fbx-api/src/launch_terms.rs`: test journals only), so nothing journaled
changes meaning.

Build or buy: searched (2026-12-04) for an existing rule; custody vendors (Fireblocks, Cobo) send
an unexplained on-chain outcome to manual review before any credit, which is this rule; there is
no library for it, so it is our state machine's rule.

## Tests, each red on main

Writer tests (`crates/fbx-server/tests/writer.rs`) on the mainnet vector journal's BTC
withdrawal 27 (send authorized, prepared, broadcast and sent by line 32, completed at 33):

| # | Test | Red on main because |
|---|---|---|
| 1 | `a_failure_naming_the_paid_send_after_its_completion_leaves_the_hold_ambiguous`: completion, reopening, then a failure whose spender is the send itself | main returns the hold and books the fee |
| 2 | `a_failure_spent_by_our_own_cancel_releases_the_hold_once`: a cancel of the same input to the house, prepared; the failure names it; a repeat writes nothing | passes on main; kept as the liveness guard (listed, not red) |
| 3 | `a_failure_naming_a_strangers_spender_leaves_the_hold_ambiguous` | main returns the hold |
| 4 | `an_ambiguous_withdrawal_fails_on_a_later_proof_that_relates` | main has no ambiguous state |
| 5 | `an_ambiguous_withdrawal_needs_both_operators_to_resolve` (one key refused; both: `not_paid` returns the hold; `paid` completes) | main refuses a BTC resolution |
| 6 | each of 1-5 ends with a restart from the launch and a compare of watch, withdrawals, funds and holds | follows 1-5 |
| 7 | each of 1-5 checks, after every record, that customers' available plus held plus reserved never passes `cut(BTC).owed`, and that an ambiguous report changes no customer's funds | main breaks it in 1 |

Unit tests (`ledgers.rs`): the existing test above becomes
`failure_proofs_name_every_live_send_and_bump_and_a_spender_the_writer_cannot_relate_is_ambiguous`
(changed deliberately: the unrelated proof is now ambiguous, not a release), plus a relating
Ethereum cancel at the same nonce.

Wrong builds, each turning a named test red: (a) every proof relates; (b) a relating failure
from `ambiguous` returns the hold twice; (c) a resolution taken with one key.

## What the user sees (report, not changed here)

`GET /v1/withdrawals` gives `state`; `deploy/front/site/app.js:2331` (`withdrawalWords`) prints a
sentence per state: requested "Requested: waiting to be sent." (with Cancel), sending "Being
sent.", in_flight "Sent: transaction …, N confirmations.", completed "Completed: transaction …, in
block …", cancelled "Cancelled: the amount is back in your available balance.", failed "Failed.
The held amount is back in your available balance." An unknown state prints the raw word
("ambiguous."), and `LIVE` (`app.js:106`) leaves it out. Needed (G17): "Under review: custody
reported this withdrawal as failed, but we could not confirm it. The amount stays held until the
operators check the chain. It is not lost." Operators need the same list with the proof.

## Not proven here

That a relating spender is really final (the writer still sees no chain: a hostile service can
claim our cancel is final while the send is). The reconciliation shortage and G11's alarm are the
backstop. The custody service's handling of `ambiguous` (fbx-custody) and the operator command
line (G4).

## Decision: the writer does not pause the rail on an ambiguous report

Decided 2026-12-04 (coordinator, for the owner): an ambiguous report does not pause the rail by
itself, for now. Reason: the report moves no money, so nothing is at risk while the hold stays;
the custody service already pauses with `uncertain_send` when it sees a stranger's spend (spec
3a-3, "Spenders first"); and if the payment really went out, the next reconciliation shows a
shortage of the paid amount and its fee, and a shortage pauses the rail (1c section 4, 1m section
5). The backstop for a faulty service that neither pauses nor reconciles is the daily
reconciliation alarm, gate G11, which pages a person. A writer-side pause would need a new pause
cause in the record format; revisit it if G11's alarm proves too slow.

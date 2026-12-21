# Plan 1zzc: a refund from `ambiguous` only from a failure that relates (issue #471)

Status: plan, draft 2, 2026-12-22 (draft 1 `293bfa9c`; Codex plan review 1: REWORK, answered in
section 12). Class A (money, journal, custody). Issue fbx-exchange #471, related fbx-custody #34.
Read at fbx-exchange `8e5fa1c6` (origin/main); line numbers are there. Amends plan 1zo ("The rule",
item 3) and record format 2's "Ambiguous failure" and "Resolving an ambiguous failure". No product
code changes before this plan is approved. Gate G5 lifts `PILOT_LAUNCH_LATER` only on section 9's
conditions.

## 1. Problem, with evidence

A withdrawal is `ambiguous` when custody reports a failure whose proof the writer cannot relate to
our own attempts (plan 1zo). Both operators may then sign `attempt_resolved` `not_paid`, and the
writer returns the hold (`ledgers.rs:4978-4983`, `resolve_ambiguous`). That function checks that
the proof names the attempt, the occurrence, and that the attempt has no live outcome
(`ledgers.rs:4894-4932`). It never asks whether another send or bump can still be mined. On
`BTC/bitcoin` every authorized attempt of an `ambiguous` withdrawal is live (`ledgers.rs:323-324`).
A prepared attempt's bytes are in the journal, so anyone who reads it can broadcast them
(`001c-record-format-2.md:153`).

Here is how it goes wrong. A send's bytes went out earlier (or may have). Custody reports a failure
naming a stranger's transaction; custody PR #33's fixture `UnsentNamedElsewhere` names one that
spends none of our coins. Both operators sign `not_paid`, the hold returns, and then the send
confirms. The customer has both the refund and the payment.

A refund from `not_paid` also cannot be undone. Its reopening is refused (`ledgers.rs:5670-5674`),
and so is the reversal of the failure it made (`ledgers.rs:6202-6209`). A payment after it cannot
be booked either: a completion is refused from `failed` (`ledgers.rs:5150-5154`), and `paid_twice`
needs a live completion (`001c:153`). It shows only as a reconciliation shortage. Custody PR #33
stops custody broadcasting while ambiguous, but it cannot recall bytes already sent. Custody #34
adds a read-then-act window on top of that.

## 2. What already exists

- **A failure that relates** (`relates`, `ledgers.rs:5998-6028`): every spender is our own prepared
  attempt that shares an outpoint or nonce and is not a send or bump of this withdrawal, or a
  killer that a live failed execution names. From `ambiguous` it is taken as the next occurrence
  (`ledgers.rs:6078`). It returns the hold. It names every live authorized send and bump, prepared
  or not (`ledgers.rs:6091-6125`).
- **It can be undone.** If its premise leaves the chain, custody's `failure_reversed` puts the
  hold back (into debt if need be) and the withdrawal is `in_flight` again (`ledgers.rs:6198-6230`).
- **A completion from `ambiguous`** (`ledgers.rs:5150`) and both operators' `paid` book a payment
  once.
- **Ethereum nonce deaths**: a live `attempt_execution_failed` kills every attempt at its nonce
  (`ledgers.rs:5210-5240`). A reopening revives that nonce in every state, `failed` included
  (`reopen_check`, `ledgers.rs:5645-5663`; `revived`, `ledgers.rs:2794-2800`).

## 3. Why every `not_paid` from `ambiguous` goes

An attempt is **dead** when no bytes of it can ever be mined again. "Never broadcast" is not dead:
journaled bytes can be broadcast by anyone who reads the journal (`001c:153`), and an authorized
attempt that was never prepared may still have a signature (`001c:177`; `001zs` section 2.3).

- **On Bitcoin** the journal shows a death only when the spender is our own journaled attempt.
  Custody reports that as a failure that relates. A stranger's spend is only a block and a txid
  (`custody_kinds.rs:67-81`), and the writer sees no chain.
- **On Ethereum** draft 1 took a receipt `not_paid` when every live attempt shared its nonce.
  Codex review 1 (P1) showed the flaw. An earlier nonce, dead only through a live failed execution,
  is revived by a reopening after the refund, and its signed bytes then pay the customer. The
  refund cannot be undone (section 1).

Two fixes were possible. (a) Keep an Ethereum `not_paid`, require every earlier nonce of the
withdrawal to be finally consumed by a non-payment, and refuse or page on a later reopening of a
resolved withdrawal. That adds a new refusal on `reopened` and a special case per rail. (b) Refuse
`not_paid` from `ambiguous` on every rail. The only refund from `ambiguous` is then a failure that
relates, which the existing `failure_reversed` undoes when a reorganisation revives anything.
**This plan takes (b).** It adds no new reversal rule, treats both rails the same, and a reorg is
handled by the route Bitcoin already uses.

## 4. The rule

In a pilot-rules journal, the writer:

1. **Refuses every `attempt_resolved` `not_paid` of an `ambiguous` withdrawal**, on both rails and
   in both forms (record format 2's and plan 1zr's). `paid` stays as it is.
2. **Takes a `cancel` from `ambiguous`.** Its `attempt_authorized` and `withdrawal_prepared` are
   taken, on a paused rail too. They move no money, and the withdrawal **stays `ambiguous`**, with
   its hold and live failure. Today `may_authorize` and `prepare_check` take nothing from
   `ambiguous` (`ledgers.rs:1303-1310`, `4041-4048`), and a preparation makes the withdrawal
   `sending` (`ledgers.rs:4613`). The cancel already conflicts with every earlier authorized
   attempt: on Bitcoin it shares an outpoint, and on Ethereum it takes a live nonce (`001c:181`).
   With two live Ethereum nonces, one cancel per nonce is needed. A `send` or `bump` stays refused.
3. **Takes an `attempt_execution_failed` from `ambiguous`**, on a paused rail too. Today it is taken
   only from `sending` or `in_flight` (`ledgers.rs:5355`), and the live writer refuses it on a
   paused rail (`001zr` S6 row 3). It moves only the gas from the ETH house, and the withdrawal
   stays `ambiguous`. It is how a mined, reverted send kills its own nonce. The refund still needs
   the failure that relates, and a reopening undoes the execution.
4. **Takes R1x's preparation-and-completion from `ambiguous`** (`Book::prepare_recovery`,
   `book.rs:1419`; `Writer::recovery_prepared`, `writer.rs:2281`). This covers any live authorized
   `send` or `bump` with no `withdrawal_prepared`, whatever its age and the rail's flags. It is taken
   only in one transaction with that attempt's final completion and is never broadcast, as R1x is
   (`001zs` section 2.4). Today R1x needs `requested`, `sending` or `in_flight` and a pause
   (`ledgers.rs:4122-4128`). This is the exit for a stray signature mined while ambiguous (Codex
   P2-4).

Items 2 to 4 loosen replay: an older release refuses a journal that holds one. Item 1 is in the
writer and in replay alike (section 8).

## 5. The procedure: custody kills, then reports

The custody service runs it (fbx-custody, S2). Every step is an existing route.

1. **Read the chain.** For each outpoint (or nonce) of each live send and bump, custody's node shows
   one of these. Unspent. In its mempool, spent by a transaction T. Final (6 confirmations,
   `001m:310`; the finalized cut on Ethereum), spent by T.
2. **Classify T against the journal, never by guess.**
   - T is a send or bump of this withdrawal: once final, `POST /internal/v1/completed`.
   - T is our own cancel, or another withdrawal's attempt: once final, `POST /internal/v1/failed`
     with that spender. The proof relates.
   - T is our own send, mined and reverted (Ethereum): `POST /internal/v1/execution_failed`, then
     the failure that relates.
   - T is unknown to the journal and final: page `stranger_spend` (section 11).
3. **Cancel what is unspent or only in mempools.** `authorize`, `prepared`, `broadcast` a `cancel`.
   On Bitcoin it spends every unspent outpoint of the live attempts and pays the rail's house
   address. On Ethereum it is a zero-value transfer to the house at each live nonce. Its fee must
   meet Bitcoin Core's replacement policy (`doc/policy/mempool-replacements.md`; full RBF is the
   default since Core 28.0). Its absolute fee must be at least the sum of the fees of everything it
   replaces plus `incrementalrelayfee` times its own size, and its fee rate must be above each
   replaced one. Ethereum's replacement rule for the same nonce applies the same way. S2's first
   step is a spike: it pins these numbers with `testmempoolaccept` on regtest against the pinned
   Core before any code states them.
4. **Fit the cap.** No BTC transaction pays more than 5,000 sat (`001m:380`, `633`). So the adapter
   refuses a `send` or `bump` whose fee leaves less than one cancel's replacement fee under the cap.
   This is the **cancel reserve**, pinned by the spike. It is a custody rule: the writer cannot see
   a Bitcoin fee (`001c:183`, "`network_fee` cannot be checked"). The cancel's value is the inputs
   it spends. If those cannot cover its fee and a non-dust house output, it is not built.
5. **Escalate without crying theft.** If no valid cancel fits (cap, value, or a competitor custody
   cannot outbid), custody pages `cancel_blocked` with the numbers. The hold stays `ambiguous`,
   which is safe. The owner either raises the adapter's cap for that one cancel (001zs item 7) or
   waits for the competitor to confirm (then step 2 applies) or to leave the mempools.

Custody broadcasts no bytes but a cancel's while ambiguous. This keeps custody PR #33's rule, with
the cancel as its one exception.

## 6. The refusal, and what the operator sees

- The writer refuses before it clones its ledgers. It writes nothing, moves no balance, and leaves
  the state `ambiguous` and the signatures' nonce unused. The operator listener answers 409
  `{"code": "refused", "reason": …}` (`internal_protocol.rs:2356-2359`).
- The reason is a new constant beside `KILLED` and `RECEIPT_ONCE` (`ledgers.rs:447-476`):
  `NOT_PAID_AMBIGUOUS = "an ambiguous withdrawal is refunded only by a failure that relates: cancel
  its live attempts"`. Tests match the constant.
- The operator tool's text for a `not_paid` (`fbx-operator/src/lib.rs:705-720`) says, when the
  withdrawal is ambiguous, that it will be refused, and why. The tool cannot read the state, because
  the operator listener has no read route (`internal.rs:169-191`). So the sentence is shown for
  every `not_paid`, and the refusal prints as it does today (`lib.rs:993`).

## 7. The custody window (#34): what is closed and what is not

Each custody or operator call checks and writes in one writer turn (`Writer::custody_call`,
`writer.rs:2775`). The journal therefore puts every broadcast, failure and preparation in one order.
Under the rule a refund needs our own spend to be final (Bitcoin) or our own consumption of every
live nonce to be final (Ethereum). A send that custody pushes late either loses to the cancel (then
it is dead, and the refund is right) or wins it (then the completion is booked and no failure that
relates can be true). No order of calls gives both.

**Not closed or not claimed:**

1. The writer trusts custody's "final", as plan 1zo does. A reorg deeper than finality, or a
   hostile service, can still double pay. Reversal by `failure_reversed`, the reconciliation
   shortage pause and G11's alarm remain the backstop.
2. A late send's report may never enter the journal. A `withdrawal_broadcast` is taken in every
   withdrawal state, but not unconditionally. It is refused before the attempt's preparation, for a
   recovery preparation, and for a first non-cancel broadcast on a paused rail
   (`ledgers.rs:4672-4697`). The rule makes the late network send harmless. It does not record it.
3. Custody's read and send are not atomic. The exchange rule removes the harm, not the window.
   Custody still rereads before each send.
4. Theft (section 11).

## 8. Compatibility, format and rollout

- **No journal format change.** No kind, field or grammar changes, and the vectors do not change:
  their three `attempt_resolved` lines are all `paid`
  (`grep -c attempt_resolved crates/fbx-journal/tests/*.json`). So `APPEND_FUZZ_V21_*` do not move.
- **Item 1 is in replay too** (`Ledgers::resolve`, `ledgers.rs:4773`, and the line checker,
  `check/journal_lines.py:2160`). Draft 1 made it live-only. Codex P2-2 showed that a release
  without the rule could still take the refund on takeover, so the release gate below covers that.
  Putting it in replay as well means no writer with this code takes it on any path. A journal that
  already holds an old-rule `not_paid` would then stop replaying. There is none outside test runs:
  no pilot-rules journal can launch (`pilot_launch_refusal`, `writer.rs:313-326`), and the pilot
  runs test-rules journals, where every proof relates (`ledgers.rs:5999-6001`). The rule is tied to
  pilot rules, not to a format version.
- **Release gate (readers-first pattern, plan 1zz 5.1).** The rollout already refuses a rollout
  whose running or rolled release lacks a marker constant (`readers_first` and `holds_readers`,
  `deploy/aws/pilot-rollout.sh:786-798`). This plan adds the same check with marker
  `NOT_PAID_AMBIGUOUS` (`git grep` in `crates/fbx-server/src/ledgers.rs`). The check refuses every
  rollout to or from a release without it when the host's journal is pilot-rules. It covers every
  writer image the rollout starts, the standby included. `check/pilot_rollout_selftest.py` gains
  its cases.
- **One exchange PR.** Items 1 to 4 land together, so no exchange release has the cancel without
  the refusal, or the refusal without the exits.

## 9. Gate G5 conditions (added by this plan)

`PILOT_LAUNCH_LATER` stays until all of these hold. Until then no pilot-rules journal runs, so
the release between S1 and S2 never operates one.

1. S1 (exchange) and S2 (custody) are merged, and custody's exchange pin holds S1.
2. The rollout's marker check is on main and green in `pilot_rollout_selftest.py`.
3. Section 10's regtest rehearsal passes on the pinned pair.

## 10. Prove-on

- fbx-exchange CI `quick` and `check` jobs. Locally, one cargo at a time:
  `cargo +1.96.0 test -p fbx-server --test writer ambiguous`, the fbx-api and fbx-operator suites,
  `python3 check/journal_lines.py`, `python3 check/journal_lines_selftest.py` and
  `python3 check/pilot_rollout_selftest.py`, each judged by its exit code.
- Production-shaped rehearsal in fbx-custody: a real pilot-rules journal on regtest with the pinned
  exchange (custody's `PilotWorld`). It has four runs:
  1. The send's bytes are in the node's mempool. Custody cancels under the cap, mines 6 blocks, and
     the hold returns once.
  2. The send is mined first. It completes, and nothing is refunded.
  3. A signature of an unprepared send is mined. R1x from `ambiguous` completes it.
  4. The replacement fee would pass the cap. Custody pages `cancel_blocked` and the hold stays.

  In every run, both operators' `not_paid` is refused.

## 11. Open decision for the owner

**Theft: when a stranger has finally spent every coin of a live attempt (or our nonce), does the
hold stay `ambiguous` until a later record format adds a record for it?** Recommended: yes, for the
pilot. A stranger spending our coins means a key leaked, and that stops the pilot. The testers are
the owner and one named tester, under the caps. Any two-key escape the writer cannot check brings
back this issue for a false proof such as `UnsentNamedElsewhere`.

## 12. Review round 1 (Codex, on `293bfa9c`, REWORK)

| # | Finding | Answer | Where |
|---|---|---|---|
| P1 | An Ethereum nonce excluded as dead is revived after a receipt `not_paid` refund, and that refund cannot be undone | Fixed. Every `not_paid` from `ambiguous` is refused; the only refund is a failure that relates, which `failure_reversed` undoes (verified `ledgers.rs:5645-5663`, `5670`, `6198-6230`) | 3, 4.1 |
| P2-2 | A live-only refusal vanishes on takeover by an older writer | Fixed. Replay and the checker enforce it too, the rollout's marker check covers every release, and it is a G5 condition | 8, 9, A |
| P2-3 | The cancel can strand a hold: Core's replacement rules, the 5,000 sat cap, input value; and "theft" misdiagnoses our own spends | Fixed. Fee per Core's policy, pinned by a spike; a cancel reserve under the cap; spenders classified against the journal; `cancel_blocked` escalation | 5 |
| P2-4 | A mined unprepared attempt has no exit from `ambiguous` | Fixed. R1x preparation-and-completion taken from `ambiguous` | 4.4 |
| P2-5 | Merge order safe only under an unstated gate | Fixed. One exchange PR; G5 conditions named | 8, 9 |
| P2-6 | Tests miss central edges | Fixed. Appendix A, T1 to T12 and W1 to W10 | A |
| P3 | Broadcast and window claims too broad | Fixed. Limits stated (`ledgers.rs:4672-4697`) | 7 |

## 13. Build or buy

This is our own state machine's rule. Plan 1zo recorded the search: vendors send an unexplained
outcome to manual review, and no library holds it. The cancel is Bitcoin's standard
replace-by-fee double spend to ourselves. Bitcoin Core builds and relays it, and its replacement
policy is the rule we follow, not one we write.

## 14. Slices (at most two in flight)

1. **S1, fbx-exchange, class A, one PR.** Section 4 items 1 to 4 in `ledgers.rs` and `book.rs`,
   `NOT_PAID_AMBIGUOUS`, the checker and its self-test, the 1c and 1zo text, the operator tool
   sentence, the rollout marker check and its self-test. Appendix A's tests are committed first and
   fail; the code follows.
2. **S2, fbx-custody, class A, after S1.** Section 5 (spike first), the cancel reserve in the
   adapter, the `stranger_spend` and `cancel_blocked` pages, and the four-run rehearsal. It reverses
   PR #33's `a_pilot_journal_ends_its_ambiguity_on_two_keys_once` and
   `..._never_broadcasts_an_ambiguous_attempt_the_operators_refund` (both take a `not_paid`) and
   moves the exchange pin. It closes custody #34 with section 7.

## Appendix A. Tests and wrong builds

Writer tests (`crates/fbx-server/tests/writer.rs`) use the mainnet vector's BTC withdrawal 27
(`w27_ambiguous`, `writer.rs:18228`) and the plan 1zr Ethereum vector. Each ends with a restart from
the launch, then compares watch, withdrawals, funds and holds. All are red on main.

| # | Test | Red on main because |
|---|---|---|
| T1 | `a_not_paid_of_an_ambiguous_withdrawal_is_refused_on_both_rails_and_changes_nothing`: both keys, both forms; reason `NOT_PAID_AMBIGUOUS`; record count, funds, holds, state and the nonce set unchanged; a later `paid` still taken | main returns the hold |
| T2 | `a_journal_holding_an_ambiguous_not_paid_is_refused_on_replay` | main replays it |
| T3 | `an_ambiguous_bitcoin_withdrawal_ends_by_its_own_final_cancel_once`: a send and a bump on different outpoint sets; the cancel shares one with each; state stays `ambiguous` after its authorization and preparation; a `bump` authorization refused; the failure naming the cancel under both entries returns the hold once and books the cancel's fee once; a repeat writes nothing | main refuses the cancel |
| T4 | `a_replaced_cancel_still_ends_it_once`: cancel 2 replaces cancel 1 at the same outpoints; the failure names cancel 2; cancel 1's fee is not booked | main refuses the cancel |
| T5 | `a_late_send_that_beats_the_cancel_pays_once_and_never_refunds`: the send's broadcast and completion are taken; a failure naming the cancel is then refused | main refuses the cancel |
| T6 | `a_paused_rail_takes_the_cancel_but_not_a_first_send_broadcast` | main refuses the cancel |
| T7 | `an_ethereum_ambiguous_withdrawal_ends_by_a_failed_execution_then_a_failure_that_relates`: two live nonces (one revived by a reopening, its bump unprepared), one killed by the reverted send's execution and the other by our cancel, each named in the proof; a receipt `not_paid` at the wrong nonce or with gas above the terms is refused like any `not_paid` | main refuses the execution |
| T8 | `a_reopened_execution_after_the_refund_is_answered_by_failure_reversed`: nonce 10 killed by an execution, nonce 11's failure refunds; the reopening of 10 is taken; `failure_reversed` holds again (into debt); the completion at nonce 10 pays once | main refunds by `not_paid`, which cannot be reversed |
| T9 | `a_mined_unprepared_send_completes_from_ambiguous_by_its_recovery_preparation` (and, alone, the preparation is refused) | main refuses it from `ambiguous` |
| T10 | `the_operator_tool_says_a_not_paid_of_an_ambiguous_withdrawal_is_refused` (`fbx-operator/tests/operator.rs`) | main takes it |
| T11 | `check/journal_lines_selftest.py`: cancel, execution and R1x from `ambiguous` pass; a `not_paid` and a `send` from `ambiguous` are refused | main's checker refuses the cancel |
| T12 | `check/pilot_rollout_selftest.py`: a pilot-rules host rolled to, or from, a release without the marker stops before any step; with it on both, the rollout goes on | no such check |

Existing tests whose expectation this plan reverses on purpose, each named in the test commit:
`writer.rs` 18351, 18468 and 18759, `fbx-api/tests/http.rs:17368`, and any test that takes a
`not_paid` from `ambiguous` (S1 lists them with `grep -n '"not_paid"'` over `crates/*/tests`). What
each one asserts moves to the cancel or failed-execution route.

| # | Wrong build | Red |
|---|---|---|
| W1 | the refusal on Bitcoin only | T1, T7 |
| W2 | the refusal live only, not in replay | T2 |
| W3 | a cancel preparation from `ambiguous` makes it `sending` | T3, T5 |
| W4 | any kind authorized from `ambiguous` | T3, T11 |
| W5 | the cancel's fee booked once per proof entry | T3 |
| W6 | a replaced cancel's fee booked too | T4 |
| W7 | a failed execution from `ambiguous` ends the ambiguity or returns the hold | T7 |
| W8 | R1x from `ambiguous` taken without its completion | T9 |
| W9 | the refusal written, or the hold moved before it | T1 |
| W10 | the marker checked on the rolled release only | T12 |

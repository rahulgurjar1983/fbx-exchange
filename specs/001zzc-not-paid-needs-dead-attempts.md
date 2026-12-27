# Plan 1zzc: a refund from `ambiguous` only from a failure that relates (issue #471)

Status: plan, draft 3, 2026-12-22 (draft 1 `293bfa9c`, draft 2 `25828f91`; Codex plan reviews 1
and 2: REWORK, answered in sections 12 and 12b). Class A (money, journal, custody). Issue fbx-exchange #471, related fbx-custody #34.
Read at fbx-exchange `8e5fa1c6` (origin/main); line numbers are there. Amends plan 1zo ("The rule",
item 3) and record format 2's "Ambiguous failure" and "Resolving an ambiguous failure". No product
code changes before this plan is approved. Gate G5 lifts `PILOT_LAUNCH_LATER` only on section 9's
conditions.

**Summary for the owner.**
- **The hazard.** Today, a withdrawal custody cannot explain can be refunded by both operators'
  `not_paid` while one of our signed sends can still confirm. The customer is then both paid and
  refunded.
- **The rule.** Every `not_paid` on such a withdrawal is refused. It is refunded only when our own
  cancel, or a reverted send, is final on chain, and that refund can be undone after a reorg.
- **The work.** Four PRs, with the launch gate closed throughout:
  1. A: rollout checks.
  2. B: the refusal.
  3. C: the exits, plus a one-sentence 001a amendment.
  4. D: custody and a regtest rehearsal.
- **The cost.** No journal format change. One snapshot value is widened in place, which 001a is
  amended to allow.
- **Your decision.** Should a hold stay frozen after a theft of our coins? Recommended: yes, for
  the pilot.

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
3. **Takes an `attempt_execution_failed` of a prepared send or bump from `ambiguous`**, on a
   paused rail too. Today it is taken only from `sending` or `in_flight` (`ledgers.rs:5355`), it sets
   the state to `in_flight` (`ledgers.rs:5385`), and the live writer refuses it on a paused
   rail (`001zr` S6 row 3). From `ambiguous` it moves only the gas from the ETH house, and the
   withdrawal **stays `ambiguous`**. Its `before` is `ambiguous`, which is true: that is the state it
   found and the state a reopening returns to. It is how a mined, reverted send kills its own nonce.
   The refund still needs the failure that relates, and a reopening undoes the execution. Storing
   `before` = `ambiguous` widens one snapshot value (section 8).
4. **Takes a recovery preparation from `ambiguous`, in one transaction with what the chain shows**
   (`Book::prepare_recovery`, `book.rs:1419`; `Writer::recovery_prepared`, `writer.rs:2281`). It
   covers any live authorized `send` or `bump` with no `withdrawal_prepared`, whatever its age,
   the rail's flags and the withdrawal's other live nonces. Today R1x needs `requested`, `sending`
   or `in_flight` and a pause (`ledgers.rs:4122-4128`). Two forms, neither ever broadcast (`001zs`
   section 2.4):
   - **(a) with its final completion.** The stray signature paid, so the payment is booked once and
     the ambiguity ends. On an Ethereum rail the completion carries its receipt gas exactly as an
     ordinary pilot-rules completion does (`Book::prepare_recovery_with_gas`,
     `Writer::recovery_prepared_with_gas`; replay reads the gas from the completion), and the gas
     is booked once from the ETH house; one without gas is refused as any Ethereum completion
     without gas is (Codex review of PR C, P2-1).
   - **(b) on Ethereum, with its final `attempt_execution_failed`** (item 3's form: the gas from the
     house, state stays `ambiguous`). The stray signature was mined and reverted, and its nonce is
     consumed. A failure that relates then names the execution as killer (`killers`,
     `ledgers.rs:5953-5991`). `Writer::recovery_prepared` gains this form as a new internal call body
     (`execution` in place of `landing`). Each form is refused alone, and replay refuses a recovery
     preparation not followed in its transaction by one of the two.
   - **Other live nonces (Codex review of PR C, P2-2).** From `ambiguous`, plan 1zs's one-live-nonce
     condition does not apply: each form records that one attempt exactly as an outcome of a
     prepared attempt in the same position is recorded. Form (b) kills that attempt's nonce only,
     so the withdrawal stays `ambiguous` until every other live nonce is dead and a failure that
     relates names a killer for each. Form (a) follows an ordinary completion's rule, which looks
     at no other attempt (`completion_check`): it is taken with another nonce live, as a prepared
     send's completion is, and plan 1zs's exposure (a cancel at the other nonce mined with gas no
     record books) is the same as for that completion. Outside `ambiguous`, R1x keeps the
     condition (`r1x_is_refused_with_two_live_nonces`).

Items 2 to 4 loosen replay: an older release refuses a journal that holds one. Item 1 is in the
writer and in replay alike (section 8). Draft 2 missed form (b). Without it, a mined, reverted,
unprepared Ethereum attempt had no exit (Codex review 2, P2-1).

## 5. The procedure: custody kills, then reports

The custody service runs it (fbx-custody, PR D). Every step is an existing route.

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
   replaced one. Ethereum's replacement rule for the same nonce applies the same way. PR D's first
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

- The refusal runs inside `Ledgers::resolve`, on the clone of the ledgers the writer checks a
  signed record on, so replay refuses it too. Nothing is installed or appended: the writer writes
  nothing, moves no balance, and leaves the state `ambiguous` and the signatures' nonce unused. The operator listener answers 409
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

0. **A young recovery preparation is not marked as one (known limit, PR C).** Plan 1zs marks a
   recovery preparation by age (over 60 minutes at its preparation, frozen in the snapshot's
   `time_high`), and only that mark makes the writer refuse a later `withdrawal_broadcast` or
   `withdrawal_sent` of it. An ambiguous withdrawal is not open, so its attempts' age stops, and
   item 4 takes a recovery preparation from `ambiguous` whatever its age. A young one is therefore
   not marked, and a later broadcast record of it would be taken. This is accepted for the pilot:
   a broadcast record moves no money and changes no state, a paused rail refuses a first non-cancel
   broadcast, and a mark of its own would need a new snapshot field.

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

**Why these changes may be made in place, and on what condition (Codex review 3, P2-2).** Under
001a section 2 a new or changed replay check is a format change, and so is any change to a snapshot
object's meaning. This plan changes both, so it must either pass the gate or meet a stated
exception. It does not stretch the rule. The basis and the condition:

- 001a's rule for where a format may change is about launched journals: "After launch, the only
  place a format may change is a planned-upgrade record that starts a new generation"
  (`001a-record-format-1.md:44`). For a pilot-rules journal that route does not exist at all. "A
  mainnet journal can never gain a kind later … so everything in this plan must be in the writer
  **before** the real-money journal is launched" (`001zr:51-56`): a `format_upgrade` naming a
  mainnet rail is refused (`record.rs:708-717`, `chain.rs:113-121`), and format 2 upgrades only
  from format 1. So pilot rules can be defined only before their first launch.
- The approved plans that defined pilot rules amended format 2's pilot-rules replay and encoding
  4's pilot map in place, on one stated condition. Plan 1zr: "No pilot-rules journal exists, so
  changing the mainnet form of a kind breaks no journal" (`001zr:48-50`); its encoding-4 `pilot`
  fields were "appended" in place (`001zr:287-297`). Plan 1zo widened encoding 4's `state` in place
  because "No mainnet journal or snapshot exists yet". Plan 1zs added replay rules R1 to R3 the same
  way (`001zs` section 0). Where a change reaches a journal that has launched, the repo did take the
  gate: plan 1zz S2b's snapshot change reaches the pilot's test-rules journal, so it is encoding 5.
- Readers: "A format with no required reader outside `fbx-exchange` needs no gate" (`001a:46`). For
  pilot-rules lines the readers are the writer and `check/journal_lines.py`, and they change
  together (`001zr:66-68`). This plan adds the snapshot oracles, the recovery tooling and every
  writer image to that list, through the capability marker below.

**The condition that makes it lawful:** no pilot-rules journal has ever been launched anywhere it
is retained, and every change here is reachable only in a pilot-rules journal. Both are checkable:
- The first by PR A's inventory, recorded before PRs B and C merge, and enforced from then on by
  the rollout, which refuses a pilot-rules host lacking the capability marker.
- The second from code: a test journal never becomes `ambiguous` (`ledgers.rs:5999-6001`), and
  `attempt_execution_failed` is refused outside pilot rules (`001zr:44-47`).

**The day the condition stops holding.**
- **Gate G5 lifts:** every amendment here must already be merged (section 9). After that, no
  in-place change to pilot rules is lawful, and a further change needs a new journal and key
  ceremony (`001zr:56`).
- **The inventory finds a retained pilot-rules journal before G5:** the rollout refuses it, and no
  in-place amendment may land until that journal is either discarded with the owner's consent or
  shown by the full replay below to replay under the new release.
- **A Money v0 journal launches (amended 2026-12-26 by plan 1zzh):** it is the first retained
  pilot-rules journal, the one launch `PILOT_LAUNCH_LATER` lets through (1zzh V18.5). From then
  on an in-place change to pilot-rules replay merges only after a full replay of a copy of every
  retained Money v0 journal under the new release exits 0, or after that journal is closed
  (1zzh V17, V18.6).

**Journal grammar: no change.** No kind, field or grammar changes, and the vectors do not change:
their three `attempt_resolved` lines are all `paid`
(`grep -c attempt_resolved crates/fbx-journal/tests/*.json`), and both Ethereum vector failures name
a cancel as spender (checked by script over `record_lines_pilot_eth.json`). So `APPEND_FUZZ_V21_*`
do not move. Items 1 to 4 change what replay accepts, so `check/journal_lines.py` and its self-test
change, and an older release refuses a journal holding any of them.

**Snapshot: one value widened in encodings 4 and 5, in place, under the condition above.** PR C
amends 001a's snapshot sentence (`001a-record-format-1.md:42`) in the same commit. After "Any change
to the snapshot object's fields, types, units, meaning, order or byte encoding is a new encoding."
it adds: "The one exception: an encoding may be widened in place to allow a new value of an
existing field when no journal that could hold the value is retained anywhere, and no existing
journal can reach it. The spec that does so names the journals that could hold it, and states how
the rollout's inventory shows none is retained and refuses a host that holds one." Here that is
any pilot-rules journal. PR A's inventory (`FACT journal_rules`) shows none is retained, and the
rollout refuses a pilot-rules host without the capability marker. An execution's
`state_before` is `sending` or `in_flight` in encoding 4: the Rust decoder (`encoding4.rs:1886-1888`,
which encoding 5 shares, unchanged on PR #468's `q/09`), `check/snapshot_encoding_4.py:691`,
`check/snapshot_encoding_5.py:706` and `check/snapshot_encoding_4.md:111`. The state text writes
`ambiguous` (`state4.rs:125`), but the Rust encoder and decoder refused it: plan 1zo's in-place
widening reached only the oracles and the doc, so no Rust snapshot of an ambiguous withdrawal
could be written at all. PR C ports the oracle's existing rules to `encoding4.rs`, the same in
encodings 4 and 5: `ambiguous` as a withdrawal `state` and as a resolution's `before`, its hold,
one live failure in `ambiguous`, no outflow for an ambiguous withdrawal's live failure, and a
`not_paid` resolution from `ambiguous` booking no fee. Item 3 makes `ambiguous` a value of
`state_before` too. There were two
choices. Record the execution as `in_flight` to stay inside the set: that is untrue, and a
reopening would return the withdrawal to the wrong state. Or widen the set in encodings 4 and 5
alike, in place. This plan widens it. It follows plan 1zo's precedent, which added `ambiguous` to
encoding 4's `state` and to the resolution's `before` in place, because no pilot-rules snapshot
existed. The byte layout does not change. The cost:
- The four places above, plus the line checker's snapshot projection (`journal_lines.py:2855`).
- Self-test cases in `snapshot_encoding_4_selftest.py` and `snapshot_encoding_5_selftest.py`.
- A new fixed state with an ambiguous execution, for encodings 4 and 5, with its `.hex`. The
  existing fixed states and `.hex` files do not change.
- Restore tests before and after the execution's reopening.
- No upgrade-rehearsal change on test-rules journals, because they never hold one (below). An
  older release cannot restore a snapshot holding one. That is reachable only on a pilot-rules
  journal, and the rollout gate below covers it.

**Which journals the rule can touch.** Only a pilot-rules journal can be `ambiguous`: in a test
journal every proof relates (`ledgers.rs:5999-6001`). So a test-rules journal never holds an
ambiguous `not_paid`, cancel, execution or recovery from `ambiguous`, and it replays the same under
every item. That is shown by the code, not assumed. `pilot_launch_refusal` (`writer.rs:313-326`)
refuses only a launch; a journal that already holds its launch, for example one appended by a
fixture (`exchange_on_fixture`, `fbx-api/tests/binary.rs:6726`), replays past it. So whether a
pilot-rules journal is retained anywhere has to be measured, not inferred (Codex review 2, P2-3).

**Inventory, a rollout prerequisite (PR A).**
- `deploy/aws/rollout/host/facts.sh` gains `FACT journal_rules <gen>:<test|pilot>,…`, one entry for
  every generation in the host's `journal` table (`fbx-io/migrations/V1__journal.sql:10`). It is
  read only, with the same `pgq journal` it uses for the lease, from each generation's first record.
  Each line is classified by `check/journal_lines.py`'s own launch parser, which sets `mainnet`
  for pilot rules (`journal_lines.py:663-675`). It also gains
  `FACT ambiguous_not_paid <count>` for pilot-rules generations.
- `deploy/aws/rollout/required.py` adds both facts to its required list. A missing, empty or
  unparsable fact stops the rollout before any step (fail closed). It never means "test".
- When any generation is `pilot`, the rollout needs all of these, or it stops:
  1. **The capability marker** `EXECUTION_STATES_BEFORE`, the decoder's set of allowed execution
     `state_before` values, which holds `ambiguous`. It is a used constant in
     `crates/fbx-server/src/encoding4.rs`. **PR C** adds it, in the same commit as every replay
     path of items 2 to 4 and the snapshot decoding. PR B's refusal constant `NOT_PAID_AMBIGUOUS`
     is not a marker: a PR B release cannot replay a cancel that PR C journals (Codex review 3,
     P2-1). The rollout `git grep`s for `^pub(crate) const EXECUTION_STATES_BEFORE: .*"ambiguous"`,
     as `holds_readers` greps its marker (`pilot-rollout.sh:786-798`). It must be in all of these:
     - `$from`, the rollback target;
     - `$commit`;
     - every writer image `host.env` names (`FACT image`), the standby included;
     - the recovery tooling's exchange image and `fbx-recover-at` (`001zp`), which the recovery
       rehearsal checks before it starts.
  2. A full replay from the launch against a read-only copy of the host journal, exit 0, by both
     `$commit`'s writer and `$from`'s (`Writer::start_from_launch`, `writer.rs:454`). A restored
     snapshot is not enough. This shows the rollback target can read the journal; it does not just
     assume so from the marker. Built in the follow-up PR (option A), in three parts:
     - **`fbx-exchange restore replay`.** It reads the journal at `FBX_JOURNAL_URL` from sequence
       number 1 and runs the code `Writer::begin` runs at a start from the launch: the launch
       check of `replay::replay` and the same per-transaction step `replay_after` takes (Codex
       review of the follow-up, P2-2b). It holds a window, not the journal: it reads pages of
       `RECORDS_PAGE` (500) records and keeps at least `REPLAY_LOOKAHEAD` (40,000) records ahead of
       the next transaction, so it never holds more than 40,500 records. The look-ahead is four
       times `BOOK_OPEN_MAX` (10,000), above the largest transaction a book at that limit writes
       (an outcome, its fills, rotations and balances). A longer transaction is refused, never
       taken. The replay state (the book) is not bounded by this: before the snapshot switch
       (plan 1zz S2b) it keeps every batch, so it grows with the journal. It takes no lease: `JournalDb::connect_read_only` opens a session with
       `default_transaction_read_only = on` and no epoch. It writes no record, uploads no snapshot,
       writes no recovery marker and needs no bucket. It prints `REPLAY ok records=<n>
       generations=<n>` and exits 0, or prints the refusal and exits 2. An empty journal is
       refused.
     - **`deploy/aws/rollout/host/full_replay.sh <id> <image> <commit>`.** It runs on the host and
       copies the live `journal` database into a scratch database, `fbx_replay_<commit 12>`, on the
       same Postgres with `pg_dump -Fc | pg_restore --no-owner --no-privileges
       --single-transaction` (PostgreSQL 17 docs: `--single-transaction` implies
       `--exit-on-error`, and a pipe is allowed without `-j`). `CREATE DATABASE … TEMPLATE journal`
       is not used, because it needs no other connection to `journal` and the writer holds one.
       - The copy is checked against the source. The source's `max(seq)` is read before the dump.
         After the restore, the source's row count and `min(seq)` up to the copy's `max(seq)` are
         read in one statement, so in one snapshot. The copy must reach the first max and hold the
         same count and min. The journal is append-only (the writer role holds only `SELECT` on
         `journal`; its functions only insert), so the rows up to a sequence number never change.
       - The restore's own backend is not bounded by `nice` or `ionice`, which act on the client.
         Its session runs with `PGOPTIONS` `maintenance_work_mem=64MB`, `work_mem=4MB` and
         `statement_timeout` equal to the copy's bound. The dump stream is not rate limited: `pv`
         is in neither the pinned `fbx-postgres` image nor the host's tool list, and adding it is
         out of scope (Codex review of the follow-up, P2-2c).
       - Disk headroom: the script refuses unless the Postgres data disk's free space is at least
         three times the journal database's size plus the WAL directory's (`pg_ls_waldir`). One
         share is the copy, one the WAL the restore writes, and one is headroom for the live
         writer.
       - It then makes a login role, `fbx_replay_<commit 12>_reader`, with `CONNECT` on the
         scratch database and `SELECT` on its tables only, `work_mem=4MB` and
         `statement_timeout` set on the role. The role has a password of 48 hex digits drawn on
         the host from `/dev/urandom` for this run (Codex review of the follow-up, P2-1). The
         stack's Postgres image authenticates TCP connections by its default rules, so the role
         must not depend on `trust`. The password never appears in a command line, a log or the
         output. The script sends it to `psql` on standard input (`\set`, then `PASSWORD :'pw'`),
         and to `docker exec` and `docker run` as environment values named by `-e NAME`, which
         take the value from the script's own environment. Postgres stores only its SCRAM hash,
         and the role is dropped at cleanup. The replay container's own environment, which
         `docker inspect` shows, holds the URL until the container is removed, right after it
         exits. `journal` has `CONNECT` revoked from
         `PUBLIC` (`deploy/compose.yaml`), so this role cannot open the live journal. The script
         checks this with `has_database_privilege` and by a real connection, which must fail,
         before the replay runs.
       - It runs the named image, already on the host (`--pull never`), joined to the Postgres
         container's network, as that role against the scratch database, with `--memory 768m
         --memory-swap 768m` (no swap beyond the limit), `--cpus 0.5` and `--pids-limit 256`, so it
         leaves the live writer at least one and a half of the two vCPUs of a t3a.small. A
         replay the kernel kills for memory (`State.OOMKilled`) is `refused`, with that reason,
         never `ok`. The container is not `--rm`, so its state can be read, and the cleanup
         removes it.
       - `FBX_REPLAY_POSTGRES` names the Postgres container, `fbx-postgres-1` by default, which is
         the stack's. The rollout never sets it; the end-to-end run on the build server does.
       - Every command that names `journal` runs with `PGOPTIONS=-c
         default_transaction_read_only=on`. The only writes go to `postgres` (create and drop the
         scratch database and role) and to the scratch database.
       - It drops the scratch database (`WITH (FORCE)`) and the role on every exit path, and checks
         that they are gone.
       - It fails hard, with no verdict, on any of these: a missing tool, an image that is not on
         the host, a leftover scratch database or role, too little free disk (above), a short copy, a role that could reach `journal`, a replay that outlasts
         its bound, or a failed drop.
       - Otherwise it prints `REPLAY_SAID <the image's last line>`, `FACT full_replay <commit>
         ok|refused` and `DONE`. It says `ok` only for `REPLAY ok` with a record count equal to
         the copy's.
     - **`rules_first`.** For a host with a pilot-rules generation, U1 runs the script with the
       rollback target's exchange image, and W8 runs it with the rollback target's and then the
       release's. W1 pushes the release's image after U1, and U4 pulls it onto the host, so it
       cannot run at U1. W8 replays the journal as it stands just before the play. Each image is
       `<the registry of the host's FBX_EXCHANGE_IMAGE>/fbx-exchange@<ECR's digest for that
       commit>`. The rollout goes on only when every run says `ok`. Otherwise it refuses, naming
       the commit, the image and what the image said. A test-rules host runs none of this, and
       every earlier refusal (facts, count, marker) still comes first.
     - A release cut before this PR has no `restore replay`, so its image answers with its usage
       line and is refused. So a pilot-rules host rolls only once its rollback target holds this
       PR, which is safe while G5 is closed.
     - The script bounds the copy at 1800 s and the replay at 3600 s. Measured numbers, from the
       end-to-end run on the build server, are in section 8b.
  3. `ambiguous_not_paid` = 0, or the rollout stops and names the generations.
- **The retained journals and how each is covered:**
  - The pilot host: its facts.
  - Its S3 backups: the same generations as the host; a recovery restores one of them.
  - The staging stack on server 1: the same facts.sh, run on it once before PR B merges.
  - Recovery tooling (`001zp`): it starts the image it is given, so it must start one holding the
    marker. Its rehearsal adds that check.
  - CI and custody rehearsal journals: they are built fresh in each run and kept nowhere.

  PR A's description records the inventory output for the pilot and staging. That output is the
  evidence that no pilot-rules journal is exposed before PRs B and C merge.

**Later checks made in place under this condition.**
- Plan 1zs section 2.5 (issue #503): a pilot-rules Bitcoin preparation's signed bytes must have
  the house wallet's shape (segwit, version 2, sequence `0xfffffffd`, a height lock time, and each
  witness a strict-DER low-S `SIGHASH_ALL` signature and a 33-byte key). It is a new replay check
  reachable only in a pilot-rules journal (`ledgers.rs:4269-4271`); no grammar, kind or snapshot
  layout changes. Two pilot-rules vector lines get generator-made witnesses of that shape, and no
  line is added. An older release accepts everything this one writes, so a rollback replays the
  journal; a journal an older release wrote is covered by condition 2's full replay. It must merge
  before G5.

## 8b. The full replay, run for real (follow-up PR)

Codex reviewed the follow-up PR at `a34c24b0`: REWORK, with two P2s. P2-1: a role with no
password depends on how the image authenticates TCP. P2-2: the check shares the live writer's
memory, CPU and disk. Section 8 condition 2 now carries the fixes. Before merge, one real run on
the build server proves them:
- A Postgres container with a unique name, made from the same pinned image and with the same
  default authentication the stack deploys, its `journal` database installed by the repo's own
  migrations and holding the mainnet vector, appended by the database's own `fbx_append`.
- The exchange binary built from this branch, in a minimal container from the image's pinned
  Debian base, pushed to a local registry, so the script can name it by digest.
- `full_replay.sh` run with `FBX_REPLAY_POSTGRES` set to that container.

It records: the `ok` verdict; the live journal's row count, `max(seq)` and lease row before and
after; the scratch database and role gone; the password absent from every captured output; a
refused case; peak memory; and copy and replay times.

**Results (server 2, 2026-12-23, commit `5d89e0be`, Ubuntu 24.04 host, glibc 2.39).**
- The image's own `pg_hba.conf` trusts `127.0.0.1` and `::1` and asks SCRAM of every other host
  (`password_encryption` is `scram-sha-256`). So P2-1's premise (TCP is SCRAM) does not hold for
  the replay's connection, which comes from inside the Postgres container's network. The password
  is kept anyway, so the check does not depend on that rule.
- `ok` case, on the mainnet vector's first 28 lines appended by `fbx_append` after `fbx-exchange
  install`:
  - `FULL_REPLAY copy fbx_replay_5d89e0be4033 rows 28 first 1 last 28 head_before 28 seconds 1`
  - `FULL_REPLAY replay seconds 2`
  - `REPLAY_SAID exit 0: REPLAY ok records=28 generations=1`
  - `FACT full_replay 5d89e0be4033d7529d6347300755a0659a05259e ok`
  - The live journal before and after: `28 rows, max seq 28, lease
    {"id":1,"epoch":1,"holder":"e2e","expires_at":"-infinity"}`, unchanged.
  - Scratch databases and roles left: 0 and 0.
  - 48-hex tokens in the script's output and the Postgres log: 0.
- Refused case, with a fresh container whose journal holds a launch under rule version 2 (the
  record-format-1 vector's first two lines, the second re-chained):
  - `REPLAY_SAID exit 2: fbx-exchange: the full replay refused the journal: replay at
    6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071:1: rule version 2`
  - `FACT full_replay … refused`, exit 0. The journal was unchanged, and 0 scratch databases and
    roles were left.
- Peak memory: the same binary's direct replay of the 28-record journal took 13,824 KiB of RSS
  in 0.04 s. The largest vector in the repo has 98 records, so no larger journal was measured.
  The window bound (40,500 records) is shown by T16b, not by a measurement.
- What differed from the pilot:
  - Postgres was `postgres:17.6` at the stack's digest, not `fbx-postgres`, which adds
    pgbackrest and age to that same image and leaves `pg_hba.conf` alone.
  - The exchange binary ran from a minimal image built on the Dockerfile's pinned Debian base
    and pushed to a local registry, not the release image built from the Dockerfile.
  - The script ran as the build server's user, not by `sudo` over SSH, with
    `FBX_REPLAY_POSTGRES` set to the unique container.
  - The host has 16 threads and 135 GB free, not a t3a.small. The limits were in force, but
    contention with a live writer was not measured.
- Nothing of the run was left: no container, image or registry, and `docker ps -a` showed none.

## 9. Gate G5 conditions (added by this plan)

`PILOT_LAUNCH_LATER` stays in force through every PR below. All of these must hold before it
lifts. Plan 1zzh (amended 2026-12-26) takes one form out of it, a declared Money v0 launch
(1zzh V18.5); every other pilot-rules launch stays refused, and once a Money v0 journal exists
each PR below that changes pilot-rules replay also needs 1zzh V18.6's replay:

1. PRs A to D are merged, and custody's exchange pin holds PR C.
2. The inventory facts and the marker check are enforced on main and green in
   `pilot_rollout_selftest.py`.
3. Section 10's regtest rehearsal passes on the pinned pair.
4. PR E's routes (section 15) are merged and custody's pin holds them: rehearsal runs 3 and 5
   record their mined, never-prepared signatures through `recovered` and
   `recovered_executed`, and have no other route.

**The rehearsal's journal** is made the way custody PR #33 already makes one. The test appends a
pilot-rules launch and its records under a lapsed fixture lease, as `exchange_on_fixture` does, and
the pinned exchange replays them. It runs in CI and on regtest only. It never goes through the
writer's launch call, so `PILOT_LAUNCH_LATER` is not touched. Nothing on the pilot or staging
changes: PR A's inventory refuses a pilot-rules host before G5, because no release holds every
condition above until PR C.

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
  5. An unprepared Ethereum send at the live nonce is mined and reverts (anvil). Recovery form (b)
     and the failure that relates return the hold once. A reorg of the execution's block, then its
     reopening and `failure_reversed`, hold it again.

  In every run, both operators' `not_paid` is refused.
- The custody spike and adapter tests (PR D). The cancel reserve is a target, not a guarantee, so
  the tests cover these cases:
  - Two conflicting transactions in the mempool: a send plus a bump, and a stranger's spend of one
    outpoint.
  - A competitor whose fee rose after the reserve was set.
  - Inputs whose value cannot cover the cancel fee plus a non-dust house output.

  Each case ends in either a cancel that `testmempoolaccept` takes or a `cancel_blocked` page with
  the numbers, never a silent wait.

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
| P2-5 | Merge order safe only under an unstated gate | Fixed. G5 conditions named; round 2 replaced "one exchange PR" with PRs A to D, each with why it is safe | 9, 14 |
| P2-6 | Tests miss central edges | Fixed. Appendix A, T1 to T12 and W1 to W10 | A |
| P3 | Broadcast and window claims too broad | Fixed. Limits stated (`ledgers.rs:4672-4697`) | 7 |

## 12b. Review round 2 (Codex, on `25828f91`, REWORK)

| # | Finding | Answer | Where |
|---|---|---|---|
| P2-1 | A mined, unprepared, reverted Ethereum attempt has no recording path | Fixed. Recovery preparation form (b), with its failed execution in one transaction; replay refuses it alone; reorg and gas tests | 4.4, T9b, T14, rehearsal run 5 |
| P2-2 | An execution from `ambiguous` breaks the snapshot (`state_before`) | Fixed, by widening the value set of encodings 4 and 5 in place (1zo precedent); the "no format change" claim is now split into journal (none) and snapshot (one value, with its cost) | 4.3, 8, T15 |
| P2-3 | Replay compatibility asserted, not shown | Fixed. The test-rules case is shown from code (`ledgers.rs:5999-6001`); `journal_rules` and `ambiguous_not_paid` facts, fail closed; marker on from, commit and every image; full replay before a pilot-rules rollout; the inventory is recorded in PR A | 8, 9, T12, T13 |
| also | How the rehearsal gets a pilot-rules journal while `PILOT_LAUNCH_LATER` holds | Fixture-appended journal, as custody PR #33 does; never the launch call | 9 |
| also | The reserve is not a guarantee | Spike and adapter tests: several conflicts, a risen fee, too little value | 10 |
| also | Cut into reviewable PRs, with G5 closed | Four PRs A to D, each with why it is safe | 14 |

## 12c. Review round 3 (Codex, on `59e321c7`, REWORK)

| # | Finding | Answer | Where |
|---|---|---|---|
| P2-1 | The marker arrives in PR B, but replay and snapshot support arrive in PR C, so a PR B standby or rollback passes | Fixed. A distinct capability marker, `EXECUTION_STATES_BEFORE`, comes with all of PR C's replay and snapshot support. It is required on `$from`, `$commit`, every writer image and the recovery images, and both `$from` and `$commit` must replay the journal in full | 8, T12 |
| P2-2 | The in-place changes bypass 001a's format gate | Answered, not stretched. 001a's "After launch" rule, the fact that a pilot-rules journal cannot be upgraded (`001zr:51-56`), and the in-place precedents of 1zo, 1zr and 1zs under "no pilot-rules journal exists". That condition is written in, made checkable (PR A's inventory and the code), and section 8 says what happens when it stops holding. Encoding 5 widens with encoding 4; nothing reachable on a test-rules journal changes, so 1zz S2b's numbering is untouched | 8 |

## 12d. Review round 4 (Codex, on `63078f8e`): ACCEPT

No P1 or P2. Codex confirmed that a test-rules journal never produces an execution with
`state_before` = `ambiguous`, so widening that snapshot value is a mismatch with the rule's text,
not a reader hazard. The fix it proposed is adopted: PR C amends 001a's snapshot sentence
(section 8).

## 13. Build or buy

This is our own state machine's rule. Plan 1zo recorded the search: vendors send an unexplained
outcome to manual review, and no library holds it. The cancel is Bitcoin's standard
replace-by-fee double spend to ourselves. Bitcoin Core builds and relays it, and its replacement
policy is the rule we follow, not one we write.

## 14. Slices (at most two in flight; G5 closed throughout)

1. **PR A, fbx-exchange, class B (deploy tooling): the inventory and the marker check.**
   - Scope: facts.sh, required.py and pilot-rollout.sh, as section 8 lists them.
   - Tests: T12 and T13, in `pilot_rollout_selftest.py`.
   - Why it is safe: it only adds refusals. A test-rules host rolls as today. A pilot-rules host
     stops, because no release holds the marker yet.
2. **PR B, fbx-exchange, class A: the refusal (item 1).**
   - Scope: `Ledgers::resolve` (so writer and replay both have it), `NOT_PAID_AMBIGUOUS`, the
     checker and its self-test, the 1c and 1zo text, and the operator tool sentence.
   - Tests: T1, T2, T10, T11 (refusal half), and the reversed tests.
   - Why it is safe: G5 is closed, and PR A's recorded inventory shows no pilot-rules journal on the
     pilot or staging. Without exits a pilot-rules hold could strand, but none can run.
3. **PR C, fbx-exchange, class A: the exits (items 2 to 4) and the snapshot widening.**
   - Scope: `may_authorize`, `prepare_check`, the state after a cancel's preparation,
     `execution_check` and `execution_failed` from `ambiguous`, both recovery forms,
     `encoding4.rs`, the two oracles and their self-tests, the new fixed state, and the checker.
   - Tests: T3 to T9, T9c, T9d, T11 (exits half), T14 and T15.
   - It adds the capability marker `EXECUTION_STATES_BEFORE`, the 001a amendment and the Rust port
     of plan 1zo's snapshot rules (section 8). The full replay (section 8 condition 2) moved to a
     follow-up PR, which follows PR C.
   - **Follow-up PR, fbx-exchange, class A: the full replay (section 8 condition 2, option A).**
     - Scope: `fbx-exchange restore replay`, `JournalDb::connect_read_only`,
       `fbx_server::replay_from_launch`, `deploy/aws/rollout/host/full_replay.sh` and
       `rules_first`.
     - Tests: T12's "goes on" half, T16 and T17.
   - Why it is safe: the same as PR B. Until PR C, a pilot-rules host also fails the marker check on
     every condition.
4. **PR D, fbx-custody, class A, after PR C.**
   - Scope: section 5 (spike first), the cancel reserve, the pages, recovery form (b) on the custody
     side, the rehearsal and its adapter tests, the reversal of PR #33's two `not_paid` tests, and
     the pin moved to PR C. It closes custody #34.
5. **PR E, fbx-exchange, class A, after PR C: the custody routes for item 4 (section 15).** PR D
   calls them.

## 15. PR E: two custody routes that record a recovery

PR C gave the writer both recovery forms (`Writer::recovery_prepared`,
`Writer::recovery_prepared_with_gas`, `Writer::recovery_executed`). No route called them, so the
custody service could not record a mined, never-prepared signature. PR E adds two fenced routes
on the custody listener. They change no record, kind, replay rule or snapshot.

**After issue #495.** #495's fix is on main (`843118cf`) and PR E is rebased on it. Before #495, a refusal that reached
`prepare_inner` (no gas on Ethereum, gas above the terms, a landing txid that is not the
attempt's, gas on Bitcoin) had already ticked the live ledgers' clock and wallet high-water, so a
snapshot could hold a state that a replay of the unchanged journal does not reach (Codex review
of PR E, round 1, P2). The routes add ways to reach those refusals. With #495, `prepare_inner`
ticks a clone and installs it only when the recovery can be written. Tests R1 to R4 below show
each of the four refusals moves nothing.

**Build or buy.** Nothing to buy: the routes expose the writer's own functions through the
listener, the lease check and the answer every custody route already has.

**The routes.** Both are `POST`, on the custody mutual-TLS listener only. The public, operator and
verifier listeners answer 404. Both take `holder` and `token` (the custody lease) and the eight
fields of `prepared` (`id`, `attempt`, `kind`, `tx`, `txid`, `network_fee`, `change`, `expiry`).
The record's `fence` is the call's token, as for `prepared`. Unknown fields are malformed.
- `POST /internal/v1/recovered` (form (a)): plus `landing: {txid, block: {hash, height},
  network_fee}` and `gas`. On Bitcoin `gas` is null or absent. On Ethereum it is `{used,
  effective_price}`, decimal strings, as on `completed`. It calls
  `Writer::recovery_prepared` when `gas` is null, else `Writer::recovery_prepared_with_gas`.
- `POST /internal/v1/recovered_executed` (form (b), Ethereum): plus `landing: {txid, block:
  {hash, height}}` and `gas: {used, effective_price}`. The network fee is `used` times
  `effective_price`, as `execution_failed` computes it. It calls `Writer::recovery_executed`.

Changes from the shape custody proposed: `gas` is `{used, effective_price}`, the wire form of
every receipt route, not `{used, price}`; `recovered_executed`'s landing has no `network_fee`,
because the writer computes it from the gas.

**What the routes do not check (issue #503).** A Bitcoin preparation's bytes are checked only as
`prepared` checks them today. The routes add no check of a witness's shape or its sighash byte,
and nothing in them relies on one. Issue #503 adds that check to the writer and replay before G5,
as a separate change; the routes then get it with every other preparation.

**The answer.** 200 `{"position": {"generation", "seq"}, "first", "occurrence"}`. `position` is
the `withdrawal_prepared` record. `occurrence` is the live completion's (form (a)) or the live
failed execution's (form (b)), as `completed` and `execution_failed` answer.

**What is journaled, in one transaction.** Exactly what the writer function writes:
- Form (a): `withdrawal_prepared`, then `withdrawal_completed` in plan 1zr's form, then the
  account's balance (the hold gone) and the fee coin's house balance.
- Form (b): `withdrawal_prepared`, then `attempt_execution_failed`, then the ETH house balance.
  The hold stays and the withdrawal stays `ambiguous`.

**Form (b) only from `ambiguous` (issue #489).** Section 4 item 4 allows form (b) only from
`ambiguous`. PR C's `prepare_recovery_executed`, replay's `recovery_final` and the checker also
take it on R1x's expired, paused-rail path, past `EXECUTION_PAUSED`; no route reached that until
now. So `recovered_executed` refuses it unless the withdrawal is `ambiguous`, with its own reason
`RECOVERY_EXECUTED_AMBIGUOUS` ("a recovery with its failed execution is taken only from an
ambiguous withdrawal"). The check is at the writer's entry for custody calls, `Book::recover`,
which only `Writer::recovery_executed` and the other two writer functions call. It runs after the
repeat, so a repeat of a journaled form (b) is still answered once the failure that relates has
ended the ambiguity (E9). Replay and the checker are not changed here: making them refuse it too
is a condition of issue #503 before G5. Until then replay accepts a record the route can no
longer write. That is harmless: no route ever wrote one, so no journal holds one. Form (a) on
R1x's own path is unchanged.

**A final outcome of another attempt.** `Book::recover` refuses, first and before any other
check, a call whose landing names another attempt than its preparation
(`RECOVERY_OTHER_ATTEMPT`: "a recovery's final outcome names another attempt than its
preparation"). The routes always send the same attempt, so they cannot reach it; a writer that
took one would journal a transaction replay refuses (`recovery_final`).

**A repeat.** A call whose preparation the journal holds with the same terms, and whose final
outcome is that attempt's live completion or live failed execution with the same fields and gas,
answers the preparation's record with `first` false and writes nothing. This needs one writer
change: before PR E a repeat was refused, because a journaled attempt is no longer a recovery
preparation. The repeat branch runs whenever the journal holds a preparation of the call's
attempt, before the ambiguous check and before any check a new recovery needs, so a journaled
attempt never reaches `prepare_inner` through these routes. Replay never calls `Book::recover`
(it calls the three recovery functions directly), so replay is unchanged. Any other call for a
journaled attempt is refused: other terms, another landing or gas, or a final outcome the journal
does not hold.

This includes an attempt prepared and ended through the ordinary routes (`prepared`, then
`completed`): a `recovered` call with its preparation's terms and its live completion's fields and
gas is answered with `first` false and writes nothing (E10). Nothing is booked twice, since the
journal already holds both records.

**Refusals.** Nothing is written for any of these.
| Status, `code` | When |
|---|---|
| 400 `malformed` | not JSON, a field missing, unknown or out of its type |
| 409 `lease` | `holder` and `token` are not the live custody lease |
| 409 `refused`, `pilot records require a pilot-rules journal: …` | a test-rules journal, after the lease check, as `execution_failed` (spec 1o's fenced-call matrix runs every fenced call on a test journal); checked before any repeat, so a test journal's preparation is never answered |
| 409 `refused`, `RECOVERY_OTHER_ATTEMPT` | the landing's attempt is not the preparation's (writer only; the routes cannot send it) |
| 409 `refused`, `no withdrawal with that id` | unknown `id` |
| 409 `refused`, `RECOVERY_EXECUTED_AMBIGUOUS` | `recovered_executed` of a withdrawal that is not `ambiguous` (checked before the R1x checks) |
| 409 `refused`, `not a recovery preparation` | the attempt is not an authorized, live, unprepared `send` or `bump`; the withdrawal is not `ambiguous` (or R1x's expired, paused case); a live completion; a `cancel` |
| 409 `refused`, the writer's reason | bytes or terms not the authorization's; a landing `txid` or `network_fee` not the attempt's; gas above its terms; Ethereum form (a) without gas (`GAS_NEEDED`); gas on Bitcoin; form (b) on Bitcoin; `used` times `effective_price` out of range |
| 409 `refused`, the repeat's reason | a journaled attempt called with other terms, landing or gas |
| 503 | records unavailable, or the recovery marker holds (closed by default, plan 1zp) |

**Restart.** Replay and a snapshot restore give the same watch, and a repeat still answers the
same record.

**Tests** (fbx-api; all red on main, because the routes do not exist). Rows E6 and E9 are the
two sequences these routes exist for:
| # | Test | Shows |
|---|---|---|
| E1 | `house_routes::a_recovered_ethereum_bump_journals_what_the_writer_journals_and_completes_once_with_its_gas` | form (a) on Ethereum: the route's records equal `Writer::recovery_prepared_with_gas`'s; the hold leaves once; the ETH house pays the gas once; without gas it is refused |
| E2 | `house_routes::a_recovered_reverted_ethereum_bump_journals_what_the_writer_journals_and_stays_ambiguous` | form (b): the records equal `Writer::recovery_executed`'s; the gas is paid once, the hold stays, the state stays `ambiguous` |
| E3 | `house_routes::a_repeated_recovery_answers_its_record_through_a_replay_and_a_restore_and_another_is_refused` | both routes: a repeat answers with `first` false and writes nothing; other gas, landing or terms are refused; after a replay and a snapshot restore the watch is the same and the repeat still answers |
| E4 | `house_routes::a_recovery_is_refused_on_a_stale_lease_an_unknown_withdrawal_or_attempt_or_a_wrong_state_and_writes_nothing` | every refusal above, head unchanged |
| E5 | `house_routes::a_recovery_on_a_test_journal_is_refused_after_its_lease_and_writes_nothing` | 409 `refused` as a pilot-rules call, for an unprepared and a prepared attempt; with `http::every_fenced_call_rejects_a_missing_stale_or_expired_lease`, which now lists both routes, 409 `lease` first |
| E6 | `http::a_recovered_bitcoin_bump_journals_what_the_writer_journals_and_takes_no_gas` | issue #489's Bitcoin sequence (withdrawal 27: send prepared, bump authorized and signed but never prepared, a stranger's failure, the bump mined and final): form (a) records equal `Writer::recovery_prepared`'s; the account's balance is available 10,000 and held 0 sat, the BTC house its balance before less 2,000 (the bump's fee, once); gas and form (b) refused; a repeat answers after a replay and after a snapshot restore, whose watch is the same (the completion's null receipt gas round-trips) |
| E8 | `house_routes::a_recovered_failed_execution_outside_ambiguous_is_refused_on_a_paused_rail_and_writes_nothing` | issue #489: an unprepared bump past its age on a paused rail of a withdrawal in flight; form (b) refused with `RECOVERY_EXECUTED_AMBIGUOUS`, no gas booked, nothing written; form (a) of it taken |
| E9 | `house_routes::an_unprepared_ethereum_bump_mined_and_reverted_while_ambiguous_ends_once_through_its_recovery_and_a_restart` | issue #489's Ethereum sequence: form (b) books the gas once and keeps the hold through a replay; the failure naming the execution returns the hold once; a form (b) repeat after it is still answered; after a snapshot restore the restored writer serves the account's balance (`GET /v1/balance`) as available 23,000,000, held 0 |
| E10 | `house_routes::a_recovery_call_of_an_attempt_prepared_and_completed_by_the_ordinary_routes_answers_its_preparation` | an ordinary preparation and its live completion: `recovered` answers record 39 with `first` false, writing nothing |
| E11 | `house_routes::the_refusals_that_reach_a_recoverys_preparation_leave_the_head_and_the_watch_as_they_were` | no gas on Ethereum, gas above terms, another landing txid: head and watch unchanged (what the listener can see; green with or without #495) |
| R1 | fbx-server `ledgers::tests::sweeps::a_recovery_without_gas_on_ethereum_is_refused_and_moves_nothing` | through `Book::recover`, after every record: the encoded state after the refusal equals the state before it |
| R2 | `…::a_recovery_with_gas_above_its_terms_is_refused_and_moves_nothing` | as R1 |
| R3 | `…::a_recovery_whose_landing_is_another_txid_is_refused_and_moves_nothing` | as R1 |
| R4 | fbx-server `writer::a_recovery_with_gas_on_bitcoin_is_refused_and_moves_nothing` | a snapshot right after the refusal is reached by a full replay from the launch |
| R5 | fbx-server `writer::a_recovery_whose_final_outcome_names_another_attempt_is_refused` | `RECOVERY_OTHER_ATTEMPT`, nothing written; the bump's own recovery is then taken and every snapshot replays |
| E7 | `internal_calls::CALLS` gains both routes, so `binary::every_internal_call_is_registered_only_on_its_listener` shows them served on the custody listener and 404 on the public, operator and verifier listeners | |

**Wrong builds**, measured on the build server (each a commit over the code, `cargo test -p
fbx-api --test http` on the new tests, the two matrices and the inventory):
| # | Wrong build | Red |
|---|---|---|
| WE1 | no routes (the tests commit) | E1 to E6, E8, E9, both matrices; E7's `every_internal_call_is_registered_only_on_its_listener` |
| WE2 | the writer's repeat branch left out (a repeat refused) | E3, E6, E9 |
| WE3 | a repeat answered without checking its final outcome | E3 |
| WE4 | `recovered` always calls the gasless form | E1, E3, E4, E6, E8 |
| WE5 | form (b) taken outside `ambiguous` | E4, E8 |
| WE6 | the stack without #495's fix (its three fix commits reverted) | R1, R2, R3 (at "the refusal moves nothing": the encoded state holds the moved clock), R4 (replay does not reach the snapshot) |
| WE7 | no `RECOVERY_OTHER_ATTEMPT` check (round 1's tests commit) | R5 |
| WE8 | the repeat branch left out, on round 1's code | E3, E6, E9, E10 |
| WE9 | the ambiguous check before the repeat | E9 (the form (b) repeat after the failure that relates) |

E10 and E11 pin behaviour the first version already had: E10 goes red only with the repeat
branch removed (WE8), E11 never (the listener cannot see the ledgers' clock; R1 to R4 can).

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
| T9b | `a_mined_reverted_unprepared_ethereum_send_ends_by_recovery_and_execution_then_a_failure_that_relates`: the gas is booked once from the ETH house; the state stays `ambiguous` until the failure; replay of the journal gives the same state; the execution's reopening revives the nonce, and `failure_reversed` holds again | main refuses it from `ambiguous` |
| T10 | `the_operator_tool_says_a_not_paid_of_an_ambiguous_withdrawal_is_refused` (`fbx-operator/tests/operator.rs`) | main takes it |
| T11 | `check/journal_lines_selftest.py`: cancel, execution and R1x from `ambiguous` pass; a `not_paid` and a `send` from `ambiguous` are refused | main's checker refuses the cancel |
| T12 | `check/pilot_rollout_selftest.py`: a pilot-rules host rolled to, or from (the rollback target), a release without the marker stops before any step, and so does one whose standby or recovery image lacks it; a PR B release (it has `NOT_PAID_AMBIGUOUS` but not the capability marker) as standby or rollback target stops; with the marker everywhere and both full replays passing, the rollout goes on (R.48: U1 replays with the rollback target's image, W8 with both, and the play runs). R.49: the rollback target's image refusing stops U1, and stops W8 if it refuses there; the release's image refusing stops W8 before the play; a missing script, one that prints nothing, one that exits non-zero, a verdict for another commit and an image ECR does not hold each stop the rollout; a test-rules host never runs the script | no such check |
| T13 | `check/pilot_rollout_selftest.py`: `journal_rules` missing, empty, or naming an unknown value stops the rollout before any step; a test-rules host rolls as today; a pilot-rules host with `ambiguous_not_paid` above 0 stops, naming its generation | no such facts |
| T14 | `an_execution_from_ambiguous_keeps_it_ambiguous_and_its_reopening_returns_there` (writer.rs) | main refuses it |
| T15 | `a_snapshot_holding_an_ambiguous_execution_restores_before_and_after_its_reopening` (encodings 4 and 5; the oracles give the new fixed state's `.hex`) | main's decoder refuses `ambiguous` |
| T9c | `a_mined_paid_unprepared_ethereum_send_completes_from_ambiguous_with_its_gas_once` (sweeps.rs): form (a) on Ethereum, the gas booked once, the hold leaves as paid; writer, replay and checker; a completion without gas refused | the recovery completion refuses every Ethereum completion |
| T9d | `two_live_nonces_end_by_a_recovered_reverted_send_and_a_cancel_then_a_failure_that_relates` (sweeps.rs): form (b) at nonce 0 with nonce 1 live, a final cancel at 1, a failure omitting nonce 0's killer refused, the full one returns the hold, the reopening and `failure_reversed` take it back; writer, replay and checker | R1x refuses two live nonces |
| T16 | `crates/fbx-api/tests/binary.rs`: `restore replay` on the mainnet vector's first 28 lines prints `REPLAY ok records=28 generations=1` and exits 0, and the journal, lease, custody lease, segment, archive walk and definition attempt rows, the bucket's keys and the data directory are unchanged; a journal whose launch has a rule version this release does not know exits 2 naming it and changes nothing; an installed journal with no record exits 2 and changes nothing. T16b (`crates/fbx-server/tests/writer.rs`): `replay_from_launch_windowed` over the mainnet vector in pages of 1 to 7 records with a look-ahead of 40 gives the whole replay's records and generations while holding at most look-ahead plus page records, and a look-ahead of 0 refuses | there is no `restore replay` |
| T17 | `check/pilot_rollout_selftest.py` H.13, `full_replay.sh` against a stand-in Docker and Postgres: a replaying image gives `ok`; a refusing image, an image without the subcommand and a record count other than the copy's give `refused`; every command naming `journal` is read-only, only `postgres` and the scratch database are written, and the replay connects as the scratch role to the scratch database; a short copy (tail or gap), a missing tool, an image not on the host, a leftover scratch database, a role that can reach `journal`, too little disk, a replay past its bound and a failed drop each exit non-zero with no verdict; the scratch database and role are gone after every run but the leftover one, which is left as found. The stand-in authenticates by SCRAM: the role's password, drawn per run, never shows in an argument, the call log or the output, and the URL reaches `docker run` by `-e FBX_JOURNAL_URL` alone. The run has `--memory` equal to `--memory-swap`, `--cpus` and `--pids-limit`; a run killed for memory is `refused` naming memory; the restore session carries `maintenance_work_mem`, `work_mem` and `statement_timeout`; free space at exactly three times the journal and WAL size passes and one KB less fails; `FBX_REPLAY_POSTGRES` moves every call to the named container | there is no script |

Existing tests whose expectation this plan reverses on purpose, each named in the test commit:
`writer.rs` 18351, 18468 and 18759, `fbx-api/tests/http.rs:17368`, and any test that takes a
`not_paid` from `ambiguous` (PR B lists them with `grep -n '"not_paid"'` over `crates/*/tests`). What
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
| W10b | the rollout takes `NOT_PAID_AMBIGUOUS` (PR B's constant) as the marker, or skips `$from`'s full replay | T12 |
| W11 | an unknown `journal_rules` read as test | T13 |
| W12 | an execution from `ambiguous` sets `in_flight`, or stores `before` = `in_flight` | T14, T15 |
| W13 | recovery form (b) taken without its execution | T9b |
| W14 | encoding 5's oracle not widened (encoding 4's only) | T15 |
| W15 | form (a) on Ethereum: gas not booked, booked twice, or a completion without gas taken | T9c |
| W16 | `restore replay` takes the lease (`JournalDb::connect`) or marks the data directory | T16 |
| W17 | `restore replay` says ok on an empty journal, or exits 0 after a refusal | T16 |
| W18 | `rules_first` replays the release only, or `$from` only, at W8 | T12 (R.49) |
| W19 | a script that prints nothing, or no verdict for this commit, taken as ok | T12 (R.49) |
| W20 | a test-rules host runs the full replay | T12 (R.49) |
| W21 | `full_replay.sh` takes a short copy, skips the drop on a failure path, or reads `journal` without the read-only setting | T17 |
| W22 | `full_replay.sh` says ok for a record count other than the copy's | T17 |
| W23 | the scratch role gets no password, or the password goes in an argument or the output | T17 |
| W24 | the replay runs without memory or CPU limits, or a run killed for memory counts as a failure or ok | T17 |
| W25 | the free-space check leaves out the WAL or uses a smaller multiple | T17 |
| W26 | `restore replay` reads the whole journal before replaying | T16b |
| W16 | the one-live-nonce condition kept from `ambiguous`; form (b) refunds on its own; a failure taken without nonce 0's killer | T9d |
| W17 | the one-live-nonce condition dropped outside `ambiguous` too | `r1x_is_refused_with_two_live_nonces` |

# Plan 1zzf: a two-key approval is tied to the state it approves (issue #490, P2)

Status: plan, 2026-12-25. Class A (journal, custody records). Read at fbx-exchange
`57fe97f3` (origin/main). Issue #490 P2; its five P3 hardening items are sorted in section 5.
Spec only: no code or tests here. Plan 1zzh (not on this branch) relies on two-key resume after a
pause. Today's two-key records are specified in spec 1c section 4 ("Pilot signatures",
`001c-record-format-2.md:76`, kind rows at `:134` and `:149-150`) and spec 1m section 5.

**Summary for the owner.**
- **The hazard.** A co-signed `rail_resumed`, `limits_changed` or `rail_closing` that is not
  submitted when signed can be submitted later, by one person, to a state neither signer saw: a
  resume clears a pause cause that arrived after it was signed. So can a held-back
  `owner_wallet_added` after the wallet was added and removed, and a held-back
  `owner_wallet_removed` after a re-add, after a confirmation, or after a recovery suspended it.
- **The rule.** Every two-key record whose effect depends on a state value names that state (the
  live pause causes, the limits it replaces, the rail state and position, the wallet's latest
  event and state); writer and replay refuse it when the named state is no longer current. The three
  rail/limits records and the two wallet records are bound; all other signed kinds are enumerated
  in section 2. A `not_after` time on the three rail/limits records bounds how long a
  still-current approval lives.
- **The work.** A new format generation (format 3) carries the fields; format 2 records replay
  unchanged; no pilot-rules journal launches or upgrades at format 2. No new signature scheme.

## 1. The defect, with today's code

The signed bytes of a mainnet pilot record are `CustodyEvent::mainnet_signed_message` ->
`signed_message_of` (`crates/fbx-journal/src/custody_kinds.rs:1001-1074`): tag
`fbx-<kind>-v1` (`:1067`), the launch hash, the record's generation, then the canonical body
without `operators`. The bodies:
- `rail_resumed` and `rail_closing`: `{nonce, operators, rail}`
  (`crates/fbx-journal/src/custody_kinds/pilot.rs:204-221`).
- `limits_changed`: `{limits, markets, nonce, operators}` (`custody_kinds.rs:2681-2694`).

No field names the state the signers saw; `fields()` requires exactly the listed keys
(`crates/fbx-journal/src/kinds.rs:919-933`), so no extra state rides unreviewed.

Booking `rail_resumed` (`crates/fbx-server/src/ledgers.rs:3002-3006`) calls
`rail_flag_transition(rail, Paused, false)`, which refuses only when the rail is not paused
(`:3026-3041`), then removes **every** live pause cause with `key_state.pauses.remove(rail)`.
Pauses are `(cause, Position)` pairs pushed by `rail_paused` (`:2997-3001`, `:2053-2059`), by
`reconciliation` (`:7247`) and by a region loss (`:2063-2075`). `live_pause` (`:2078-2085`) and
`RailState.paused` (`:597-611`, `:2104`) already keep each cause's record position; the resume
never names or checks them.

Sequence (the runbook's R13 path, `docs/pilot-runbook.md:2115-2147`):
1. The rail is paused for cause A at P1. Both operators draft and sign `rail_resumed`
   (`fbx-operator draft` builds the body from `--set rail=...`,
   `crates/fbx-operator/src/lib.rs:319-390`; `message` `:484-499`); the body names no pause.
2. Submit while the exchange's startup archive audit is pending: `Writer::pilot_inventory`
   returns `409`/`ArchiveAuditPending` before `custody_call` (`crates/fbx-server/src/writer.rs:2852-2880`),
   so nothing is journaled and the nonce is untouched (runbook: `submit` exits 1, "neither writes
   a record").
3. Hours later the audit completes and the service pauses the rail for a new cause B at P2
   (`writer.rs:1849-1872`; `ledgers.rs:2997-3001`), or one operator pauses by hand (one signed
   `rail_paused` with cause `operator`: `fbx-operator/src/lib.rs:367-368`,
   `crates/fbx-api/src/internal.rs:1230-1236`), while the co-signed file is held.
4. Re-submitting the same file verifies and consumes its nonce (`crates/fbx-server/src/book.rs:662-665`;
   `ledgers.rs:1862-1877`), `inventory_transition` sees paused set and clears every cause: the
   rail resumes with neither signer having seen cause B.

Same class:
- `limits_changed` (`ledgers.rs:3366-3404`; `book.rs:1028-1047`) checks signatures, an unused
  nonce, the map's grammar and that the map differs from the limits in force; it has no relation
  to the record whose limits it replaces. A held-back change restores old limits after a later
  budget-stop `limits_changed` (for example `day` and `exchange_day` set to 0), undoing the stop.
- `rail_closing` (`ledgers.rs:3007-3009`, `:3042-3047`) checks only that the rail is not already
  closing, and closing never clears (`:3048-3050`). A held-back co-signed closing is submitted by
  one person after the rail changed (once plan 1zt slice 2 adds the deposits-stop and
  held-arrival precondition, after one appeared) and is irreversible.

Same class, owner wallet inventory (the issue's `owner_wallet_added` suspicion, confirmed here):
`owner_wallet_added` is accepted while the wallet is absent or `removed` (`ledgers.rs:2159-2166`),
and the 24-hour rule compares `active_at` with the record's own `time` (`:2148-2157`), so a far
`active_at` still passes when the record is submitted later. `owner_wallet_removed` is accepted
while the wallet is not already removed (`:2199-2215`). Both operators can sign an add with a far
`active_at`; another add of that address is submitted and removed; the held add is then accepted
from `removed`, re-adding an address a later removal ended. The same way a held removal submitted
after a re-add ends the new add. A removal signed while the wallet is suspended after a recovery
is accepted by the same check after `owner_wallet_confirmed` restores it active or pending
(`:2232-2248` changes the state and appends a confirmation event), removing a wallet the
operators restored. `InventoryWallet.events` (`:163-176`, appended at `:2253-2272`) already holds
each add, removal and confirmation position, and `InventoryWallet.state` (`:170-176`) holds the
pending, active, suspended or removed state.

Latent today: no pilot-rules journal can launch (`PILOT_LAUNCH_LATER`, `writer.rs:311-328`,
checked at `:568`; launch terms refuse mainnet rails, `crates/fbx-api/src/launch_terms.rs:124-126`),
so no real journal holds these. Issue #490's citations have moved: `custody_kinds/pilot.rs:155-163`
now falls on the end of `OwnerWalletConfirmed` and the start of `AttemptAuthorized`; `rail_resumed`
and `rail_closing` are `:204-221`; booking is
`ledgers.rs:2997-3009` and `:3026-3060`, not `:2923-2955`; signed bytes are
`custody_kinds.rs:1001-1074`, not `:1022-1068`.

## 2. The rule

**Every two-key record whose effect depends on a state value names the state it approves; the
writer and replay refuse it unless that state is current at the record's position.** The signed
kinds of a mainnet journal are the fifteen at `custody_kinds.rs:1038-1054`. Five of them are
two-key approvals whose effect is conditional on a state value that a later record can change:

| Kind | State it names | Existing journal fact that serves | New body field |
| --- | --- | --- | --- |
| `rail_resumed` | every live pause cause and the position of the record that set it | `KeyState.pauses` (`ledgers.rs:113`, `:2053-2059`, `:2078-2085`) and `RailState.paused` (`:600`, `:2104`) already carry `(cause, Position)` | `pauses`: array of `{cause, gen, seq}` in journal order; `not_after`; `rail` only selects the rail and `nonce` is fresh |
| `limits_changed` | the record whose limits it replaces (the limits generation) | spec 1c defines the limits in force as the last setter (`001c-record-format-2.md:171`), so the journal holds the position; `Ledgers` keeps only `limits` (`ledgers.rs:52`, set at `:3401`) and `markets_at` tracks publication only (`book.rs:1043-1045`) | `replaces`: `{gen, seq}`; `not_after`; writer, replay and snapshot must keep the setter's position |
| `rail_closing` | the rail state and the position of the newest record that changed it | `RailState` (`ledgers.rs:597-611`, `:2089-2110`) holds the pause causes with positions, `closing` and `funding_stop`; plan 1zt adds deposits stop and held arrivals (`001zt-kill-switches.md:171-173`); the rail's newest-change position is not kept | `state` (`paused` as above, `closing`, `funding_stop`, and 1zt's deposits stop and live held arrival count), `position`: `{gen, seq}`, and `not_after` |
| `owner_wallet_added` | the wallet's latest event: no event, or the `owner_wallet_removed` that ended its last add | `InventoryWallet.events` (`ledgers.rs:163-176`, `:2253-2272`) holds every add, removal and confirmation position, and encoding 4 carries `events` (`check/snapshot_encoding_4.md:105`) | `after`: `null`, or `{gen, seq}` of that removal |
| `owner_wallet_removed` | the wallet's latest event (its current add or a later confirmation) and its current state | `InventoryWallet.events` (`ledgers.rs:163-176`, appended at `:2253-2272`) holds every add, removal and confirmation position in order, and `InventoryWallet.state` (`:170-176`) holds pending, active, suspended or removed; encoding 4 carries both (`check/snapshot_encoding_4.md:105`) | `event`: `{gen, seq}` of the latest event; `state`: `pending`, `active` or `suspended` |

The remaining signed kinds need no new field:
- Already bound to a subject or state named in the signed bytes: `owner_wallet_confirmed` names
  `recovery` and is refused unless the wallet is suspended by it (`ledgers.rs:2236-2240`);
  `attempt_resolved` names `id`, `attempt` and `occurrence` and is refused unless that attempt is
  live and its occurrence is next (`:4920-4946`); a pilot-rules seat `deposit_address` names its
  `account` outside the body and its `index`, and a stale index is refused (`book.rs:808-828`);
  the three kill-switch resumes name their switch's active stop (`ledgers.rs:1934-1939`,
  `pilot.rs:39-47`).
- One-time creations whose state is monotone: `pilot_account_enrolled` refuses an enrolled seat or
  account (`ledgers.rs:2190-2193`); `house_address` refuses an existing address and a second
  address on one Ethereum network (`:2285-2297`), and a repeat answers its first record.
- `house_adjusted` applies the fixed signed asset and amount under a fresh nonce
  (`ledgers.rs:3320-3362`, `admit` at `:3569-3581`); it is the approved move itself, not a
  transition conditional on an unnamed state.
- `rail_paused` is one-key for an operator cause and unsigned for a service cause
  (`custody_kinds.rs:1119-1139`), and a kill-switch stop is one key (`:1119-1127`); neither is a
  two-key approval.

Checks, in the writer and in replay:
- `rail_resumed` is refused unless the rail is paused and its live pause list equals the named
  `pauses` entry for entry (cause and position). On acceptance it clears exactly that list. A new
  cause, a resumed cause, another position, or a recovery that changed the generation refuses it.
- `limits_changed` is refused unless the record that set the limits in force has the named
  `replaces` position (the `launch` or `format_upgrade` position before the first change, the last
  `limits_changed` after it, the parent's setter carried across a recovery). On acceptance
  `replaces` becomes the record's own position.
- `rail_closing` is refused unless `closing` is false and the rail's current state equals `state`
  and its newest state-changing record is at `position`. On acceptance `closing` is set. Book
  seals, outcomes and orders do not move the rail position; a bound address, a disposition, a
  pause or cause, a funding stop, a 1zt deposits stop or held arrival, and a recovery do.
- `owner_wallet_added` is refused unless `after` is null and the wallet is absent, or `after` is
  the position of the wallet's latest `owner_wallet_removed` and the wallet is `removed`. On
  acceptance the add is the latest event.
- `owner_wallet_removed` is refused unless `event` is the position of the wallet's latest event
  (its current `owner_wallet_added`, or a later `owner_wallet_confirmed`) and `state` equals the
  wallet's current state, one of pending, active or suspended. On acceptance the removal is the
  latest event.
- A `rail_resumed`, `limits_changed` or `rail_closing` is also refused when its record `time` is
  after `not_after` (section 4). A record whose named state is stale, or whose `not_after` has
  passed, is refused with a distinct reason, changes nothing and leaves its nonce unused, as every
  refusal does today.
- `rail_paused` is one key (or none for a service cause) and is not bound: a held-back signed
  operator pause can later pause a healthy rail, which is the fail-safe direction. The plan leaves
  it unbound; `not_after` could apply to it too.

Snapshot gap: encoding 4 writes only the three rail flag booleans
(`check/snapshot_encoding_4.md:107`; `crates/fbx-server/src/ledgers/state4.rs:572-588`, `:956-975`)
and `limits` without its setter position. A restored writer therefore loses pause causes and the
limits position. The next snapshot encoding must carry the pause causes with positions, the limits
setter position and the rail position, checked against the journal; an object lacking them cannot
serve a format-3 writer. Encoding 4 already carries each wallet's event positions
(`check/snapshot_encoding_4.md:105`, `state4.rs:529-560`, `:901-940`), so the wallet bindings need
no new snapshot field. Today this is also a restart defect: a restored writer has the paused flag
set with an empty pause list (`state4.rs:572-588`), so a service `rail_pause` re-journals a
duplicate for a live cause (`writer.rs:1857-1864`, accepted at `ledgers.rs:3035`, `:2998`) and
`rail_state` loses cause provenance (`ledgers.rs:2104`). No pilot-rules journal can launch today
(section 1).

## 3. Journals that exist and the format

The bodies are signed formats (`custody_kinds.rs:1067-1072`), so a required field changes the
signed bytes and the exact-field grammar. **A new format generation is needed: format 3** (already
planned in spec 1c section 8, `001c-record-format-2.md:295`, and plan 1zx section 7,
`001zx-book-capacity-and-order-life.md:224-234`). Format 2's rule stays frozen:
- Old format-2 records replay unchanged: each record is decoded and checked under its own `fmt`
  (`001a-record-format-1.md:45`). A format-2 test-journal `limits_changed` or `house_adjusted` keeps
  its `-v1` form (`custody_kinds.rs:932-948`); the format-2 pilot-rules records in
  `record_lines_mainnet.json` keep replaying under format 2's rule. No real journal holds a
  format-2 pilot-rules record, because none can launch today.
- Format 3 gives each kind whose signed bytes differ from format 2's a `-v2` tag
  (`fbx-limits-changed-v2`, `fbx-rail-resumed-v2`, `fbx-rail-closing-v2`,
  `fbx-owner-wallet-added-v2`, `fbx-owner-wallet-removed-v2`, and the test-journal
  `house_adjusted` and `limits_changed` forms) and binds the launch hash and generation on every
  signed kind, test journals included (hardening item 2); the scheme itself is unchanged (tag,
  launch hash, generation, canonical body without `operators`). A format-3 record with a format-2
  body or `-v1` tag for these kinds is refused.
- The launch and upgrade checks must refuse: a pilot-rules `launch` at format 2 (today
  `PILOT_LAUNCH_LATER` refuses every pilot-rules launch; when gate G5 lifts it, `fmt` 2 for
  `pilot_rules` stays refused); a `format_upgrade` from or to a pilot-rules journal (today refused
  by the mainnet-rail rule, `crates/fbx-journal/src/chain.rs:117-125`, `record.rs:740-749`, and
  `check_pilot_launch`, `ledgers.rs:1686-1692`), so the real-money journal launches at format 3
  with its own ceremony and there is no unbound format-2-to-3 upgrade. A `format_upgrade` under
  `fmt` 2 with `from_format` not below its own format stays refused (`record.rs:1017-1024`;
  `chain.rs:105-110`). If a later spec does define a 2-to-3 upgrade, its check must refuse a parent
  with live pause causes, held arrivals or a deposits stop; the new generation's `gen` already
  makes old pending signatures fail verification (`001c:76`).

## 4. Expiry

State binding is not expiry: while the named state stays current, a held-back approval still
applies. **All three rail/limits bodies carry `not_after`, required: a time in the record `time`
grammar `YYYY-MM-DDThh:mm:ss.ffffffZ` (`crates/fbx-journal/src/record.rs:1274`). Writer and replay
refuse the record when its own `time` is after `not_after` (equal is accepted), with a distinct
reason, changing nothing and leaving the nonce unused.** The two wallet records do not carry it: a
later add, removal, confirmation or recovery, or a pending wallet becoming active, changes their
named state or latest event and refuses the old approval. Cost:
operator and writer clocks must agree within a stated margin, so a wrong device clock can expire a
valid approval or stretch it; the signer needs the current time, and one more field is signed. A
latest position instead of a time needs no clock agreement and is replay-exact, but the exchange
seals every interval including empty batches (`001a-record-format-1.md:319`), so a head-position
bound expires from unrelated seals; for `rail_closing` the rail position already refuses any rail
change, leaving `not_after` to bound unchanged-state staleness on all three. Without `not_after`, a
stored signature submitted later while its named state still holds would still apply; the three
rail/limits approvals carry it so they do not.

## 5. The five hardening items (issue #490 P3)

1. **Weak Ed25519 operator keys — accept, later slice M1 (class A).** `OperatorKey::is_point`
   checks only canonical decoding (`crates/fbx-journal/src/custody.rs:73-77`), `Custody::new`
   accepts it (`:510-522`), and both verifiers call non-strict `key.verify`
   (`custody_kinds.rs:976`, `:1153`). Confirm with the one-line test first (identity point key,
   R=identity, S=0), then refuse weak or non-torsion-free keys in `Custody::new` and/or use
   `verify_strict`; the attack needs a substituted key file at the ceremony.
2. **Test-journal `house_adjusted` and `limits_changed` bind no launch hash or generation —
   accept, folded into format 3 (S0).** `signed_message` (`custody_kinds.rs:932-948`) and
   `verify_operators` (`:958-982`) sign only tag and body in a test journal; format 3 signs both
   kinds with the launch hash and generation, as mainnet does. Test money only until then.
3. **Custody mainnet client and `PairedReader` — accept, later custody slice C1 (class A,
   fbx-custody).** The cited `fbx-custody-ethereum/src/providers.rs` (~372-376) is in the custody
   repository, not opened here; its current behaviour and chain pinning were not checked. Pin the
   chain (chain id and genesis or block-0 hash) and wire the paired reader into the service before
   enabling a mainnet client.
4. **Deposit de-duplication by whole identity, Bitcoin `k` — accept, later custody slice C2
   (class A, fbx-custody).** The cited `fbx-custody-node/src/lib.rs` (~903-959) is in the custody
   repository, not opened here. Make `k` the vout or log index and refuse a disposition whose
   `(network, txid, k)` matches a live one with other fields; exchange replay keeps its
   disposition key (`001c:68`).
5. **Snapshot restore bounds — accept, later slice M2 (class A, this repo).** `take_marks` lets a
   carried `clock_high` or `time_high` be arbitrarily high, checking only against the journal's
   floor and its own clock (`crates/fbx-server/src/ledgers/history.rs:648-713`), and `balances_at`
   reads `available` but compares only hold and debt
   (`crates/fbx-server/src/restore4.rs:478-514`); bound the marks by the snapshot's own record
   time and position and compare `available` too. Snapshot objects are digest-pinned, so this is
   defense in depth.

The issue's `owner_wallet_added` suspicion is confirmed by the code (section 1); the two owner
wallet records are bound in section 2 and slices S0–S1. The other suspicions are not this plan.

## 6. Build slices

All class A. Each slice commits its failing checks or tests first, then its code. A wrong build
for each refusal turns its test red. Run: `python3 -I check/journal_lines.py`,
`python3 -I check/journal_lines_selftest.py`, and the named Rust tests under
`eval "$(check/test_env.sh)"`.

| Slice | Class | Content | Proof |
| --- | --- | --- | --- |
| S0 Format 3 grammar and oracle | A | The five bodies and `-v2` tags; test-journal `house_adjusted`/`limits_changed` bind launch hash and generation; snapshot grammar carries pause causes, limits position and rail position; `check/journal_lines.py` grammar, checks and selftest; format-2 records unchanged | `check/journal_lines_selftest.py` plants: missing, extra or wrong `pauses`, `replaces`, `state`/`position`, `after`, `event`, `state` (wallet), `not_after`; wrong tag; a format-3 record with a format-2 body; a pilot-rules launch or upgrade at format 2. The pre-change `record_lines_mainnet.json` and a format-2 test journal with `limits_changed` still pass |
| S1 Writer, replay, snapshot binding | A | Writer and replay refuse a stale or expired approval for the five kinds; keep the limits setter position and the rail position (wallet event positions are already carried); snapshot carries and checks the new state | `a_stale_two_key_approval_is_refused`: a co-signed `rail_resumed` for pause P1 is refused after a new cause P2; a held-back `limits_changed` is refused after another; a held-back `rail_closing` is refused after a rail-state change; a held-back `owner_wallet_added` is refused after the wallet was added and removed; a held-back `owner_wallet_removed` is refused after a re-add, a held-back `owner_wallet_removed` signed while suspended is refused after `owner_wallet_confirmed`, a held-back `owner_wallet_removed` signed while active is refused after a recovery suspends the wallet, and a removal after confirmation is accepted; each changes nothing and leaves the nonce unused. `an_expired_two_key_approval_is_refused`: each of `rail_resumed`, `limits_changed` and `rail_closing` whose `not_after` is before its record `time` is refused, at equality it is accepted, and the refusal leaves nothing changed and the nonce unused. `a_pre_change_journal_replays_unchanged`: replay of format-2 `record_lines_mainnet.json` and of a seeded format-2 test journal with `limits_changed`. A pre-change snapshot at a format-2 position restores; a format-3 restore refuses missing or mismatched carried state |
| S2 Operator tool | A | Extend the listener's state read so `draft`, `verify` and `show` require and display the named state and `not_after` (today `identity` returns only the pin, `fbx-operator/src/lib.rs:929-950`) | `the_operator_tool_refuses_a_body_that_does_not_name_the_state`: `draft` with an old body or a hand-written body lacking `pauses`, `replaces`, `state`, `position`, `after`, `event` or `not_after` is refused before signing; `show` prints the pause, limits, rail or wallet state in words and the expiry; a stale or expired signed request is refused by the writer; a wrong build that signs the old body goes red |
| S3 Weak operator keys (M1) | A | One-line red test first; refuse weak or non-torsion-free keys in `Custody::new` and/or use `verify_strict` | The identity-point key test confirms the hazard before the fix; the refused key cannot launch or verify; a valid key still launches |
| S4 Snapshot restore bounds (M2) | A | Bound carried `clock_high`/`time_high` by the snapshot's own record time and position; compare `available` in `balances_at` | A restored object carrying a mark above the snapshot's time or position is passed over; one whose `available` differs from the newest balance is passed over |
| C1, C2 Custody hardening | A (fbx-custody) | Pinned-chain paired reader wired into the service; `k` = vout or log index and `(network, txid, k)` de-duplication with conflict refusal | In the custody repository: paired providers pinned to the chain; a duplicate output with other fields refused; not run in this repo |

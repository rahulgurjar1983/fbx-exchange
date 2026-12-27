# Plan 1zt: three kill switches for the mainnet pilot (G16)

Status: fourth revision, 2026-12-05. Class A: matching, money and journal. The first
real-money phase is Variant M of the pilot plan (`specs/001zs-manual-signing-and-flow-caps.md`
sections 1–2): one human owner signs every withdrawal on a hardware wallet, and an
operator-run adapter posts to the custody listener. There is no automated custody service or
unattended broadcast in that phase. One operator key can stop trading, deposits or withdrawals;
both keys resume. Each switch covers the whole pilot and leaves the other two activities running
under their usual checks. The owner must be able to confirm each stop from one phone in under
60 seconds. This plan amends 1m, the pilot format and operator path before real money.

## 1. Today's code

The following references describe this worktree's current code, not the proposed behavior.

| Behavior today | Code |
| --- | --- |
| An operator rail pause needs one launch key; resume and closing need both. Resume clears pause; closing persists. | `crates/fbx-journal/src/custody_kinds.rs:1038-1082`, `crates/fbx-server/src/ledgers.rs:1697-1752` |
| Rail pause sends otherwise creditable deposits to `rail_stopped` suspense, restricts credit-out and payout operations, and permits specified cancels and rebroadcasts. Closing blocks direct credits and `rail_stopped` credit-out. | `crates/fbx-server/src/ledgers.rs:1094-1166`, `:1520-1532`, `:2677-2687`, `:2992-3014`, `:4264-4279` |
| New deposit address issuance is refused on a paused, closing or funding-stopped rail. | `crates/fbx-server/src/ledgers.rs:4120-4162` |
| Suspense credit-out accepts an operator-supplied enrolled account; deposit-address ownership is tracked separately. | `crates/fbx-server/src/book.rs:1702`, `crates/fbx-server/src/ledgers.rs:1147-1165`, `:4030-4054`, `:4102-4106` |
| Zero withdrawal `day` and `exchange_day` limits can refuse new requests, but do not themselves stop authorization of an earlier request. Today's limit map has no `deposit_day`. | `crates/fbx-server/src/ledgers.rs:1018-1029`, `:1168-1180`, `:2043-2072`, `:2450-2508`, `:1504-1532`, `crates/fbx-journal/src/custody.rs:129-140` |
| There is no market halt: place and modify reach their ordinary checks, the scheduler seals and settles, and startup settles an unfinished sealed batch. | `crates/fbx-server/src/book.rs:1834-1896`, `:1985-2008`, `:2073-2105`, `:2180-2283`, `crates/fbx-api/src/service.rs:1892-1979`, `crates/fbx-server/src/writer.rs:486-488`, `:545-588` |
| The operator listener has other signed operations; custody has separate rail controls. The public reads and page have no switches. | `crates/fbx-api/src/internal.rs:132-170`, `:778-811`, `crates/fbx-api/src/http.rs:4336-4356`, `:5470-5537`, `:5651-5684`, `deploy/front/site/app.js:448-465`, `:1523-1553`, `:1627-1650` |
| A format-2 mainnet journal cannot be upgraded in place; current launch terms accept test terms only. | `crates/fbx-journal/src/record.rs:708-717`, `crates/fbx-journal/src/chain.rs:101-121`, `crates/fbx-api/src/launch_terms.rs:124-128` |

## 2. Records, authority and launch order

Add exactly three switch record kinds to format 2. Each has `account:null`, applies to the
whole journal, and starts off. Each names its scope explicitly (amended 2026-12-23, issue #494):
`market_halt` carries `book`, and `deposits_stop` and `withdrawals_stop` carry `rail`. In this
format the only values taken are the ones that mean the whole pilot: `book` is the journal's one
listed book, `BTC-USDT`, and `rail` is `null`, meaning every rail. A later format may admit other
values without changing the bytes of records written now; any other value is refused here.

| Kind | `on:true` | Signing tag |
| --- | --- | --- |
| `market_halt` | Halt place, modify and clearing at a batch boundary | `fbx-market-halt-v1` |
| `deposits_stop` | Hold eligible bound-address arrivals without credit | `fbx-deposits-stop-v1` |
| `withdrawals_stop` | Refuse new user requests and send or bump authorizations | `fbx-withdrawals-stop-v1` |

Each body has exactly `nonce`, `on`, `operators`, `stop` and its scope key (`book` for
`market_halt`, `rail` for the other two), in canonical key order. `nonce` is
16 random bytes in 32 lower-case hex characters; `on` is a JSON boolean. `stop` is null for a
stop and otherwise `{"gen":<32 lower-case hex>,"seq":<integer 1 to 2^53 - 1>}`, the active
stop position of this kind. Each operator entry has exactly `operator` (32-byte Ed25519 public
key as 64 lower-case hex characters) and `signature` (64 bytes as 128 lower-case hex characters).
A stop needs exactly one launch key; a resume needs both distinct launch keys in ascending key
order. Sign the ASCII tag, launch hash as 64 lower-case hex ASCII characters, current generation
as 32 lower-case hex ASCII characters, and canonical UTF-8 JSON of the body without `operators`
(its scope key included, so a signature cannot be moved to another scope),
with no separators, following 1c's pilot signature format. Writer and replay verify signatures,
generation, scope and nonce use. One-key switch stops use a stop nonce domain separate from
the two-key resume domain, across all three switches; a stop cannot consume a resume nonce.
Keep the existing pilot signed-record nonce rules for other records. Within each switch domain,
reuse of a consumed nonce is refused. A refused call writes nothing and consumes no nonce.

Reasserting an already-on switch is an idempotent no-op: return its existing stop position, write
no record, consume no nonce, and create no epoch. Authenticate and rate-limit the route before
writer admission, including reassertions. A pending resume remains valid; a resume naming another,
orphaned, or no active stop is refused. There is no cooldown: either key may stop again immediately
after resume. A switch record itself moves no money and has effect at its writer position;
a deposit resume only turns the switch off; subsequent transactions release held arrivals as
described below. A lost or stolen key requires a new journal under 1m section 6's operator-key threat entry;
1m does not specify a complete compromised-key response procedure. Filing and designing that
procedure is out of scope below.

**The certification profile (spec 1m section 1).** A pilot-rules journal — the mainnet journal or
its rehearsal journal, never an ordinary test journal — may be launched as the certification
profile, with trading disabled for its lifetime. **Its identity is the launch, not a record's
position:** the profile is exactly a pilot-rules journal whose `launch` carries
`certification_profile` `true` (1m section 1). Replay derives it from the launch; encoding 4's
`pilot` section carries it, so a snapshot restore and the tail keep it, and replay checks the
restored value against the launch. In such a journal the writer and replay refuse every
`market_halt on:false` at any position, forever, also after a restart and a restore, so the
operators cannot resume trading. The journal must still set `market_halt on:true` as the first
record after `book_listed`, before any order and before any `seal`; the preflight refuses to fund
a profile without that halt, or whose book has accepted an order or written a `seal`. A
`seal_skipped` with reason `market_halted` neither accepts an order nor writes a `seal`. An
ordinary journal whose halt happens to be that first record is not the profile — its launch
carries nothing — so its resume is unchanged; section 3's halt rules are otherwise unchanged.

**One format slice.** Build 1zr S0, then 1zs slice 0, then this plan's slice 0, before the
final Rust parity build and before G5 or any real-money launch. Retain 1zr's S0–S6 and 1zs's
preflight requirements. Carry their vectors forward and produce one final signed set using the
resulting launch hashes. Specify the three switch records, per-arrival admission record, held-arrival
and bound-seat state, replay rules,
and `seal_skipped.reason = "market_halted"` in 1c, the Python checker, encoding 4 and vectors.
Append `pilot.kill_switches` after 1zs's `deposit_daily` in encoding 4: the three switch names
map to null or the active stop's existing `position` map. Snapshot the held arrivals and the
binding evidence needed for every bound suspense arrival as specified below. Snapshot and replay
retain both switch nonce domains as well as the existing pilot signed-record nonce state. No dispatch state is added. These additions apply to pilot-rules
mainnet and rehearsal journals; ordinary test journal grammar stays unchanged. A mainnet journal
launched without this gate needs a new journal and ceremony.

## 3. Writer behavior

The writer is the single serialization point. Apply every applicable switch and rail check before
mutation or a new record; unrelated controls remain in force. A valid retry of a previously
journaled request returns its existing reply and creates no new effect. A switch refusal consumes
no client id. The following table specifies fresh requests and scheduled work.

| Request or scheduled action | Trading halted | Deposits stopped | Withdrawals stopped |
| --- | --- | --- | --- |
| Place | Refuse `market_halted` | Usual | Usual |
| Modify, including reduction or replacement | Refuse `market_halted` | Usual | Usual |
| Cancel / cancel-all | Usual | Usual | Usual |
| Seal / clearing | No new seal or clearing; a batch sealed before the halt settles normally | Usual | Usual |
| Bound-address eligible deposit arrival | Usual | Journal held, no credit | Usual |
| Suspense credit-out | Usual | Refuse while stopped | Usual |
| User withdrawal request | Usual | Usual | Refuse `withdrawals_stopped` |
| User withdrawal `attempt_authorized` send or bump | Usual | Usual | Refuse, including for an earlier request |
| User withdrawal `attempt_authorized` cancel | Usual | Usual | Allowed under existing safety-cancel rules, including after wallet removal or expiry |
| House operations: Ethereum sweeps and gas top-ups | Usual | Usual | Usual, including request and send, bump or cancel authorization; rail controls still apply |
| Prepare, broadcast, cancel, expire or complete an already authorized attempt | Usual | Usual | Follow 1m and 1zs unchanged |
| `rail_closing` | Usual | Refuse for a rail while the deposits stop is active or held arrivals exist on it | Usual |

### Trading

The halt takes effect at the next batch boundary. If a seal wins the writer before the halt, finish
its frozen outcome and queued actions before recording the halt, including recovery of a sealed
batch after restart. If the halt wins, no seal starts. After the halt record and before resume,
no fresh place, modify, seal, outcome or clearing is accepted; cancels and cancel-all work. Retain
the book and reservations. Due slots are recorded in order as `seal_skipped` with reason
`market_halted`, in bounded work; they do not activate next-batch limits. A resume accounts for due
halted slots without clearing them, and starts a fresh batch whose first seal is scheduled strictly
after the resume. Persist enough schedule state for that rule across restart and clock rollback;
verify ordering on replay. Do not let skip backlog prevent cancels or the other switches' work.
The timing drill includes a winning seal at the pilot's maximum supported load. Report an
unconfirmed stop if commit or archive acknowledgement is uncertain; read status rather than
claiming success.

### Deposits and closing

For an arrival at a bound deposit address during a deposits stop, retain the address's bound seat
at the arrival's disposition position, never an operator-selected account. Journal an eligible
arrival as held in `rail_stopped` suspense, without user credit, net-inflow charge or daily credit
charge. The stop takes precedence over the `net` and `deposit_day` cap classification for such an
arrival: test those caps at its later admission. Continue the ordinary identity, occurrence, finality, origin,
minimum, asset, reorg, reconciliation and verified-backup cursor rules. Ineligible arrivals retain
their usual classification, and arrivals at unbound addresses behave as today. A removal reverses
the live occurrence; a re-inclusion is classified anew.

The resume record only turns the switch off. In later writer transactions, admit live held
eligible arrivals in original disposition order on each unpaused rail, using the limits and UTC-day/high-water rules at each
admission position and updating caps after each credit. Each arrival has its own journaled admission
record, which identifies its live occurrence and contains the disposition, bound seat, original
origin decision and all information needed to derive its balance and cap effects. That one record
is the atomic replay boundary for that arrival; do not split its state transition across records.
Credit the bound seat if within both caps; otherwise move it to `over_limit` suspense with the same
live occurrence, bound seat and original origin decision. A retry cannot release it twice.

Journal the held marker per arrival and retain it across snapshots, archive segment cuts, restart
and recovery. Clear it only in that arrival's admission record when credited to its bound seat or
moved to suspense carrying its bound seat and original origin decision; a removal reverses the live
occurrence and its marker. If a rail is paused, leave its arrivals held until ordinary rail checks
permit admission; they do not block releases on another rail. A new deposits stop suspends further
admissions until resumed again. Replay from any record boundary reconstructs the remaining held
set, and the writer continues releasing it after recovery while the switch is off and rail permits.
Other origin, finality and occurrence checks remain in force. Neither stop nor resume sends funds on
chain. House funding, sweeps and top-ups retain their own rules.

Issue #334 is included: **every suspense credit-out of an arrival with a bound seat**, regardless
of when or why it entered suspense, may credit only that seat. Writer and replay enforce this on
all applicable suspense reasons, including `over_limit` and `rail_stopped`, not just arrivals during
a stop. Resolve the binding at the original disposition position, preserve it through reclassification,
reorg handling and snapshots, and refuse a missing or ambiguous proof rather than accepting an
operator's choice. Preserve enough historical binding evidence to validate both full replay and
snapshot/tail; existing unbound-address rules remain unchanged.

Refuse `rail_closing` while the deposits stop is active or any live held arrival for that rail
remains, regardless of the rail pause state. Resume with both keys and finish admission first, then close. Closing retains 1m's existing
credit-out rules; there is no special `rail_stopped` closing exit. Test both the active-stop and
held-arrival refusals, including replay and snapshot/tail.

### Withdrawals

After a withdrawals stop record, the writer refuses new user withdrawal requests and new user
withdrawal `attempt_authorized` records of kind `send` or `bump`, including for a request made
earlier. A cancel authorization remains allowed under the existing rules, including the safety
cancel after wallet removal or the 60-minute expiry of 1zs, so its hold can be settled while
stopped. A pre-stop request without an authorization can wait or be cancelled under existing rules.
An already authorized attempt continues under 1m and 1zs unchanged: it may be prepared,
broadcast, cancelled, expire or complete. Retain its hold and chain-evidence rules. The switch does
not apply to 1zr's Ethereum sweeps or gas top-ups: these house operations move funds only between
the pilot's own addresses. `rail_paused` remains the rail-wide control for those operations, subject
to its existing safety-cancel and rebroadcast rules. Changing caps or rail flags does not clear the
switch.

**Accepted residual risk:** at most the already authorized attempts can still leave after a stop;
each authorizes one amount to an address proven to be the owner's at authorization. Under Variant M
the owner stops those attempts by not signing or by the existing cancel. There is no dispatch intent,
permit, egress fence or new dispatch snapshot state in this plan.

## 4. Replay, recovery and operator surface

Writer and replay enforce the same switch transitions, signers, nonce rules and request boundaries.
Replay rejects planted place, modify, seal or clearing after halt; user withdrawal request or send/bump authorization after a
withdrawal stop; direct credit or suspense credit-out during a deposit stop; wrong-seat bound
suspense credit-out; and closing during a stop or with held arrivals. It accepts the valid pre-stop
sealed-batch, safety-cancel and pre-stop-authorized withdrawal controls, and house operations under
their ordinary rail rules. Scope authorization checks by operation in both writer and replay.
Recompute each held release at its own record, including caps, origin decision and binding, and
reject altered results or duplicate releases. Snapshot restore compares active stops, held
arrivals, bindings, schedule state and signed nonces with the journal at the cut before applying the
tail. Recovery inherits the selected parent's switch state; if a lost tail may contain a stop, check
owner receipts and reassert intended stops before reopening writes. Keep 1m's recovery rail pauses.

Expose switch status with the public watermark and in the custody listener's `rail_state`. Return
409 `market_halted` or `withdrawals_stopped` for fresh affected requests. Hide deposit address and
QR while stopped, but retain history and label held arrivals as waiting for credit. The trade view
keeps the book and cancel controls visible; funds keeps withdrawal status and eligible cancels
visible. Reads and refusals must reflect the effective committed switch; stale reads prompt refresh.

Add three signed `POST /operator/v1/pilot/<kind>` routes to G4's mTLS operator listener and expose
active stop positions and committed/archive positions through operator identity/status. Rate-limit
each authenticated caller. The owner uses phone shortcuts with one locally held key and the pinned
journal for stops; resumes use G4's draft, show, sign on both devices, and submit against the active
position. Report success only after commit and primary archive acknowledgement. On timeout read
status; if it cannot establish the archived effective position, report unknown. The real phone,
private path, signer and end-to-end timing must be proven in rehearsal.

## 5. Slices and acceptance

Class A: land the format/checker first, then tests and implementation in order. For each bad plant,
run a valid control first and assert the precise refusal. Exercise actual release-binary replay and
snapshot/tail through G5. Independence tests use funded pilot-rules writers, both rails where
applicable, open unrelated gates and cap room; assert journal positions and actual balances, clears,
credits and authorizations or completions, not just endpoint responses. Estimates are agent-days
including review; G4 and G17 base work remains charged to those gates.

| Slice | Acceptance and adversarial checks | Days |
| --- | --- | ---: |
| 0. Shared format | Three records, canonical signatures, separate stop/resume nonce domains, held/binding and switch snapshot grammar, halted skip, Python checker and mainnet/rehearsal vectors. Test one-key stop, two-key resume, immediate one-key re-stop, idempotent reassertion preserving a pending resume, and all three overlapping. Test a one-key stop of a different switch using a pending two-key resume nonce: the resume still succeeds; reject reuse within either domain. Plant bad signatures, duplicate key, stale generation/stop, omitted state, bad snapshot ancestry and use in ordinary test journals. Add checker and snapshot selftests for the new grammar and rejected plants; these must fail on `origin/main` before implementation. | 2 |
| 1. Trading and recovery | Halt leaves deposits and withdrawals running; both seal-race orders, restart after seal, cancels, skip backlog, fresh batch on resume, full replay and snapshot/tail. Plant place, modify, seal and outcome during halt and an incorrect resume schedule. | 1 |
| 2. Deposits, closing and #334 | Stop leaves trading and withdrawals running. Test bound arrival held without credit, deterministic ordered admissions after resume with cap room and over-limit, UTC rollover, retry, removal/re-inclusion, pause and unbound address. Refuse closing with an active stop or live held arrival, both paused and unpaused, in writer and replay; resume, admit, then close. For both stopped and ordinary bound arrivals, run valid same-seat credit controls and plant wrong-seat credit in writer, full replay and snapshot/tail, including over-limit. Check binding evidence and original origin decision across restore, including paused rail and over-limit reclassification. Test: `recovery from a segment that ends inside a resume releases every held arrival exactly once` (cut after resume and between individual admissions; verify balances and markers). | 2 |
| 3. Withdrawals | Stop leaves trading and deposits running. Race stop against user request and send/bump authorization; refuse each after stop, including for an earlier request, with cap room. Authorize and settle safety cancels after wallet removal and 60-minute expiry while stopped, including restart and replay. Exercise pre-stop authorization through prepare, broadcast and completion. Prove Ethereum sweeps and gas top-ups continue while withdrawals are stopped and obey rail pause. Plant post-stop user request and send/bump authorization; accept valid cancels and house authorizations in writer and replay. | 1 |
| 4. Operator and rehearsal | Each key and phone shortcut independently stops its activity in under 60 seconds, including a full winning seal; both devices resume. Flood rate-limited reassertions while signing a resume and verify no new epoch or journal records and eventual progress; stop immediately again with one key. Test stale pins, wrong listener, timeout before/after commit, archive confirmation, UI and both rails. Run production-shaped Variant M rehearsal without real funds and keep release preflight and plant results. | 1.5 |

Total **7.5 agent-days**. Keep the controls, exact failures and rehearsal evidence with the
adversarial review. Obtain the owner's G22 approval before the first real deposit.

### 5.1 Slice 0 as built: the format decisions (2026-12-23)

Slice 0 builds what slices 1 to 3 share: the three records, their signatures and nonce domains,
each switch's transitions in the line checker and in Rust replay, the halted skip's grammar, and
four new keys of encoding 4's and encoding 5's `pilot` map. It builds no effect of a switch:
place, modify, seal, credit, credit-out, request, authorization and closing keep today's rules in
the checker and in Rust until slice 1, 2 or 3 adds its effect to both. The plan left the details
below open; each was decided so that no existing journal replays differently: no line of any
vector on `origin/main` changes, a test journal's snapshot carries no `pilot` map, and every
pilot-rules launch stays refused (`PILOT_LAUNCH_LATER`, `crates/fbx-server/src/writer.rs`).
Build or buy: nothing new is hand-rolled. Signatures are Ed25519 (RFC 8032) through
`ed25519-dalek` and `check/ed25519_rfc8032.py`; bodies are the journal's canonical JSON; the
snapshot is encoding 4's and 5's CBOR (RFC 8949).

1. **Kinds.** `market_halt`, `deposits_stop` and `withdrawals_stop` are record format 2 kinds of a
   pilot-rules journal only: mainnet rails, or one of plan 1zr's rehearsal rail sets. `account` is
   null and the body has no `book`. The checker and Rust replay refuse each in format 1 and in a
   test journal. The database's `record_kind` does not gain them here: the first slice that lets a
   writer journal one (slice 1) adds them in its migration, and until then `fbx_append` refuses
   every switch line. So the vectors are a new file,
   `crates/fbx-journal/tests/record_lines_kill_switches.json`, kept out of the fbx-io append corpus
   (`crates/fbx-io/tests/support/append_cases.rs`) and its pinned fuzz counts until that migration.
2. **Body.** Exactly `nonce`, `on`, `operators`, `stop` and the scope key, in canonical key
   order: `book`, `nonce`, `on`, `operators`, `stop` for `market_halt`, and `nonce`, `on`,
   `operators`, `rail`, `stop` for the other two. The scope is an explicit value, never an absent
   key: `book` is a book id (record format 1's grammar) and this format takes only `BTC-USDT`, the
   one listed book; `rail` is a rail id or `null`, and this format takes only `null`, every rail.
   A stop and its resume carry the same scope, which with one value per kind they always do; a
   later format that admits other values keeps a stop per scope and refuses a resume of another
   scope. The checker refuses any other value by a named check, and Rust's parse by
   `check_specific`, so the writer and replay refuse it too. `nonce` is 32
   lower-case hex (16 bytes, any value). `on` is a JSON boolean. `stop` is `null` exactly when `on`
   is `true`; otherwise it is exactly `{"gen":<32 lower-case hex>,"seq":<integer 1 to 2^53 − 1>}`.
   `operators` has exactly one entry for a stop and exactly two for a resume, with `operator`
   strictly rising; each entry is exactly `operator` (64 lower-case hex, a canonical Ed25519 point)
   and `signature` (128 lower-case hex).
3. **Signed bytes.** As 1c's pilot signatures: the ASCII tag (`fbx-market-halt-v1`,
   `fbx-deposits-stop-v1` or `fbx-withdrawals-stop-v1`), the launch hash as 64 lower-case hex
   ASCII, the record's own `gen` as 32 lower-case hex ASCII, then the canonical JSON of the body
   without `operators`, with nothing between. The bytes cover `on`, `stop` and `nonce`, so a stop
   never verifies as a resume, one switch's record never as another's, and a record signed in one
   generation never in another.
4. **Signers.** A stop carries one signature, by either of the generation's two operator keys. A
   resume carries both keys, rising, each once, so the same key twice is refused. A stranger's key
   and a signature that does not verify over decision 3's bytes are refused.
5. **Transitions.** Each switch is off at the launch, or on at its active stop: the position of the
   `on:true` record that set it. An `on:true` is taken only while its switch is off, and sets it
   on at the record's own position. An `on:false` is taken only while its switch is on and its
   `stop` is that active stop's position, and turns it off. So these are refused: a second
   `on:true` while on (a reassertion writes no record, decision 7), an `on:false` while off, and
   an `on:false` naming any other position: an earlier stop already resumed, another switch's
   stop, a stop on a tail a recovery orphaned, or a position that is no stop. A recovery's
   generation takes each switch as it stood at the parent, so a stop on the orphaned tail is not
   active. In a journal whose launch carries `certification_profile`, every `market_halt on:false`
   is refused (decision 11).
6. **Nonce domains.** Two journal-wide sets: the stop domain holds the nonce of every `on:true` of
   the three kinds, and the resume domain that of every `on:false`. A switch record's nonce must be
   new to its own domain only: it is not checked against the other domain or against the signed
   kinds' one set (`custody.nonces`), and no other signed kind is checked against either domain. So
   neither a one-key stop nor any other signed record can consume a nonce a pending two-key
   resume carries. One message cannot be journaled twice: within a domain the nonce refuses it,
   and across domains, kinds and generations decision 3's bytes do. A recovery keeps both domains
   as they stood at its parent.
7. **Reassertion.** A stop of a switch that is already on answers its active stop position and
   writes nothing: no record, no nonce, no epoch. Rust's `Book::kill_switch`, the admission every
   later writer call and replay share, checks the scope, signer and signature first, and then
   answers `Switched::Already` with the position. A pending resume naming that position stays
   valid. The route, its authentication and its rate limit are slice 4's.
8. **The halted skip.** `seal_skipped.reason` gains `market_halted`: record format 2 only, in a
   pilot-rules journal only, and only while `market_halt` is on. Rust refuses it in a format-1
   line (`SkipReason::MarketHalted`), and `Book::skipped` refuses it in a test journal and while
   the halt is off. Slice 1 adds the halted schedule: no seal or outcome after the halt, slots in
   order, the fresh batch on resume, and the schedule state a snapshot needs for them. The
   checker now refuses an unrecognised `seal_skipped` reason in every line, format 1 and test
   rules included, as Rust always did; no vector or fixture line on `origin/main` has one.
9. **Encoding 4's and 5's `pilot` map** gains four keys after `deposit_daily`, in this order, in
   every pilot map. There is no staged form: the Rust writer writes them from this slice.
   - `kill_switches`: a map `market_halt`, `deposits_stop`, `withdrawals_stop`, in that order, each
     null when the switch is off, or a map of the active stop: `position` and then its scope,
     `book` (text, only `BTC-USDT`) for `market_halt` and `rail` (only null) for the other two.
   - `switch_nonces`: a map `stop`, `resume`, each an array of `nonce`, rising and unique.
   - `held`: an array of arrays [`position` (the held arrival's disposition record), `identity`,
     `occurrence`, `seat` (`account`)], by position rising, identities unique.
   - `certification_profile`: a bool, true exactly when the launch carries `certification_profile`.

   On the object alone: each active stop's `seq` is at most the snapshot's, and no two are equal;
   `stop` holds exactly as many nonces as `resume` plus the number of active stops, since every
   stop consumes one stop nonce and every resume ends one stop; each `held` entry's `seq` is at
   most the snapshot's, its identity and occurrence are a live, uncredited `suspense` entry with
   reason `rail_stopped` in `custody.dispositions`, and `custody.addresses` binds the identity's
   `to` on that entry's rail to `seat`. A restore compares `kill_switches` and `switch_nonces`
   with what the journal's records give at the cut: Rust's `fill_from` books the switch records
   as replay books them, and the line checker compares its replay, `certification_profile`
   included. Until slice 1 the Rust restore refuses `certification_profile` true. The
   line checker requires `held` to be its replay's held set, empty until slice 2. Every existing
   pilot fixture gains the four keys (all off, empty and false). No stored object changes: no
   pilot-rules journal or snapshot exists anywhere, and a test journal's snapshot has no `pilot`
   map.
10. **Held arrivals and binding evidence.** The record form that holds an arrival (its marker) and
    the per-arrival admission record are slice 2's, with their checker rules and vectors; slice 2
    may amend `held` in place, before G5. Until then the Rust writer writes `held` empty and a
    restore refuses a non-empty one, naming plan 1zt slice 2. Binding evidence needs no new key:
    a `deposit_address` binding is never replaced or removed (1c section 4, "Keys"), so
    `custody.addresses` at the cut is each bound address's seat at every earlier disposition, and
    a held entry's `seat` must equal it.
11. **The certification profile: where the line is.** Slice 0 takes its grammar: the launch key
    `certification_profile`, value `true` only, in a pilot-rules launch only (refused in a test
    journal's launch), decision 5's resume refusal in the checker, and decision 9's snapshot key.
    Rust's launch parse does not take the key yet: it refuses a profile journal's launch by its own
    reason, naming slice 1, and writes `certification_profile` false and refuses true. Slice 1 makes Rust read the
    key, with spec 1m Done-when 33's `a_certification_profile_refuses_a_market_halt_resume` and
    `an_ordinary_journal_that_halts_after_book_listed_can_resume`. The first-record halt and the
    funding refusals are the preflight's (plan 1zb).
12. **The checker runs ahead of the effects, and launch stays shut.** `check/journal_lines.py`
    states `HALT_EFFECTS_LATER`, `DEPOSIT_STOP_EFFECTS_LATER` and `WITHDRAWAL_STOP_EFFECTS_LATER`,
    all `True` after slice 0. Slices 1, 2 and 3 each set theirs `False` in the commit that adds
    its effect to the checker and the writer, so 2 and 3 do not touch each other's switch.
    `the_oracles_staged_mainnet_form_and_a_launchable_pilot_journal_never_coexist`
    (`crates/fbx-api/src/launch_terms.rs`) fails while any of the three is `True` and the launch
    path takes a mainnet or rehearsal journal's terms. **Amended by plan 1zzh (2026-12-26):** a
    declared Money v0 launch (`specs/001zzh-money-v0.md` V18.5) is the one stated exception. While
    a flag is `True` the test takes a declared Money v0 terms file as the only launchable
    pilot-rules form, and fails for every other, including a Money v0 file that breaks its profile
    and a decoded Money v0 launch record. Plan 1zzh section 3 defers kill switches on that journal.
13. **Rollout.** No capability marker is needed for slice 0: no release can journal a switch
    record (the database refuses the kinds, and every release refuses a pilot-rules launch), and
    a test journal's snapshot does not change. Slice 1, which adds the kinds to the database,
    adds the marker the rollout's `rules_first` checks on a pilot-rules host's rollback target.
    **Amended by plan 1zzh (2026-12-26):** every release refuses a pilot-rules launch other than a
    declared Money v0 one, and none can journal a switch record. A Money v0 journal is the first
    retained pilot-rules journal: once one exists, slices 1 to 3, like any later in-place change
    to pilot-rules replay, merge only after a full replay of a copy of every retained Money v0
    journal passes, or after that journal is closed (1zzh V18.6).

## 6. Out of scope

**Required before Scope T / automated custody: dispatch fencing.** Before an unattended custody
service can broadcast, separately design and prove a writer-ordered, durable dispatch authorization
and enforceable egress fence covering every submission and rebroadcast. Earlier review findings to
address are: cached-open state races with stop; crash before or after intent, backup, permit,
submission or report; uncertain and lost reports; same-bytes recovery; safety cancels; fencing stop
against stalled adapters; intent uniqueness across completion, snapshots and reorg reopening; and
regional recovery without blind redispatch. Prove live admission, replay, snapshot/tail, chain
evidence and stop races. None of this machinery is needed for Variant M's stated boundary.

File an issue for a complete operator-key compromise procedure: containment of a key that keeps
stopping, replacement keys and a new journal, recovery and reconciliation. Spec 1m section 6 says a
lost key means a new journal but does not provide that procedure. Also outside this plan: per-seat
or per-rail switches, public owner controls, automatic resume, automatic on-chain returns, aborting a
sealed batch, and changes to 1zs custody signing or 1zr Ethereum movement.

## 7. Review and what changed

- **Round 1:** Wrong-seat stopped-deposit credit and closing-stranded funds: closed by
  simplification R2 and R3. Dispatch race and lost reports: moved to out of scope (automated
  custody), R1. Reassertion liveness and compromised-key handling: closed by simplification R4;
  the missing full compromise procedure is an issue to file. Sealed-batch boundary and missing
  intersections: closed by simplification R5 and R6.
- **Round 2:** Bound-seat `over_limit` credits and closing intersection: closed by simplification
  R2 and R3. Intent recovery, reorg uniqueness, safety-cancel reports and submission fencing:
  moved to out of scope (automated custody), R1. Reassertion flood and resume progress: closed by
  simplification R4. Conflicting closing text and snapshot/checker coverage: closed by
  simplification R3 and R6.
- **Round 3:** Dispatch and permit complexity, including uncertain submission and recovery:
  moved to out of scope (automated custody), R1. Over-complex deposit release and wrong-seat gap:
  closed by simplification R2. Conditional closing exit: closed by simplification R3. Cooldown
  preventing an immediate emergency stop: closed by simplification R4. Halt boundary and the
  format/slice cost: closed by simplification R5 and R6.

- **Round 4:** Resume now only switches off; per-arrival journaled admissions survive archive cuts
  and recovery. Safety cancels and house operations remain available during a withdrawals stop.
  Held markers, bound seats and origin decisions survive pause and reclassification; closing waits
  for held arrivals. Separate nonce domains protect pending resumes. Corrected the address citation,
  1m threat row and acceptance tests that already passed on main. Final estimate: **7.5 agent-days**,
  including review.

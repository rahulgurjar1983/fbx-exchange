# Spec 1z: a test journal launched with rails (plan)

Status: draft plan, 2026-11-23; Codex rounds 1 and 2 answered (`plan1z-review1.md`, `plan1z-review2.md`,
`plan1z-answers.md` in
`~/claude/fbx-next/design-review-2026-11-18/`). Risk tier A (it sets a journal's custody terms). Measured on fbx-exchange `origin/main` 8a996579 in this worktree. No cargo was run.

## 1. The blocker, and what already exists

**The blocker.** The binary starts its writer with `Writer::start_stamped`
(`crates/fbx-api/src/main.rs:1259`). That passes `custody: None` (`crates/fbx-server/src/writer.rs:358`),
so an empty journal is launched at format 1 with no rails (`writer.rs:426-429`). `GET journal` then
answers `"rails": []` (`crates/fbx-api/src/internal_protocol.rs:1720-1735`, from
`Writer::custody_rails`, `writer.rs:1352-1357`). Custody plan 3a-3 is read here on the slice 1
branch, `~/claude/fbx-custody-svc1` (`feat/3a3-s1-service`, 7575d7c),
`specs/003a-3-custody-service.md`. There the service refuses a rail "the journal does not have"
(line 60), reads `launch`, `mainnet` and `rails` from `GET journal` (line 225), and records this
blocker (lines 647-657). So custody slice 2 and every testnet deposit are blocked.

**What exists already, all on main.** #131 is merged: `git merge-base --is-ancestor 5d3069a0
origin/main` exits 0.

| Part | Where |
|---|---|
| Format-2 launch with custody terms | `Chain::launch_format_2`, called by the writer's start when `custody` is `Some` (`writer.rs:426-434`) |
| A writer start that takes the terms and the server's clock | `Writer::start_format_2_stamped` (`writer.rs:281-305`). No production caller: `git grep -n "start_format_2" -- crates/fbx-api/src` finds none |
| The terms type and its checks: rail ids from 1c's list, minimums, tokens, two rising Ed25519 operator keys, test and mainnet rails never mixed | `fbx_journal::Custody::new` (`crates/fbx-journal/src/custody.rs:400-470`); `FORMAT_2_RAILS` (`custody.rs:19-33`); `MAINNET_RAILS` (`custody.rs:13`); `Custody::is_mainnet` |
| The launch body's wire form | `Launch2Wire` (`crates/fbx-journal/src/record.rs:310-319`); `RailWire`, `LimitWire`, `MarketWire` (`custody.rs:582-615`); `Custody::from_wire` (`custody.rs:555-577`, crate-private) |
| Limits: hard maxima, certification's values | `hard_maximum` (`custody.rs:104-113`); `Limits::certification` (`custody.rs:227-257`), which `Custody::new` uses (`custody.rs:498`) |
| Replay and restart of a format-2 launch | the custody state starts from the launch's terms (`crates/fbx-server/src/replay.rs:58-92`) |
| The binary's mainnet test and backup check | `fbx_io::is_mainnet` reads the record at `seq` 1 (`crates/fbx-io/src/db.rs:1228-1258`), before the lease (`main.rs:1235-1239`); `check_backup_position` (`crates/fbx-api/src/http.rs:1635-1643`) |
| An owner-only key file read | `private_file` (`crates/fbx-api/src/internal_tls.rs:13-27`): one open, metadata from the open file, mode `& 0o077` refused, 1 MiB bound |
| A launch-terms check for pilot caps | `check_pilot_caps` (`crates/fbx-server/src/ledgers.rs:1007`, mainnet launches only today) |

**Build or reuse.** Reuse. The grammar, the decoder, the checks and the launch path are the
journal's own. An outside tool cannot define this journal's launch record, so there is nothing to
buy.

## 2. The setting and its file

`FBX_LAUNCH_TERMS`: a path to a JSON file of custody terms.

**The file's schema**, its own, mapped field by field onto the launch's wire form:

| Field | Required | Form |
|---|---|---|
| `operators` | yes | an array of exactly two 64-hex Ed25519 keys, rising (`Custody::new`) |
| `rails` | yes | an array of `{"minimum": decimal string, "rail": id, "token": string or null}`, by `rail` rising, each of the three keys present (`token` is `null` for BTC, never absent) |
| `limits` | with `markets`, or neither | an object with exactly the keys `BTC`, `ETH`, `TRX`, `USDT`, each `{"ceiling": decimal string, "day": decimal string or null, "exchange_day": …, "net": …}`, all four keys present |
| `markets` | with `limits`, or neither | an object with exactly the key `BTC-USDT`, whose value has exactly `max_lots`, `max_open`, `max_price`, `max_value` (decimal string), `min_price` |

**How it is decoded.**
- Unknown fields are refused at every level.
- A duplicate key is refused. The top level, `limits` and `markets` are structs with named fields
  (serde's derive refuses a repeated field). The nested limit fields are required-present: `null` is
  a value, and absence is an error.
- Malformed values and anything after the JSON value are refused (`serde_json::from_slice`).
- Arrays that are not in their canonical order (rails by id, keys rising) are refused, not sorted.
- Key order inside an object, and whitespace, are free.
- Without `limits` and `markets`, the terms take `Limits::certification()`, and that use is for
  custody tests on regtest only (section 5).
- The result goes through the existing `Custody::from_wire`, behind a new public
  `fbx_journal::Custody::from_launch_terms(&[u8])`.

**How the file is read.**
- One `open` of the path with `O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC`: a symlink is refused, and a
  FIFO with no writer cannot block the open.
- Every check runs on that open descriptor, and the regular-file check comes before any read: a
  regular file (a FIFO, socket or device is refused here), owned by the process's user, mode with
  no group or other bits, size at most `fbx_budget::LAUNCH_TERMS_MAX` (a new named constant,
  64 KiB, as `FEED_BODY_MAX` is, `crates/fbx-budget/src/lib.rs:86`).
- Then one bounded read to the end of that same descriptor. Reading more than the bound, or less
  than the size the metadata gave, is refused.
- The pattern is `private_file`'s (`internal_tls.rs:13-27`), with the no-follow open and owner
  check added. Every error exits 2 naming `FBX_LAUNCH_TERMS`. The whole read and check is bounded by
  `fbx_budget::LAUNCH_TERMS_READ_BOUND` (a new named constant, 1 s, as `DECODE_BOUND` is,
  `crates/fbx-budget/src/lib.rs:74`).

**Refused terms**, exit 2 naming the setting:
- a field that breaks `Custody::new`: a rail id not in `FORMAT_2_RAILS` (so case variants, aliases
  and unknown ids), a wrong minimum, keys that are not two rising canonical points;
- **any mainnet rail** (`Custody::is_mainnet`): `BTC/bitcoin`, `ETH/ethereum`, `USDT/ethereum`,
  alone or mixed with test rails: "FBX_LAUNCH_TERMS launches test journals only". A mainnet
  journal's launch stays the ceremony's (spec 1p 9f and 9g). This plan adds no mainnet path.

## 3. When it applies: checked twice, the second time under the lease

1. **Before the lease (early errors only).** The file is read and decoded, and the journal's
   launch is read with a new `fbx_io::launch_terms`: a one-statement read-only read of `seq` 1,
   beside `is_mainnet` (`db.rs:1238`). It returns nothing for an empty journal and the launch's
   terms otherwise.
2. **Under the lease, before any append or any listener serves.** After `JournalDb::connect` takes
   the writer lease (`main.rs:1241-1247`), the binary reads the launch record again on the leased
   connection. It redoes the table below and `check_backup_position` from that read. A journal
   launched or upgraded by another writer between steps 1 and 2 is judged by what it now holds.
   Only then does it call `start_format_2_stamped` (journal empty) or `start_stamped` (otherwise).
   The lease is held from that read to the launch append, so no other writer can launch between
   them.

**Equality** compares `Custody` values: the file's terms after defaults, against the **original
launch's** terms (the record at `seq` 1). A later signed `limits_changed`, and a recovery
generation, do not count as a difference: the launch record is unchanged by both.

| Journal (read under the lease) | `FBX_LAUNCH_TERMS` unset | `FBX_LAUNCH_TERMS` set |
|---|---|---|
| empty | as today: format-1 launch, no rails | `start_format_2_stamped`: a format-2 launch with those terms |
| launched at format 2, equal terms | replays as today | replays; nothing is written (`writer.rs:450-459` only upgrades a format-1 chain) |
| launched at format 2, other terms | replays as today | exit 2: "FBX_LAUNCH_TERMS differs from the journal's launch" |
| launched at format 1 | as today | exit 2: "FBX_LAUNCH_TERMS needs an empty journal". It never writes the `format_upgrade` that `start_format_2` would (`writer.rs:450-458`) |
| launched mainnet | as today (its own rules) | exit 2 (terms differ; a mainnet file is refused anyway) |

A missing or unreadable file on a restart exits 2. Unsetting the setting is how a launched journal
runs without it.

**What this does not weaken.** A mainnet journal keeps every rule:
- `check_backup_position` still demands a verifier (`http.rs:1635-1643`), and now also under the
  lease;
- authorization, the house-address gate, fencing and the flags run only on `is_mainnet` terms
  (1c lines 177-187; `ledgers.rs:2910`);
- the faucet is still refused on mainnet (`crates/fbx-server/src/book.rs:1785-1787`), and nothing
  here touches it.

## 4. Not in this plan: tester funds on a rails journal

**Plan 1z changes no faucet, `seed`, `gain`, engine or replay behaviour, on any journal.** That is
a tested claim (section 6, `money_rules_on_a_rails_journal_answer_as_on_main` and
`replay_of_existing_journals_is_unchanged`).

On main today, a rails journal's faucet works like this:
- a claim credits 0.1 BTC and 10,000 USDT together, paid from the houses (`book.rs:1788-1820`);
- it answers `faucet_empty` until both houses can cover it (`book.rs:1798-1800`;
  `ledgers.rs:1895-1899`);
- `seed` is refused with any rail (`ledgers.rs:1945-1947`).

So a journal launched by this plan answers `faucet_empty` until the houses are funded. How the
testers get funds is plan 1za (`specs/001za-tester-funds-on-rails.md`). Custody slices 2 to 4 do
not wait on it.

## 5. Limits: explicit for the pilot

The owner approved the pilot caps on 2026-11-12 ("Number limits" decision 3: net deposits of 0.0005
BTC and 50 USDT, the same per account per day for withdrawals). Spec 1m line 54-57 puts them in
the launch: `day`, `exchange_day` and `net` of 50,000 satoshis and 50,000,000 micro-USDT. The
market values are 1c's "Certification's and the US$100 pilot's values" (line 309). The pilot's
file carries every limit explicitly:

```json
{"limits": {
   "BTC":  {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"},
   "ETH":  {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
   "TRX":  {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
   "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"}},
 "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000", "min_price": 1}},
 "operators": ["<64 hex>", "<64 hex>"],
 "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": null}]}
```

The ceilings are the hard maxima (`custody.rs:104-113`, decision 2). ETH and TRX are gas assets
with no day limit, as in certification (`custody.rs:227-257`).

**The deploy check reads them back.** `GET journal` gains a `limits` and a `markets` field: the
original launch's, in the wire form. The pilot's deploy check compares them, with `rails`,
`launch` and `mainnet`, to the file. Certification's defaults remain only for custody tests on
regtest.

## 6. Slices, tests first

Each slice is its own PR: plan, failing tests, code.
- **Binary tests** go in `crates/fbx-api/tests/binary.rs`, spawning the real binary
  (`exchange_with`, `binary.rs:222`, as `bad_backup_settings_are_refused_before_the_lease` does,
  `binary.rs:1021-1045`).
- **Seeding.** A test that needs an already-launched journal seeds it without this feature. A
  format-2 journal is seeded with `Writer::start_format_2` in-process (as `binary.rs:4781` does),
  then dropped. A format-1 journal is seeded with `Chain::launch` records (`started_journal`,
  `binary.rs:4236-4250`).
- **Scaffolding.** The tests commit adds only a `Custody::from_launch_terms` stub that refuses
  everything, the `LAUNCH_TERMS_MAX` constant, and test-util stop points in the binary (the crate's
  `test-util` pattern, `http.rs:1172`). So each test reaches its own assertion.

| Test | Expected outcome | Red without the code because |
|---|---|---|
| `a_test_journal_launches_with_its_rails` | empty journal, regtest rail, no limits in the file: `GET journal` answers the full `launch`, `mainnet` false, the rail's `minimum`, `rail`, `token`, and certification's `limits` and `markets` | `rails` is `[]` |
| `the_pilot_file_launches_its_explicit_limits` | the section 5 file with `BTC/bitcoin-testnet4`: `GET journal`'s `limits` and `markets` equal the file's | no `limits` field; no rails |
| `a_seeded_rails_journal_restarts_with_equal_terms` | a seeded format-2 journal; a start with equal terms (keys reordered inside objects, whitespace, defaults omitted vs written explicitly): replays, no record added | the stub refuses the file |
| `a_journal_whose_limits_changed_still_matches_its_launch` | a seeded format-2 journal plus a signed `limits_changed`; the original file: replays | stub |
| `a_recovered_generation_still_matches_its_launch` | a seeded format-2 journal plus a `region_loss_recovery`; the original file: replays | stub |
| `other_terms_on_a_launched_journal_are_refused` | seeded format-2; a file with a second rail, other keys, other limits: each exit 2, journal unchanged | starts and serves |
| `a_format_1_journal_is_not_upgraded_by_the_setting` | seeded format-1; a start with the setting: exit 2; no `format_upgrade` | starts, ignoring it |
| `a_missing_or_changed_file_on_restart_is_refused` | after a launch, the file removed, then replaced by other terms: exit 2 each | starts |
| `every_mainnet_rail_is_refused` | `BTC/bitcoin`, `ETH/ethereum`, `USDT/ethereum` each alone: exit 2 "test journals only" (they pass `Custody::new`, so the setting's own `is_mainnet` check gives it); the lease is never taken | starts |
| `a_mixed_mainnet_and_test_file_is_refused` | each mainnet rail with `BTC/bitcoin-regtest`: exit 2 naming `FBX_LAUNCH_TERMS` with `Custody::new`'s own reason, "mainnet and test rails cannot be mixed" (`custody.rs:441`), which that check gives first | starts |
| `money_rules_on_a_rails_journal_answer_as_on_main` | a rails journal launched by the setting: a faucet claim with empty houses is `faucet_empty`; a signed `seed` is refused with main's reason (`ledgers.rs:1947`); a signed `gain` of USDT is taken, and the next claim is still `faucet_empty` (the BTC house is empty), as on main | no rails journal can be launched |
| `a_funded_claim_on_a_rails_journal_credits_both_assets_as_on_main` | a rails journal launched by the setting, whose BTC and USDT houses were funded by signed `gain`s: a faucet claim credits 0.1 BTC and 10,000 USDT, and takes both from the houses, exactly as on main (`book.rs:1788-1820`); after a restart, replay gives the same user and house balances and the same records | no rails journal can be launched |
| `replay_of_existing_journals_is_unchanged` | the vector journals (`record_lines.json`, `record_lines_format2.json`, `record_lines_mainnet.json`) replay to the same records and state as on main; `python3 -I check/journal_lines.py` prints only `PASS` | green before and after; it is the guard that Z3 changes no replay rule, so it is not a touched test and does not need to be red |
| `invalid_rail_ids_are_refused` | `btc/bitcoin-testnet4`, `BTC/testnet4`, `BTC/bitcoin-testnet3`, unsorted rails, falling keys: exit 2 | starts |
| `the_file_grammar_is_strict` | duplicate key (top level, in `limits`, in a rail), unknown nested field, `limits` without `markets`, an absent `day`, a malformed decimal, trailing input: exit 2 each | starts |
| `the_file_is_read_once_owner_only_and_bounded` | a symlink, mode 0644, a file over 64 KiB, a file that shrinks between the size check and the read (at a stop point); and, at a stop point between open and read, the path replaced: the original descriptor's bytes are used. Each exits 2 except the last | starts |
| `a_fifo_with_no_writer_is_refused_within_its_bound` | `FBX_LAUNCH_TERMS` names a FIFO that nothing writes: the binary exits 2 naming the setting as not a regular file, and the test sees the exit within `fbx_budget::ANSWER_WAIT` (`lib.rs:42`), with the check itself under `LAUNCH_TERMS_READ_BOUND` | a blocking `open` never returns, so the test's wait ends red |
| `a_file_of_another_owner_is_refused` (fbx-api unit) | the descriptor check is a pure function of the open file's metadata and the process's uid; given the metadata of a root-owned file the test can open (`/etc/hostname`, owner 0) and a non-root uid, it refuses naming the owner. A test runner with uid 0 fails the test, never skips it | the stub accepts |
| `a_competing_launch_before_the_lease_is_judged_under_it` | at a stop point after the pre-lease read, a seeded writer launches the empty journal with other terms and releases: the binary exits 2 "differs" and writes nothing | no under-lease check |
| `a_competing_upgrade_before_the_lease_is_judged_under_it` | the same, with a format-1 journal upgraded at the stop point: exit 2 | no under-lease check |
| `launch_terms_use_the_launch_grammar` (fbx-journal unit) | the file form of the vector launch's terms (`crates/fbx-journal/tests/record_lines_format2.json`) decodes to the same `Custody` as that launch record | stub |

| Slice | Builds |
|---|---|
| Z1 | this plan (spec only) |
| Z2 | the failing tests above |
| Z3 | `Custody::from_launch_terms`, the file read, `fbx_io::launch_terms`, the two-step check in `main.rs` (one branch at `main.rs:1259`), `GET journal`'s `limits` and `markets` (1o's answer gains two fields; custody's parser must take them, and section 7's run of its binary proves it), the module doc (`main.rs` lines 14-23) |

## 7. Done when

- Z2 and Z3 are merged, and fbx-exchange CI is green on that tree:
  `cargo test --workspace --locked > test.log 2>&1 && python3 check/test_inventory.py test.log`
  prints `PASS`, with `binary` in the inventory.
- **The full journal answer is checked.** On the pilot host, with the section 5 file,
  `curl --cert … https://<custody listener>/internal/v1/journal` answers:
  - the launch hash of the launch record;
  - `"mainnet": false`;
  - exactly one rail, `{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": null}`;
  - `limits` and `markets` equal to the file.
- **The real custody binary passes and fails as it should.** fbx-custody's start check (3a-3 on
  `feat/3a3-s1-service`, settings table line 60; slice 1's checks, line 662) is run against that
  exchange commit:
  - it passes with `FBX_CUSTODY_RAILS=BTC/bitcoin-regtest` against a regtest-rail journal;
  - it exits 2 naming the rail with `FBX_CUSTODY_RAILS=BTC/bitcoin-testnet4` against the same
    journal.

## 8. Owner questions, with defaults

1. Which two operator keys sign the testnet journal? Recommended default: two fresh OpenSSL
   Ed25519 test keys on your two devices, never the mainnet ones.
2. Keep the old format-1 cert-host journal as it is? Recommended default: yes. The testnet pilot
   launches a new, empty journal.

The faucet and funding questions moved to plan 1za.

## 9. Build notes (2026-11-23, before slice Z2)

What the build found on `origin/main` 6fc0d3cb, and how the slices meet the plan's text:
- **Exit 2.** Today every refused serve start exits 1 (`main.rs:151`, `ExitCode::FAILURE`). An
  `FBX_LAUNCH_TERMS` refusal exits 2, as `check-feed`'s refusals do with a named code
  (`main.rs:127`). Every other refusal keeps exit 1.
- **Seeding.** `binary.rs:4781` no longer seeds with `Writer::start_format_2`; the binary tests
  seed a journal by appending records under a short fixture lease, as
  `exchange_on_fixture` does (`binary.rs`, `exchange_on_fixture`). Z2 splits it so a test can
  append its own `Chain::launch_format_2` or `Chain::launch` records (`exchange_on_records`).
- **The pre-lease read** is `fbx_io::launch_record`, which answers the record at `seq` 1 (none
  for an empty journal); `is_mainnet` is that read and the mainnet test. Under the lease the
  binary reads the same record with `JournalDb::record_at(1)` on the leased connection.
- **Stop points.** With the `test-util` feature only, `FBX_TEST_PAUSE=<point>:<fifo>` makes the
  binary open the FIFO to read at `<point>` and go on when the test closes its end: `pre_lease`
  (after the pre-lease judgement) and `terms_read` (after the descriptor checks, before the
  read). No sleep is added to the binary.
- **The bound.** The open with its checks, and the read with its decoding, each run under
  `LAUNCH_TERMS_READ_BOUND`, so a stop point between them does not count against it.
- **`GET journal`'s `limits` and `markets`** are the generation's custody terms
  (`Ledgers::terms`, `crates/fbx-server/src/ledgers.rs:4242`): the launch's for a journal
  launched at format 2, unchanged by `limits_changed` (which moves `Ledgers::limits`, line 1990)
  and by a recovery (`region_loss_recovery` carries no terms). For a format-1 journal both are
  `null`; for one upgraded by `format_upgrade` they are the upgrade's, as `rails` already is.
- **`replay_of_existing_journals_is_unchanged`** is the existing gate, not a new test:
  `python3 -I check/journal_lines.py` and the fbx-journal and fbx-server vector tests, run before
  and after Z3.
- **The process's uid** comes from `rustix::process::geteuid` (rustix 1.1.6 is already in
  `Cargo.lock`, through tempfile): the workspace forbids `unsafe_code`, so `libc::geteuid` is not
  callable. Search: crates.io "geteuid safe" finds `rustix` and `nix`; rustix is already locked.

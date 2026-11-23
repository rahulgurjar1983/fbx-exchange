# Spec 1z: a test journal launched with rails (plan)

Status: draft plan, 2026-11-23, not yet reviewed. Risk tier A (it sets a journal's custody terms).
Measured on fbx-exchange `origin/main` 8a996579 in this worktree. No cargo was run.

## 1. The blocker, and what already exists

**The blocker.** The binary starts its writer with `Writer::start_stamped`
(`crates/fbx-api/src/main.rs:1259`). That passes `custody: None` (`crates/fbx-server/src/writer.rs:358`),
so an empty journal is launched at format 1 with no rails (`writer.rs:426-429`). `GET journal` then
answers `"rails": []` (`crates/fbx-api/src/internal_protocol.rs:1720-1735`, from
`Writer::custody_rails`, `writer.rs:1352-1357`). The custody service refuses to start when
`FBX_CUSTODY_RAILS` names "a rail the journal does not have" (3a-3 section 3, settings table;
section 6, `GET journal` gives `rails`; section 10, needs 1). So custody slice 2 and every testnet
deposit are blocked.

**What exists already, all on main.** #131 is merged: `git merge-base --is-ancestor 5d3069a0
origin/main` exits 0. Its format-2 terms are on main.

| Part | Where |
|---|---|
| Format-2 launch with custody terms | `Chain::launch_format_2`, called by the writer's start when `custody` is `Some` (`writer.rs:426-434`) |
| A writer start that takes the terms and the server's clock | `Writer::start_format_2_stamped` (`writer.rs:281-305`). No production caller: `git grep -n "start_format_2" -- crates/fbx-api/src` finds none |
| The terms type and its checks: rail ids from 1c's list, minimums, tokens, two rising Ed25519 operator keys, test and mainnet rails never mixed | `fbx_journal::Custody::new` (`crates/fbx-journal/src/custody.rs:400-470`); the list `FORMAT_2_RAILS` (`custody.rs:19-33`); `MAINNET_RAILS` (`custody.rs:13`); `Custody::is_mainnet` |
| The launch body's wire form: `limits`, `markets`, `operators`, `rails` | `Launch2Wire` (`crates/fbx-journal/src/record.rs:310-319`); `Custody::from_wire` (`custody.rs:555-577`, crate-private) |
| Certification limits, the default when none are given | `Limits::certification` (`custody.rs:227`); `Custody::new` uses it (`custody.rs:498`) |
| Replay and restart of a format-2 launch: the custody state starts from the launch's terms | `crates/fbx-server/src/replay.rs:58-92` |
| The mainnet test the binary already makes from the launch record | `fbx_io::is_mainnet` (`crates/fbx-io/src/db.rs:1228-1258`); `check_backup_position` (`crates/fbx-api/src/http.rs:1635-1643`) |
| 1c's rule for test rails: ids, `"10000"` for a BTC rail, `token` `null` | `specs/001c-record-format-2.md` line 30 |

So the change is small: a setting that hands `Custody` terms to `start_format_2_stamped`, and the
refusals around it.

**Build or reuse.** Reuse. The grammar, the decoder, the checks and the launch path are the
journal's own (rows above). An outside tool cannot define this journal's launch record, so there is
nothing to buy. No new format and no new record kind.

## 2. The setting

`FBX_LAUNCH_TERMS`: a path to a JSON file holding exactly the format-2 launch body's custody
fields, in the launch record's own wire form (`record.rs:310-319`):

```json
{"operators": ["<64 hex>", "<64 hex>"],
 "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": null}]}
```

- `limits` and `markets` may be added as a pair, in the launch's wire form. Without them the terms
  carry `Limits::certification()`.
- The file is decoded by a new public `fbx_journal::Custody::from_launch_terms(&[u8])`. It is a thin
  wrapper over the existing `from_wire`, with `deny_unknown_fields`, so it has one grammar with
  replay.
- The pilot uses `BTC/bitcoin-testnet4`. Custody's CI uses `BTC/bitcoin-regtest`.

**When it applies.** Before the writer starts, the binary reads the launch record. This is a new
`fbx_io::launch_terms`, a read-only one-statement read beside `is_mainnet` (`db.rs:1238`), which
returns nothing for an empty journal and the launch's terms otherwise.

| Journal | `FBX_LAUNCH_TERMS` unset | `FBX_LAUNCH_TERMS` set |
|---|---|---|
| empty | as today: format-1 launch, no rails | `start_format_2_stamped` with the terms: a format-2 launch with those rails |
| launched at format 2 with equal terms | replays as today | replays; the terms are not written again (`writer.rs:450-459` only upgrades a format-1 chain) |
| launched at format 2 with other terms | replays as today | refused, exit 2: "FBX_LAUNCH_TERMS differs from the journal's launch" |
| launched at format 1 | as today | refused, exit 2: "FBX_LAUNCH_TERMS needs an empty journal". It never writes a `format_upgrade`, which `start_format_2` would do (`writer.rs:450-458`) |

**Refusals, all before the lease is taken, exit 2 naming the setting:**
- the file is unreadable, or readable by others (as the listener key files are);
- a field is unknown, malformed, or breaks `Custody::new` (a rail outside 1c's list, a wrong
  minimum, keys that are not two rising canonical points);
- **a mainnet rail** (`Custody::is_mainnet`): "FBX_LAUNCH_TERMS launches test journals only". A
  mainnet journal's launch stays the ceremony's (spec 1p 9f and 9g). This plan adds no mainnet
  path.

**What this does not weaken.** A mainnet journal keeps every rule:
- `check_backup_position` still demands a verifier (`http.rs:1635-1643`);
- authorization, the house-address gate, fencing and the flags still run only on
  `is_mainnet` terms (1c lines 177-187; `ledgers.rs:2910`).

The setting cannot make a mainnet journal, and it cannot change the terms of an existing one.

## 3. Slices, tests first

Each slice is its own PR: plan, then failing tests, then code. The tests live in
`crates/fbx-api/tests/binary.rs`, which spawns the real binary (`exchange_with`, as
`bad_backup_settings_are_refused_before_the_lease` does, `binary.rs:1021-1045`), plus one unit test
in fbx-journal. The tests commit adds only a `Custody::from_launch_terms` stub that refuses
everything, so each test reaches its own assertion.

| Test | Expected outcome | Red without the code because |
|---|---|---|
| `a_test_journal_launches_with_its_rails` | empty journal, the setting with `BTC/bitcoin-regtest`: `GET journal` answers that rail, `mainnet` false, and the launch record's `rails` and `operators` equal the file's | the binary ignores the setting: `rails` is `[]` |
| `a_rails_journal_restarts_with_the_same_terms` | stop, start again with the same setting, and also with it unset: both replay, `GET journal` keeps the rail, no record is added | the first start launched no rails |
| `other_terms_on_a_launched_journal_are_refused` | restart with a second rail added: exit 2 naming `FBX_LAUNCH_TERMS`; journal unchanged | starts and serves |
| `a_format_1_journal_is_not_upgraded_by_the_setting` | a format-1 journal, then a start with the setting: exit 2; no `format_upgrade` | starts, ignoring it |
| `a_mainnet_rail_is_refused` | `BTC/bitcoin` in the file: exit 2 "test journals only"; the lease was never taken | starts with no rails |
| `bad_launch_terms_are_refused_before_the_lease` | unreadable, readable by others, unknown field, wrong minimum, one key, falling keys: each exit 2 naming the setting | starts |
| `launch_terms_use_the_launch_grammar` (fbx-journal unit) | the file form of the launch vector's terms (`crates/fbx-journal/tests/record_lines_format2.json`) decodes to the same `Custody` as that launch record | the stub refuses |
| `a_custody_service_finds_its_rail` (custody repo, slice 2) | fbx-custody's start check passes against this binary | rails `[]` (blocked today) |

| Slice | Builds |
|---|---|
| Z1 | this plan |
| Z2 | the failing tests above (the last row lives in fbx-custody) |
| Z3 | `Custody::from_launch_terms`, `fbx_io::launch_terms`, the setting in `main.rs` (one branch at `main.rs:1259`), and its line in `main.rs`'s module doc (lines 14-23) |

## 4. Done when

- Z2 and Z3 are merged, and fbx-exchange CI is green on that tree:
  `cargo test --workspace --locked > test.log 2>&1 && python3 check/test_inventory.py test.log`
  prints `PASS`, with `binary` in the inventory.
- On the pilot host, with `FBX_LAUNCH_TERMS` naming `BTC/bitcoin-testnet4`,
  `curl --cert … https://<custody listener>/internal/v1/journal` answers that rail.
- fbx-custody's start check passes against that commit.

## 5. Owner questions, with defaults

1. Which two operator keys sign the testnet journal? Recommended default: two fresh test keys on
   your two devices, never the mainnet ones (spec 1p's key files).
2. Launch the testnet journal with the pilot caps (1c's `net` of 50,000,000 micro-USDT), or with
   certification limits? Recommended default: the pilot caps, written into the file's `limits`, so
   the rehearsal runs the same numbers as mainnet.
3. Keep the old format-1 cert-host journal as it is, rather than upgrading it? Recommended default:
   yes. The testnet pilot launches a new, empty journal.

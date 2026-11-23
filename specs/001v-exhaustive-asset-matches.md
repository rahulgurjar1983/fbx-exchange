# Spec 1v: exhaustive `Asset` matches, then the wildcard lint

Status: draft, revised after review round 4, the last. This plan defines the design review's "Changes
before the pilot" 9 and settles its bug candidate 6 (#157). It changes no market rule, no record
on the wire, no record kind and no snapshot byte. Every line cited was read at 72ed8ff1 (main).
Commands run from the repo root unless they name another folder. `$E` is
`~/claude/fbx-next/design-review-2026-11-18`, where the evidence files live.

## Why

`Asset` has four variants: `Usdt`, `Btc`, `Eth` and `Trx` (`crates/fbx-journal/src/kinds.rs:14-23`).
The engine holds only two: `credit_btc`, `take_btc`, `credit_usdt` and `take_usdt`
(`crates/fbx-core/src/engine.rs:558`, `:581`, `:596`, `:622`). `book.rs` turns one into the other
with `match asset { Asset::Btc => .._btc(..), _ => .._usdt(..) }`. So an ETH or TRX amount that
got there would be booked as USDT with no compile error.

- `grep -cE '^\s*_ => .*usdt' crates/fbx-server/src/book.rs` prints 11 (the review's count).
- `grep -cE 'engine\.(credit|take)_(btc|usdt)\(' crates/fbx-server/src/book.rs` prints 20: ten
  two-way matches, two calls each.
- The review counted 155 `_ =>` arms in the production code of fbx-core, fbx-journal and
  fbx-server (4, 53, 98). At 72ed8ff1, `python3 -I $E/spec1v-catchall.py fbx-core fbx-journal
  fbx-server` gives the same counts. It copies the rule of the review's own script,
  `$E/scripts/verify.py`: `(?m)^\s*_ =>` over `crates/<crate>/src`, with test modules cut.

The review left one question open: can an ETH or TRX amount reach these arms? No money arm can
be reached from a request, a replay or a restore of any journal this writer writes. One arm that
only reads a value can be reached, and that value is thrown away.

## Inventory

### How it was listed

1. Clippy, for each `match` on an enum: spike run 1 below. It lists 10 arms on `Asset`, all in
   `book.rs`.
2. Clippy does not lint a `match` on `Option` or `Result`, a guarded `_`, a tuple, a string, or
   an `if`/`else` (`clippy_lints/src/matches/match_wild_enum.rs`: `!matches!(..,
   Some(sym::Option | sym::Result))`, `PatKind::Wild if arm.guard.is_none()`). For those:

   ```
   python3 -I $E/spec1v-assets.py 'Asset::Btc'      # 62 lines
   python3 -I $E/spec1v-assets.py 'Asset::Usdt'     # Usdt lines with no Btc on them
   python3 -I $E/spec1v-assets.py '"(BTC|USDT|ETH|TRX)"\s*(\|.*)?=>|== "(BTC|USDT)"|"BTC" \|'
   ```

   `spec1v-assets.py` prints each production line (test modules cut, as `verify.py` does) in the
   `src` of fbx-core, fbx-journal, fbx-server and fbx-api that matches the pattern. Each hit was
   read by hand. Review round 1 found the shapes these scans miss: an index by asset
   (`Holding::side`), a tuple holding an `Asset`, and network strings. They are in the tables
   below.
3. `grep -rn 'enum Rail\|enum Coin\|enum Chain\|enum Network\|enum Token\|enum Currency'
   crates` finds only `RailFlag` (`ledgers.rs:18`), which names no asset. The two enums that
   stand for a user asset are `fbx_core::engine::Held` (`Btc`, `Usdt`; `engine.rs:213`) and
   `encoding3::HeldAsset` (`Btc`, `Usdt`; `encoding3.rs:163-166`). Both have two variants and
   no catch-all.

### The eleven arms that book a third asset as USDT (all in `crates/fbx-server/src/book.rs`)

"Request" covers the writer's API and the HTTP routes. "Replay" covers `replay.rs`, which applies
each record through the same `Book` methods (`replay.rs:284-290`, `:296`). "Restore" covers an
encoding-4 snapshot (`restore4.rs`).

**How a restore is held to the journal.** `restore` builds scratch ledgers from the journal's
records, then calls `ledgers.fill_from(scratch)` (`restore4.rs:116-118`). `fill_from`
(`ledgers/history.rs:337-383`) compares the snapshot's `addresses`, `dispositions` and
`withdrawals` with the scratch ones (`history_parts`, `:386-406`). It refuses any difference
("its custody {name} differ from what the journal's records give"), and then keeps the journal's.
Every record is line-checked as it is read. `db.kind_page` calls `Record::parse_line`
(`fbx-io/src/db.rs:862`), which re-encodes through `to_line` (`fbx-journal/src/record.rs:1014`).
`to_line` runs `check_custody` (`:806`), and that runs `check_fields`
(`custody_kinds.rs:1024`). `check_fields` refuses a gas-rail `deposit_address` (`:1093-1095`)
and a gas-rail `withdrawal_requested` (`:1141-1145`), through `check_user_asset` (`:1505-1511`).
Encoding 4 also keys `held` by user asset (`encoding4.rs:1718`) and requires it to equal the open
withdrawals' sum (`:2636-2654`).

| # | Arm | Where the asset comes from | Third asset reaches it? | Why |
| --- | --- | --- | --- | --- |
| 1 | `:647` deposit credit, `credit_usdt` | `Kind::Credited(user, asset)`. The writer makes it at `ledgers.rs:3977`, for an address `bound` to the account on the rail. Restore's scratch also makes one from every `deposit_credited` record (`history.rs:24-26`) | No | A gas rail takes no deposit address: the writer refuses it (`writer.rs:1238-1242`, `ledgers.rs:3835-3839`), and so does the line check (`custody_kinds.rs:1093-1095`). So no journal binds one, and `fill_from` refuses a snapshot that does |
| 2 | `:984` repay, `take_usdt` | the loop `for asset in [Asset::Btc, Asset::Usdt]` (`:977`) | No | The literal list |
| 3 | `:1086-1089` `available` for a withdrawal, `usdt_available` (a `match` on `Option<Asset>`, so clippy misses it) | `rail_asset(rail)` of the request | **Yes**, on a test journal. A request on `ETH/ethereum-sepolia` or `TRX/tron-nile` reads `usdt_available` | Harmless. `request_check` refuses the request (`ledgers.rs:2384-2388`, "a gas asset is never withdrawn by an account") before `available` is used (`:2398`), and nothing has been written yet. On a mainnet journal, `active_wallet` (`book.rs:1079-1083`) refuses first, because owner wallets exist only on user rails (`ledgers.rs:1306`). Over HTTP, `http.rs:5710` refuses first |
| 4 | `:1113` withdrawal hold, `take_usdt` | `request_check`'s answer | No | `let Some(asset @ (Asset::Btc \| Asset::Usdt)) = .. else` (`ledgers.rs:2384`) |
| 5 | `:1333` paid twice, `take_usdt` | `Settles.asset`, the withdrawal's asset (`ledgers.rs:309-315`) | No | A withdrawal exists only after row 4's check, or after replay's line check (`custody_kinds.rs:1141-1145`). `fill_from` refuses a snapshot with any other withdrawal |
| 6 | `:1439` reversal of paid twice, `credit_usdt` | `Settles.asset` | No | As row 5 |
| 7 | `:1480` failure, `credit_usdt` | `Settles.asset` | No | As row 5 |
| 8 | `:1516` reversal of a failure, `take_usdt` | `Settles.asset` | No | As row 5 |
| 9 | `:1551` cancel, `credit_usdt` | `cancel_check`, the withdrawal's asset (`ledgers.rs:2509`) | No | As row 5 |
| 10 | `:1600` credit out of suspense, `credit_usdt` | `credit_out_check` | No | `ledgers.rs:2213-2217`, "a gas asset's entry is never credited to an account" |
| 11 | `:1655` removal of a credit, `take_usdt` | `Kind::Credited` (row 1) or a suspense entry credited out (row 10) | No, from any journal this writer writes | As rows 1 and 10. One gap is left: the line check of `deposit_credited` checks only `occurrence` (`custody_kinds.rs:1128-1131`). So a journal holding a gas-rail `deposit_credited`, which no writer writes, would parse, and restore's scratch would book it (`history.rs:24-26`). After slice 1, removing it stops the writer instead of taking USDT. Narrowing the grammar is fbx-exchange #175 (Out of scope) |

**Answer to the review's "Unchecked" note.** No ETH or TRX amount reaches a money arm (rows 1,
2 and 4 to 11) from a request, a replay or a restore. Row 3 is reached on a test journal, and the
value it reads is thrown away before anything is written.

### Other asset shapes clippy does not see

| Where | Shape | A third asset | In this plan |
| --- | --- | --- | --- |
| `book.rs:2296-2301` `Holding::side(i)` | `if i == 0 { btc } else { usdt }`, an index by asset. `holds()` and `debts()` (`:958-969`) return `[u128; 2]` on the same index | Unreachable: every caller takes `i` from `[Asset::Btc, Asset::Usdt].into_iter().enumerate()` (`:1012`) | Slice 1: `side` takes an `Asset` and matches it in full, and also returns that asset's `held` entry, so `old.held[i]` and `new.held[i]` (`:1015`) go too; `Eth \| Trx` is the unexpected error |
| `ledgers.rs:2066-2070` | `if asset == Asset::Usdt { fees } else { 0 }` | The engine's fee account is micro-USDT only (`ledgers.rs:1829`), so 0 is right for BTC, ETH and TRX | Kept |
| `custody_kinds.rs:1393` | lot check `if self.asset == Asset::Btc` | Only BTC is held in lots | Kept |
| `custody.rs:323-327` | `match (asset, day) { (Btc \| Usdt, Some(d)) => .., (Eth \| Trx, None) => true, _ => false }` | Refused (`false`) | Kept |
| `custody_kinds.rs:1402-1408`, `kinds.rs:264-267` | `matches!(.., Btc \| Usdt)` and `Eth \| Trx` guards | Refused: "a user balance of a gas asset", "a format-1 balance of a gas asset" | Kept |
| `writer.rs:1238`, `ledgers.rs:1306`, `:2213`, `:2384`, `:3835` | `matches!(.., Some(Asset::Btc \| Asset::Usdt))` gates | Refused (rows 1, 3, 4, 10) | Kept |
| `encoding4.rs:2036-2042` (`fee_coin`), `:2044-2050` (`minimum`), `:2052-2058` (`hard_maximum`), `:2157-2161`, `:3214-3221` (`users`), `:3299-3303`, `:3383-3387`; `custody.rs:453-457` | string `match`/`if` on `"BTC"`/`"USDT"` with `_` | Right for every rail in `FORMAT_2_RAILS` (`custody.rs:19-33`). `minimum`'s 0 is the spec's ETH and TRX minimum. `users`' 0 holds because users hold no gas asset. `:3383` sits inside `if USER_ASSETS.contains(..)` (`:3364`). `:2157`'s debt keys are user assets (`:1721`) | Out of scope |
| `ledgers.rs:241`, `:258`, `:1501`, `:2714`; `encoding4.rs:2453`, `:2539`, `:2597`, `:3122` | `network(..) == "bitcoin"`, else the Ethereum path | Mainnet pilot paths, and the mainnet rails are bitcoin and ethereum only (`custody.rs:13`). Encoding 4's `fee_coin` takes `_ => "TRX"`, while the writer's (`ledgers.rs:629-635`) refuses an unknown network | Out of scope |
| `fbx-api/src/http.rs:4151`, `:5720` | `if asset == "BTC" { 8 } else { 6 }` | Withdrawals are BTC or USDT (row 4); `:5720` runs after the gate at `:5710` | Kept |
| `fbx-api/src/http.rs:3576-3580`, `:4214` | `match` on `Asset` | Already exhaustive | Kept |

fbx-api has no wildcard arm on `Asset` (spike run 3). That run was at 3906abd9, where
`fbx-api/src` is main's plus slice 4 of plan 1t (#172). It is re-run on main once #172 merges.

## Spike 1: what the lint finds

Run in `~/claude/fbx-1s-2` at 3906abd9, toolchain 1.96.0, on 2026-11-19 at 21:54Z (box clock). The
`src` of fbx-core, fbx-journal and fbx-server there is the same as main's: `git diff --stat
72ed8ff1 HEAD -- crates/fbx-core crates/fbx-journal crates/fbx-server/src` prints nothing. So the
`src` lines below are main's. The `tests/writer.rs` lines of run 4 are at 3906abd9. The full output
and the per-site list are in `$E/spec1v-spike-wildcard.txt`, split by
`$E/spec1v-parse-wildcard.py`, which names each arm's enum from clippy's `help: try:` text.

| Run | Command | Exit | Found |
| --- | --- | --- | --- |
| 1 | `cargo +1.96.0 clippy -p fbx-core -p fbx-journal -p fbx-server --lib --bins --locked -j 2 -- -W clippy::wildcard_enum_match_arm 2>&1` | 0 | fbx-core 0, fbx-journal 31, fbx-server 69; fbx-io 1 (`error.rs:172`), linted as a member of the workspace that fbx-server depends on |
| 2 | run 1 with `-W clippy::match_wildcard_for_single_variants` | 0 | 0 warnings. The lint is in `pedantic` (clippy `matches/mod.rs`), which `Cargo.toml:32` already denies |
| 3 | `cargo +1.96.0 clippy -p fbx-api --lib --bins --locked -j 2 -- -W clippy::wildcard_enum_match_arm` | 0 | fbx-api lib 10 (`Value` 7, `Command`, `Refusal`, `Request`), bin 0, none on `Asset` |
| 4 | run 1 with `--all-targets` in place of `--lib --bins` | 0 | 129 distinct sites: run 1's 101, plus 4 in fbx-server's unit-test modules (`encoding4/tests.rs:1042` on `Asset`, and `ledgers.rs:7021`, `:7578`, `:7597` on `CustodyEvent`, each `_ => panic!(..)`), plus 24 under `tests/` (fbx-core 6, fbx-journal 5, fbx-server `tests/writer.rs` 13) |

Run 1 by enum:

| Crate | Enum | Arms | Variants clippy would list |
| --- | --- | --- | --- |
| fbx-journal | `Body` | 14 | 10 to 27 each |
| fbx-journal | `CustodyEvent` | 11 | 11 to 27 each |
| fbx-journal | `serde_json::Value` | 4 | 4 to 5 |
| fbx-journal | `PilotKind`, `IpAddr` | 1 each | 8, 2 |
| fbx-server | `encoding4::Value` (`encoding4.rs` 14, `state4.rs:94` 1) | 15 | 4 to 7 |
| fbx-server | `CustodyEvent` | 13 | 12 to 27 |
| fbx-server | `Asset` | 10 | 3 each (`Usdt`, `Eth`, `Trx`): rows 1, 2 and 4 to 11 above |
| fbx-server | `Body` | 10 | 16 to 27 |
| fbx-server | `ledgers::Kind` (`ledgers.rs:2174`, `:3704`, `:4130`, `state4.rs:815`, `:1608`) | 5 | 3 to 5 |
| fbx-server | `error::Kind` (`error.rs:83`, `:94`, `:114`, `:149`, `:159`) | 5 | 10 |
| fbx-server | `PilotEvent` | 5 | 3 to 4 |
| fbx-server | `Reply` | 3 | 4 to 6 |
| fbx-server | `RecordedOutcome`, `Request`, `ledgers::State` | 1 each | 2, 5, 3 |

**The review's 155 against the lint's 100.** The lint finds 100 arms in the three crates' library
code: 0 + 31 + 69, with fbx-io left out. Nine of them bind a name instead of `_` (`other =>`,
`kind =>`, `ref other =>`: `custody_kinds.rs:600`, `:1726`, `:2127`; `error.rs:83`, `:94`;
`book.rs:1755`, `:1864`, `:1899`; `encoding4.rs:1043`). A text scan for `_ =>` cannot see
those. So the lint covers 91 of the 155 `_ =>` arms. The other 64 match on things that are not
enums, or that clippy skips: integers, strings, tuples, `Option` (`book.rs:1086-1089`, row 3),
or a guarded `_`. fbx-core's 4 are of that kind (`engine.rs:686`, `:734`, `:1109`, `price.rs:161`).

Sum of the variants clippy would list, over run 1's 100 arms: 1,346 (the second column of the
evidence file's site list). Of that, 1,085 are on the 48 record-kind arms (`Body`,
`CustodyEvent`), 30 on the 10 `Asset` arms, and 231 on the other 42.

## Spike 2: an `#[expect]` per `match`, measured, and why this plan does not rely on it

Rounds 1 and 2 measured where an `#[expect(clippy::wildcard_enum_match_arm, reason = "..")]`
must sit (`$E/spec1v-spike-expect.txt` and `$E/spec1v-spike-r2.txt`, with their scripts and raw
output). On the `match` itself it works: as a statement, a block's tail, a `let` or a call
argument. On an arm it does nothing. On a match arm's body it is E0658, until the `match` is
wrapped in `{ .. }`. On a `fn` it hides every other `match` in the body. A wildcard `match` nested
inside an expected `match` is always hidden, and its control shows the nested arm when nothing
covers it.

So any kept `#[expect]` needs a second check that its span holds no other `match`. Review round
3 showed that such a check is easy to fool: rustfmt wraps a long attribute, and there are
`#[allow]`s, inner attributes, and attributes on items. **This plan keeps no `#[expect]` of this
lint.** Every flagged arm is listed in full, and then a plain text scan is enough (Design, Part B).

## Spike 3: a production-only deny

Run in `~/claude/fbx-1v` at 2675a9d9 (main's code), with its own `target/`, on 2026-11-19 at
about 23:45Z, by `$E/spec1v-r3-deny.sh`. Output is in `$E/spec1v-r3-deny.txt`, with the raw runs
in `spec1v-r3-deny-runs/`. The line goes into `crates/fbx-server/src/lib.rs` after line 2, and the
command is `cargo +1.96.0 clippy -p fbx-server <flags> --locked -j 2 --message-format=short -- -D
warnings`.

| Line 3 of `lib.rs` | Flags | Exit | Wildcard errors | The four test arms |
| --- | --- | --- | --- | --- |
| `#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm))]` | `--all-targets` | 101 | 69, all in the `lib` unit | none |
| the same | `--lib --bins` | 101 | 69 | none |
| the same | `--all-targets --keep-going` | 101 | 69 | none |
| `#![deny(clippy::wildcard_enum_match_arm)]` | `--all-targets` (and with `--keep-going`) | 101 | 73: 69 in `lib`, and in `lib test` the 69 again plus 4 | all four flagged: `encoding4/tests.rs:1042`, `ledgers.rs:7021`, `:7578`, `:7597` |

The test unit really is checked under the `cfg_attr` form. The same run with
`--message-format=json` emits a `compiler-artifact` for `fbx_server` `lib` with `profile.test`
true, and no error at the four test arms.

**The repo's existing pattern.** No crate uses `cfg_attr` for a lint (`grep -rn cfg_attr
crates/*/src` prints nothing), and none excepts its test code from
`#![deny(clippy::arithmetic_side_effects)]`. Unit-test modules simply obey that deny. Followed
here, it would put four test arms under this lint, and slices 4 and 6 would have to edit those
existing tests. So this plan uses the measured `cfg_attr` form instead. The limit is stated: test
oracles, in `src` test modules and under `tests/`, are not under this lint.

## Existing tools considered

| Tool | What it does | Used |
| --- | --- | --- |
| clippy `wildcard_enum_match_arm` (`restriction`), clippy.rust-lang.org/rust-1.96.0/index.html#wildcard_enum_match_arm | lints a `_` arm that stands for two or more variants. Why: "New enum variants added by library updates can be missed" | Yes |
| clippy `match_wildcard_for_single_variants` (`pedantic`) | lints a `_` arm that stands for one variant | Already on: `pedantic = deny` (`Cargo.toml:32`); run 2 finds 0 |
| clippy `wildcard_in_or_patterns` (`complexity`) | a `_` inside an or-pattern | Already on: `complexity = deny` (`Cargo.toml:30`) |
| rustc `non_exhaustive_omitted_patterns`, doc.rust-lang.org/unstable-book/language-features/non-exhaustive-omitted-patterns-lint.html | unstable (feature `non_exhaustive_omitted_patterns_lint`, issue #89554); only for `#[non_exhaustive]` types | No: the toolchain is stable 1.96.0 (`rust-toolchain.toml`), and these enums are ours and exhaustive |
| rustc exhaustiveness (E0004) | a `match` with no catch-all fails to build when a variant is added | Yes: that is what listing buys |
| clippy `allow_attributes` (`restriction`) | lints an outer `#[allow]` | Not as this plan's check: it lets `#[expect]` through by design. The workspace denies it since plan 1t slice 4 (`Cargo.toml:37`), which is why the probe uses `#[expect(dead_code, ..)]`. The scan covers the wildcard lint by name, in any attribute |
| A `UserAsset` type with `TryFrom<Asset>` | no tool; the type would carry the "user asset" rule | Not now (Open question 1) |

Nothing written by hand checks the arms: clippy and rustc do. There are two text scans. Row A4's
test catches row 3's `Option` shape, which clippy cannot see. The scan in `lints_deny.py` (Part B)
checks that nothing silences the lint or hides an arm from it, and it needs no parser: this plan
keeps no `#[expect]` or `#[allow]` of the lint, so every mention of its name but the deny line is
a fault.

**What clippy does not lint, and how the scan closes each.** In clippy 1.96.0's
`clippy_lints/src/matches/mod.rs` `check_expr`, `match_wild_enum::check` runs only under
`if !from_expansion && !contains_cfg_arm(cx, expr, ex, arms)`. That gives four gaps, and the scan
closes each by refusing the shape:

| Clippy skips | Example | Scan rule |
| --- | --- | --- |
| a `match` with a `#[cfg]` on any arm, whatever the predicate | `#[cfg(all())] Body::Custody(e) => ..` | 5: no `#[cfg(` but `#[cfg(test)]` directly above a `mod` line |
| a `match` written inside a macro | a `match` in a local `macro_rules!` | 6: no `macro_rules!` outside a named allow-list, today one entry: `newtype!` in `fbx-core/src/types.rs`, which holds no `match`. Adding an entry is a change to the check file, so it is reviewed. Change 8's plan (one table of record kinds) must not hide a `match` in a macro |
| code that is not compiled in the checked build | `#[cfg(feature = ..)]`, `#[cfg(not(debug_assertions))]`, a `#[path]` module, an `include!` | 5, and 7: no `#[path` and no `include!(` |
| a target the `--lib` run does not build | an auto-discovered `src/main.rs` or `src/bin/`, or a `build.rs` (fbx-api's `src/main.rs` shows that a bin needs no `[[bin]]`) | 8: none of these in the three crates |

On main, `grep -rnE 'clippy\s*::\s*restriction|cfg_attr|macro_rules|#\[path|include!\('` over the
three crates' `src` prints only `fbx-core/src/types.rs:1`. No `#[cfg(` appears but `#[cfg(test)]`
above a `mod`, and there is no `build.rs`, `src/main.rs` or `src/bin/` (measured by the scan's
main run, below).

### How this repo turns a lint on

- Workspace levels sit in `Cargo.toml:11-60`. Every member sets `[lints] workspace = true`, which
  `check/lints_deny.py` enforces (`:37-38`), so a member adds no lint of its own there. A deny in
  `[workspace.lints.clippy]` would hit fbx-api (10 arms), fbx-io (1) and every test target (24),
  not the three crates alone.
- One restriction lint is already on per crate, as an attribute:
  `#![deny(clippy::arithmetic_side_effects)]` at line 2 of each `lib.rs`
  (`grep -rn '#!\[deny' crates/*/src | wc -l` prints 7). This plan adds its own line on line 3,
  in the `cfg_attr(not(test), ..)` form that spike 3 measured. None of the three crates has a bin
  or a build script today, and scan rule 8 keeps it so.

## Design

### Part A: `Asset` matches become exhaustive (slice 1)

Two free functions in `book.rs`, each with one exhaustive `match`. They take the engine, not
`&mut self`, because `repay` holds `self.ledgers` borrowed across its loop (`book.rs:974-994`):

- `credit_user(engine: &mut Engine, account, asset, amount, what: &str) -> Result<(), WriterError>`.
  `Btc` calls `credit_btc`, and `Usdt` calls `credit_usdt`. An engine refusal maps to
  `WriterError::unexpected(format!("{what} the engine refused: {r:?}"))`, where each site passes
  its own `what` (the table below). `Eth | Trx` gives
  `WriterError::unexpected(format!("{what}: a gas asset in a user's balance"))` and calls nothing.
- `take_user(engine: &mut Engine, ..) -> Result<u128, WriterError>`: the same, over `take_btc` and
  `take_usdt`.

| Row | Now |
| --- | --- |
| 1, 2, 4 to 11 | one call, such as `credit_user(&mut self.engine, user, asset, amount, "a deposit credit")?`, with one `what` per site: "a deposit credit" (row 1), "a repayment" (2), "a withdrawal hold" (4), "a paid-twice" (5), "a paid-twice reversal" (6), "a failure's released hold" (7), "a failure reversal's hold" (8), "a cancel's release" (9), "a credit out" (10), "a removal" (11). Today "a credit" serves rows 1 and 10, and "a hold" rows 4 and 8 (`book.rs:649`, `:1602`, `:1115`, `:1518`). No test asserts the old text: `grep -rn 'the engine refused' crates/fbx-server/tests` prints nothing. A third asset: the unexpected error above. The engine moves nothing, so the writer stops instead of booking USDT |
| 3 | `_ if !known => 0, Some(Asset::Btc) => btc_available, Some(Asset::Usdt) => usdt_available, Some(Asset::Eth \| Asset::Trx) \| None => 0`. A third asset: 0, then the same refusal as today from `request_check` (`ledgers.rs:2384`). Nothing changes: A4 checks its text, and no behaviour test touches it |
| `Holding::side` | `side(&self, asset: Asset) -> Result<(i128, u128, u128), WriterError>`: `Btc` and `Usdt` give today's pair plus that asset's `held` entry, and `Eth \| Trx` give the unexpected error. Its caller (`:1012-1015`) passes the asset and stops indexing `held` itself. `holds`, `debts` and the `[u128; 2]` fields stay; only `side`'s own `match` picks index 0 or 1 |

`unexpected`, not `refused`: at each of these sites the records are already pushed into the
`Tx`, and every site maps an engine refusal to `unexpected` today. The gates make the arm
unreachable, so reaching it means a broken rule, and the writer should stop.

**BTC and USDT bytes do not change.** The `Btc` and `Usdt` arms make the same engine calls with
the same arguments in the same order. Only the `_` arm's target changes. The existing suites read
fixed bytes: the record-line vectors (`crates/fbx-journal/tests/record_lines*.json`), the
encoding-3 and -4 vectors (`check/snapshot_encoding_*.hex`, read by
`crates/fbx-server/src/snapshot.rs`, `encoding4/tests.rs` and `tests/writer.rs`), and the replay
and restore tests in `tests/writer.rs`. Each slice must keep them green, and `git diff --stat
origin/main -- 'crates/*/tests' crates/fbx-server/src/encoding4/tests.rs check/journal_lines.py
'check/snapshot_encoding_*'` must print nothing. Slice 1's tests go in the new
`crates/fbx-server/src/book/tests.rs`, which the guard does not cover. No slice changes an
existing test: the lint is off for test code (Part B), so no test arm needs an edit.


### Part B: the lint on (slices 2 to 6)

**Every flagged arm is listed in full**, so a new variant fails the build (E0004). That covers all
90 library arms left after slice 1 in the three crates (100 in run 1, less the 10 `Asset` arms
slice 1 removes). Clippy's text for them names 1,316 variants (1,346 less those 30), and 1,311 are
listed: rustc reports 5 of them unreachable (decision 1, below). It includes the 12 arms that round 2
kept because they refuse. They add 294 variants (`record.rs:578`, 17; `custody_kinds.rs:758`,
`:794`, `:1913`, 70; `book.rs:375`, `:406`, 53; `ledgers.rs:1793`, `:2790`, 51; `history.rs:207`,
26; `restore4.rs:86`, `:231`, `:331`, 77; summed from the site list). No `#[expect]` or `#[allow]`
of this lint is added anywhere, and no helper needs lifting out of `ledgers.rs:2784`: its nested
`PilotEvent` match is simply listed.

**The listings as compiled.** Slice 2's first try, built from clippy's text alone, failed the
workspace clippy gate. So every listing of slices 2 to 6 was then compiled once, on slice 1's tree
(`$E/spec1v-spike-b-all.txt`, with its raw runs in `spec1v-spike-b-runs/`). With the five decisions
below, `cargo +1.96.0 clippy --workspace --all-targets --locked -j 2 -- -D warnings` exits 0 on it.

1. **A variant rustc reports unreachable is left out of the list.** Earlier unguarded arms already
   match all its values, so `unreachable_patterns` (denied by `-D warnings`) refuses it. A new
   variant still fails the build at the list (E0004). Five on main: `record.rs:578`
   `Self::Launch { .. }` (the `custody: None` and `Some` arms above); `custody_kinds.rs:729`
   `Self::CustodyCursor { .. }` (the arm at `:709` binds every field); `book.rs:408` and
   `ledgers.rs:1681` `PilotEvent::Kind(_)` (the `PilotKind` arms above); `encoding4.rs:250`
   `Value::Bool(_)` (the `Bool(true)` and `Bool(false)` arms above).
2. **A function the list pushes past clippy's 100 lines** gets `#[expect(clippy::too_many_lines,
   reason = "the match lists every variant")]`, as `fbx-api/src/http.rs:2649` already does. Splitting
   the function was rejected: it moves record and money code for a line count, in a bigger and
   riskier diff. Raising the threshold in clippy's config was rejected because it is global. An
   `expect` fails the build once the function is short again, so it cannot go stale. This is an
   `expect` of `too_many_lines`, not of the wildcard lint, so the scan does not object to it. Seven on
   main, lines before and after: `kinds.rs:191` `check_kinds`, 93 to 119; `kinds.rs:348`
   `to_value`, 97 to 106; `record.rs:493` `to_value_without_book`, 86 to 104; `book.rs:352`
   `pilot_inventory`, 95 to 153; `ledgers/history.rs:126` `book_history`, 56 to 105; `replay.rs:602`
   `again`, 92 to 107; `replay.rs:747` `request_of`, 93 to 115.
3. **A catch-all that binds a name is written `name @ (A | B ..)`.** Clippy's own text,
   `other @ A | other @ B ..`, fails `clippy::unnested_or_patterns` (in `pedantic`, denied), and this
   nested form is the one that lint asks for. It matches the same values, and the body is unchanged.
   Rejected: an `#[expect]` at each of the nine matches, for a form the lint already says how to
   write; and dropping the name, which changes the bodies.
4. **`ref` goes.** At `book.rs`'s three `ref other` arms clippy's text binds `other` without `ref`.
   It compiles, and the bodies only print `other` with `{other:?}`, so the list takes clippy's text.
5. **How a code commit is made.** `cargo +1.96.0 clippy --fix --allow-dirty --lib -p fbx-core -p
   fbx-journal -p fbx-server --locked -j 2 -- -W clippy::wildcard_enum_match_arm` applies nothing:
   every suggestion is `MaybeIncorrect` (91 of 91), and `cargo fix` applies only `MachineApplicable`
   ones. So each slice's code commit is made by `$E/spec1v-spike-b-apply.py`. It reads that clippy
   run with `--message-format=json`, writes each suggestion into the slice's files, and is followed by
   decisions 1, 2 and 3 and `cargo fmt --all`. The script stays with the evidence, outside the repo.

**One listing rule for slices 2 to 6:**

- Each new list is clippy's `help: try:` text for that arm, less any variant rustc reports
  unreachable there (decision 1).
- Every guarded arm stays where it is, above the new list: `book.rs:1145` (`_ if
  self.custody()?.is_mainnet() =>`, above `:1148`), `record.rs:841` (`_ if self.format ==
  RecordFormat::Two && ..`, above `:847`) and `ledgers.rs:3700-3701` (above `:3704`). A guarded
  arm does not count toward exhaustiveness, so a new variant still fails the build at the list.
- A catch-all that binds a name keeps it, nested as `other @ (A | B ..)` (decision 3), with its body
  unchanged: `custody_kinds.rs:600`, `:1726` and `:2127`; `error.rs:83` and `:94`; `book.rs:1755`,
  `:1864` and `:1899`; `encoding4.rs:1043`. The three `book.rs` arms lose their `ref`, as clippy's
  text has it (decision 4).

**The deny line** is `#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm))]` (spike 3). It
goes on line 3 of the `lib.rs` of fbx-core, fbx-journal and fbx-server. While a crate is part done,
the same line sits at the top of each finished module file instead. An inner attribute in a module
file covers that module and its child modules: `ledgers.rs` covers `ledgers/history.rs` and
`ledgers/state4.rs` (`ledgers.rs:4489-4490`), `encoding4.rs` covers `build`, `state` and `tests`
(`:14-17`), and `custody_kinds.rs` covers `custody_kinds/pilot.rs` (`:1`). The slice that finishes a
crate moves the line to `lib.rs`.

| File (and child modules) | Arms listed | Variants listed |
| --- | --- | --- |
| fbx-journal `record.rs` | 5 | 112 |
| fbx-journal `kinds.rs` | 5 | 94 |
| fbx-journal `walk.rs` | 4 | 99 |
| fbx-journal `custody_kinds.rs` (with `pilot.rs`) | 17 | 247 |
| fbx-server `encoding4.rs` | 14 | 86 |
| fbx-server `error.rs`, `writer.rs` | 6 | 55 |
| fbx-server `replay.rs` | 5 | 107 |
| fbx-server `book.rs` (after slice 1) | 11 | 133 |
| fbx-server `restore4.rs` | 6 | 156 |
| fbx-server `ledgers.rs` (with `history.rs`, `state4.rs`) | 17 | 222 |

The sums are 31 arms and 552 variants in fbx-journal, and 59 arms and 759 variants in fbx-server:
90 arms and 1,311 variants, counted on the compiled tree by `$E/spec1v-spike-b-count.py`.
`encoding4/tests.rs:1042` and the three `ledgers.rs` test arms stay as they are, under
`cfg(test)`.

**The checks: a third probe family in `check/lints_deny.py`.** `lints_deny.py` is the repo's
lint-probe script. It copies the tree (`:56-57`), scrubs `CARGO_*`, `RUSTFLAGS` and `RUSTDOCFLAGS`
from the environment (`:53`), and runs probe and control pairs on a fresh target folder. The
family holds one list, `WILDCARD_HOSTS`: the files that carry the deny line. Each slice that turns
files on edits it in its test commit. It runs two parts:

1. **The probe.** Round 2's hand-run probe (`$E/spec1v-spike-r2.txt`) is a child module file,
   `wildcard_probe.rs`, with `mod wildcard_probe;` in the host. It holds a `#[derive(Debug, Clone,
   Copy)]` enum of three documented variants and a `#[must_use]` fn that matches one variant and
   `_`, both `pub(crate)` with `#[expect(dead_code, reason = "a probe no caller uses")]`. For each
   host, `cargo +1.96.0 clippy -p <crate> --lib --locked --color never -- -D warnings` runs three
   cases. *bare* must fail, with the wildcard lint as its only error. *control*, with the host's
   deny line removed, must pass. *clean*, with no probe, must pass. Measured with the exact
   `cfg_attr` line in round 4 (`$E/spec1v-r4-probe-run.sh`, `spec1v-r4-probe.py`, output
   `spec1v-r4-probe.txt`), with `-j 2` added. The probe says `expect`, not round 4's `allow`, because
   the workspace denies `clippy::allow_attributes`: round 4 ran on a tree from before 566ef079 (spec
   1t slice 4), which added that deny, and slice 2's first `allow` probe failed on it.

   | Host | Case | Exit | Errors |
   | --- | --- | --- | --- |
   | fbx-core `lib.rs` | bare | 101 | 1, the wildcard lint at `wildcard_probe.rs:21:9`, its level from `lib.rs:3:29` |
   | fbx-core `lib.rs` | control | 0 | none |
   | fbx-core `lib.rs` | clean | 0 | none (fbx-core has 0 arms) |
   | fbx-journal `record.rs` | bare | 101 | 6, all the wildcard lint: the probe's, and `record.rs`'s own 5 arms, not yet listed on main |
   | fbx-journal `record.rs` | control | 0 | none |

   So the `cfg_attr` line works as a module's inner attribute. Once slice 2 lists `record.rs`'s 5
   arms, *bare* there holds only the probe's error.
2. **The scan, with no cargo.** Over every `.rs` file under `crates/{fbx-core,fbx-journal,
   fbx-server}/src`, comments and strings included:
   1. every line that holds `wildcard_enum_match_arm` is, stripped, exactly the deny line, in a
      host;
   2. every host holds the deny line exactly once;
   3. no line matches `clippy\s*::\s*restriction`;
   4. no line holds `cfg_attr`, unless it is, stripped, exactly the deny line;
   5. no `#[cfg(` or `#![cfg(` attribute line, except a line that is exactly `#[cfg(test)]`
      directly above a `mod` line. It reads attribute lines only: a line whose trimmed text starts
      with `#[cfg(` or `#![cfg(`; lines whose trimmed start is `//` are skipped. That is because
      slice 1's test names the text `#[cfg(test)]` in strings and doc lines;
   6. no `macro_rules!`, except those on the check's allow-list, named by file and macro: today
      `fbx-core/src/types.rs` `newtype`;
   7. no `#[path` and no `include!(`;
   8. and, in each of the three crates, no `build.rs`, `src/main.rs` or `src/bin/`.
   9. no `rustfmt::skip` in the three crates' `src`. Rule 5 relies on rustfmt putting each attribute
      on its own line, which CI's `cargo fmt --all --check` enforces
      (`$E/spec1v-s3to6-rustfmt-cfg-spike.txt`), and `rustfmt::skip` is the one way round it;
   10. each of the three packages, read from `cargo +1.96.0 metadata --no-deps --format-version 1
       --locked`, has only `lib` and `test` targets, plus exactly one example: fbx-core's
       `seal_speed`, a speed measurement CI runs that is not shipped code and holds no record or
       money logic. Any other example, bin, bench or custom-build target, at any path, fails, since
       the `--lib` probes and the crate-root deny line do not reach it. The check fails hard if cargo
       is missing or the JSON lacks one of the three packages;
   11. after slice 6, the crate and host lists are exactly fbx-core, fbx-journal and fbx-server, each
       with its `lib.rs` as the host, so a crate cannot leave both lists together.

   Its draft is `$E/spec1v-r4-scan.py` (round 3's `spec1v-r3-scan.py` held rules 1 to 3, with an
   older rule 3). `$E/spec1v-r4-scan-run.sh` ran it on fresh `git archive`s of HEAD, whose
   `crates/` are main's (`$E/spec1v-r4-scan.txt`). Round 3's thirteen trees ran again first and gave
   the same results. Each failure line names its file, line and rule:

   | Tree | Hosts | Result |
   | --- | --- | --- |
   | main | none | PASS |
   | main | fbx-core `lib.rs` | FAIL, rule 2: the host holds its deny line 0 times |
   | deny line in fbx-core `lib.rs` | that file | PASS |
   | the same | none | FAIL, rule 1: `lib.rs:3` names the lint outside a host |
   | the deny line twice | fbx-core `lib.rs` | FAIL, rule 2: 2 times, not once |
   | the deny line also in `book.rs` | fbx-core `lib.rs` | FAIL, rule 1: `book.rs:1` |
   | `#[allow(clippy::wildcard_enum_match_arm, reason = "planted")]` on `book.rs:982`'s `match` | fbx-core `lib.rs` | FAIL, rule 1: `book.rs:982` |
   | `#![allow(clippy::wildcard_enum_match_arm, reason = "temporary")]` atop `book.rs` | fbx-core `lib.rs` | FAIL, rule 1: `book.rs:1` |
   | `#[expect(` / `clippy::wildcard_enum_match_arm,` / `reason = ".."` / `)]` on `fn dispose` | fbx-core `lib.rs` | FAIL, rule 1: `ledgers.rs:4115`, the wrapped line |
   | `#![allow(clippy::restriction, ..)]` atop `walk.rs` | fbx-core `lib.rs` | FAIL, rule 3: `walk.rs:1` |
   | `#[expect(` / `clippy::restriction,` / `..)]` in `kinds.rs` | fbx-core `lib.rs` | FAIL, rule 3: `kinds.rs:13` |
   | `// see clippy::wildcard_enum_match_arm` in `replay.rs` | fbx-core `lib.rs` | FAIL, rule 1: `replay.rs:1` (strict: a comment naming the lint fails too) |
   | `#![warn(clippy::wildcard_enum_match_arm)]` atop `record.rs` | fbx-core `lib.rs` | FAIL, rule 1: `record.rs:1` |
   | `#![cfg_attr(not(test), allow(clippy::restriction, reason = "temporary"))]` atop `book.rs` | fbx-core `lib.rs` | FAIL, rules 3 and 4: `book.rs:1` |
   | `#[cfg_attr(all(), expect(clippy::restriction, reason = ".."))]` on `fn dispose` | fbx-core `lib.rs` | FAIL, rules 3 and 4: `ledgers.rs:4114` |
   | `#[rustfmt::skip]` then `#[allow(clippy :: restriction, ..)]` on `fn dispose` | fbx-core `lib.rs` | FAIL, rule 3: `ledgers.rs:4115` |
   | `#[cfg(all())]` on a match arm in `book.rs` | fbx-core `lib.rs` | FAIL, rule 5: `book.rs:983` |
   | `#[cfg(feature = "planted")]` on a fn in `walk.rs` | fbx-core `lib.rs` | FAIL, rule 5: `walk.rs:498` |
   | `#[cfg(test)]` on a fn, not a `mod`, in `walk.rs` | fbx-core `lib.rs` | FAIL, rule 5: `walk.rs:498` |
   | a new `macro_rules! planted` holding a `match`, in `replay.rs` | fbx-core `lib.rs` | FAIL, rule 6: `replay.rs:1076` |
   | a second `macro_rules! other` in `types.rs`, the listed file | fbx-core `lib.rs` | FAIL, rule 6: `types.rs:108` |
   | `#[path = "planted.rs"] mod planted;` in `restore4.rs` | fbx-core `lib.rs` | FAIL, rule 7: `restore4.rs:1` |
   | `include!("planted.rs");` in `record.rs` | fbx-core `lib.rs` | FAIL, rule 7: `record.rs:1127` |
   | a `src/main.rs` in fbx-server | fbx-core `lib.rs` | FAIL, rule 8 |
   | a `src/bin/` in fbx-journal | fbx-core `lib.rs` | FAIL, rule 8 |
   | a `build.rs` in fbx-core | fbx-core `lib.rs` | FAIL, rule 8 |

   It goes into `lints_deny.py` after the table checks (`:26-45`) and before the probes (`:47`),
   since it needs no cargo and so fails fast. The draft is 71 lines with its docstring
   (`wc -l < $E/spec1v-r4-scan.py`).
   The script also fails when `WILDCARD_HOSTS` is empty, and rule 1 fails a deny line in any file
   that is not on the host list.

Run time: a fresh-target `cargo +1.96.0 clippy -p fbx-server --lib --locked -j 2 -- -D warnings`
of main took 116 s on this box. It finished at 2026-11-19T22:31:59Z and built 241 crates
(`$E/spec1v-time-server.txt`, with the command). fbx-journal's took 25 s. On one target folder,
each later case took 0 to 5 s (round 2's probe runs). So once fbx-server is a host, the family adds
about 2 to 3 minutes to `lints_deny.py` on this box. The runner's time is read from the first CI
run of slice 2 and stated in its pull request.

## Per-site mutations on main

Each of the ten money sites was mutated alone on main: its two engine calls swapped, so that BTC
moves as USDT and USDT as BTC (`$E/spec1v-mutate.py LINE`). Then `cargo +1.96.0 test -p fbx-server
--locked -j 2 --test writer` ran, with the test environment started before and stopped after every
run (`$E/spec1v-mutation-run.sh`). Each site's diff, output, exit line and failed names are in
`$E/spec1v-mutations/`, summed up in `$E/spec1v-mutations.txt`. The baseline run on main passed 206
of 206 tests in 200 s (388 s with the build). The ten mutation runs took from 23:02Z to 23:34Z on
2026-11-19, 32 minutes in all.

| Site (row) | Mutation | Tests that fail | Among them |
| --- | --- | --- | --- |
| `:647` deposit credit (1) | `credit_btc` and `credit_usdt` swapped | 81 | `a_credit_past_the_net_cap_waits_in_suspense_and_is_credited_out_once_there_is_room`, `a_debt_is_paid_in_part_by_a_cut_and_in_full_by_a_deposit_and_the_freeze_survives_a_restart` |
| `:984` repay (2) | `take_btc` and `take_usdt` swapped | 5 | `a_debt_is_paid_in_part_by_a_cut_and_in_full_by_a_deposit_and_the_freeze_survives_a_restart`, `a_removed_credit_is_taken_back_into_debt_and_the_account_is_frozen_until_a_release_pays_it` |
| `:1113` withdrawal hold (4) | `take_btc` and `take_usdt` swapped | 48 | `a_withdrawal_request_holds_its_amount_and_its_cancel_returns_it_once`, `a_completion_takes_the_hold_books_the_fee_and_pays_the_network_fee_from_the_fee_coins_house` |
| `:1333` paid twice (5) | `take_btc` and `take_usdt` swapped | 2 | `the_withdrawal_list_shows_every_state_with_its_rail_and_client_id`, `watch_returns_every_disposition_and_withdrawal_of_the_rail_with_its_liveness` |
| `:1439` paid-twice reversal (6) | `credit_btc` and `credit_usdt` swapped | 8 | `a_paid_twice_takes_the_amount_into_debt_and_a_plain_reopening_reverses_a_completion`, `paid_twice_records_their_reversals_and_the_three_record_reopening_move_n` |
| `:1480` failure (7) | `credit_btc` and `credit_usdt` swapped | 12 | `a_failure_returns_the_hold_and_the_house_pays_its_network_fee_and_a_reversal_undoes_both`, `a_failure_pays_the_accounts_debt_first_and_its_reversal_takes_the_hold_into_debt` |
| `:1516` failure reversal (8) | `take_btc` and `take_usdt` swapped | 4 | `a_format_2_journal_of_every_kind_replays_to_one_state_from_the_launch_the_upgrades_snapshot_and_the_newest`, `the_withdrawal_list_shows_every_state_with_its_rail_and_client_id` |
| `:1551` cancel (9) | `credit_btc` and `credit_usdt` swapped | 11 | `a_withdrawal_request_holds_its_amount_and_its_cancel_returns_it_once`, `a_forged_withdrawal_request_or_cancel_is_refused_on_replay_at_its_own_record` |
| `:1600` credit out (10) | `credit_btc` and `credit_usdt` swapped | 11 | `a_credit_past_the_net_cap_waits_in_suspense_and_is_credited_out_once_there_is_room`, `a_restore_books_a_limits_change_so_a_credit_out_under_a_raised_cap_is_taken` |
| `:1655` removal (11) | `take_btc` and `take_usdt` swapped | 2 | `a_withdrawal_request_is_refused_below_the_minimum_on_a_gas_rail_above_available_or_frozen`, `each_refusal_of_a_request_has_its_reason_and_of_two_the_one_decided_first_answers` |

Every site has at least one failing test, so this plan needs no slice 0. The failures at `:1333`,
`:1516` and `:1655` are the writer's own conservation stop: `Unexpected("Btc is not conserved:
..")` from `Ledgers::conserved` (`ledgers.rs:2063-2091`). It runs at every writer commit
(`writer.rs:749`, `:2158`) and on replay (`replay.rs:162`), and it reads every balance. Round 2
called `:1333` and `:1655` "weakly held" because the failing tests read the withdrawal list or a
refusal. That was wrong: they fail on that stop (`spec1v-mutations/1333.out:219`, `:225`;
`1655.out:219`, `:225`), the strongest money check the writer has.

The swap has two cases at a USDT site. If the account holds free BTC, BTC leaves with no flow to
match it, and `conserved` stops the commit. If it holds none, `take_btc` takes 0
(`engine.rs:581-603`, `min(amount, available)`), the whole amount becomes USDT debt, and `balances`
calls `repay` first (`book.rs:1006`), which takes that debt from free USDT (`book.rs:973-994`). That
is what the right call does, so the mutant is equivalent there, and no test can tell them apart. The
BTC case is the mirror. Measured once at `:1655` with the reviewer's fixture: 20 micro-USDT free, no
BTC, a USDT credit of 7 removed, on a pilot ledger at `Book` level (`$E/spec1v-r3-equiv.sh`, a
temporary test, not committed). Main and the swap give the same result: `usdt_available` 13, USDT
and BTC debt 0, not frozen. They write the same two records, `deposit_removed` and a USDT `balance`
of 13, byte for byte (`$E/spec1v-r3-equiv.txt`: "identical"). So a slice-0 test at either site,
proven by the swap, could fail only through the conservation stop that already fails. No slice 0 is
planned.

Only `tests/writer.rs` was run. The fbx-server lib tests and fbx-api's tests were not run against
the mutations, and did not need to be, since every site failed in `tests/writer.rs`.

## Done when

Each row's test is committed first and fails on the commit before the slice. The commit's build
must compile, so no failing test calls code that does not exist yet. No slice edits an existing
test.

| # | Claim | Test and how it runs | Code mutation that fails it |
| --- | --- | --- | --- |
| A1 | Cancelling a gas-asset withdrawal credits no USDT (row 9) | `cancelling_a_gas_asset_withdrawal_credits_no_usdt` (new `crates/fbx-server/src/book/tests.rs`, declared `#[cfg(test)] mod tests;` in `book.rs`). The recipe, as in `$E/spec1v-r3-equiv-test.rs`: terms from `Custody::new` (`fbx-journal/src/custody.rs:415`) with `Rail { id, minimum: 0, token: None }` for `ETH/ethereum-sepolia` and `TRX/tron-nile`, and the two operator keys `terms()` uses (`ledgers.rs:7613-7622`); `book = Book::new()` (`book.rs:307`, `ledgers: None` at `:318`), then `book.start_custody(terms.clone(), false, pos)` (`:328`) or `book.ledgers = Some(Ledgers::start(terms.clone(), &book.engine)?)` (`ledgers.rs:1815`); `let (chain, _) = Chain::launch_format_2(gen, time, 2, terms)?`; `book.engine.open_account(a, Seq::new(1))` and `credit_usdt(a, 10)`; `Tx::new(chain, time)` (`book.rs:103`). `book/tests.rs` writes its own rail and identity helpers and edits no helper in `ledgers::tests` (`terms()`, `transfer()` and `pilot_records()` stay private there). For each gas rail, plant a `withdrawal_requested` of 7 base units with the ungated `Ledgers::requested` (`ledgers.rs:2433`). `book.cancel_withdrawal(&mut tx, a, id)` is `Err` and `!is_refused()`, its text holds "a gas asset in a user's balance" and "a cancel's release", and `a`'s funds are unchanged | main's `book.rs:1549-1552` (`_ => credit_usdt`): each cancel is `Ok`, and `usdt_available` grows by 7. Compiles on main |
| A2 | Removing a gas-asset credit takes no USDT (row 11, credited) | `removing_a_gas_asset_credit_takes_no_usdt`, same file and ledger. `dispose` (`ledgers.rs:4114`), which checks no gate, records `Kind::Credited(a, Asset::Eth)` of 7 wei. `book.remove(..)` is `Err` and `!is_refused()`, its text holds "a gas asset in a user's balance" and "a removal", and `a`'s whole `funds` equal a copy taken just before the removal (so the USDT stays 10) | main's `book.rs:1653-1656`: `Ok`, 7 micro-USDT taken. Compiles on main |
| A3 | Removing a credited-out gas suspense entry takes no USDT (row 11, credited out) | `removing_a_credited_out_gas_entry_takes_no_usdt`: `dispose` a `Kind::Suspense(.., Asset::Eth)`, then `credited_out(identity, 1, a, Asset::Eth, 7, ..)` (`ledgers.rs:2249`), then `book.remove(..)`: as A2 | as A2. Compiles on main |
| A4 | Every engine move in `book.rs` goes through the two functions | `book_moves_user_money_only_through_credit_user_and_take_user` (same file) reads every `.rs` file under `crates/fbx-server/src/` from disk; a missing or unreadable file fails it. It leaves out a `tests.rs` only when its parent module file has `#[cfg(test)]` directly above `mod tests;`. In each file it blanks comment lines (trimmed start `//`) and each `#[cfg(test)]` line directly above a column-0 `mod .. {` line, through its first column-0 `}`. It checks four things. The names `credit_btc`, `credit_usdt`, `take_btc` and `take_usdt` appear only inside the bodies of `credit_user` and `take_user` in `book.rs` (4 times; main has 20). Every `credit_user` or `take_user` token in any of these files is the `fn` that defines it or a direct call, so an alias or a renaming `use` fails. Every such call, on one line or wrapped, passes the bare `asset` or `settles.asset` as its asset. A text scan cannot see a rebinding of `asset` or `settles` before the call; there the guard is the two functions' full `match` and tests A1-A3. An error text that names an engine method fails it too, which is strict, not loose. No line of `book.rs`, in lower case, starts with `_ =>` and holds `usdt` (main has 11, row 3 among them) | Put one site back to its two-way `match`, pass a normalised asset such as `if asset == Asset::Btc { Asset::Btc } else { Asset::Usdt }`, call `engine.credit_usdt(` in another file, alias `credit_user` or rename it in a `use`, call it from a child module of `book`, or call an engine method in a `tests.rs` that is not declared under `#[cfg(test)]`. Compiles on main and fails there |
| A5 | BTC and USDT move as before at each site | The tests of the mutation table, unchanged | Each site's mutation, made at the call site as slice 1 leaves it: that site's call made with the other user asset, or with a wrong amount (`settles.amount` for `hold` at row 7, and one more than the hold at row 8). Taking less than the hold at row 8 is equivalent, so that mutant survives (`failure-reversal-1516-amount` in `$E/spec1v-s1-mutations/SUMMARY.txt`): the shortfall goes to debt, and `balances` calls `repay` (`book.rs`), which takes it from the same free funds (`unfailed`, `ledgers.rs:3601-3624`, gives `settles.amount` 0). Slice 1's pull request reruns the ten and lists the failing tests. Swapping the arms inside `credit_user` or `take_user` is not one of them, because it moves every site at once |
| A6 | No BTC or USDT byte changes | every suite green; the `git diff --stat` in Design prints nothing | A5's mutations, which change balance records or stop the writer on `conserved` |
| B1 | The lint is on in each host | the probe in `check/lints_deny.py` (CI: `ci.yml:107`). Each slice's test commit adds its hosts to `WILDCARD_HOSTS`, and fails: the new hosts have no deny line yet, so *bare* passes | Remove one host's deny line: *bare* passes, so the script fails |
| B2 | Nothing silences the lint in the three crates or hides an arm from it, and every host keeps its one deny line | the scan's eight rules in `check/lints_deny.py`. It fails on the same test commit, because each new host holds its deny line 0 times | Any planted case of the scan table: an `#[allow]` naming the lint, a `cfg_attr` around `allow(clippy::restriction)`, a `#[cfg(all())]` on an arm, a new `macro_rules!`, a `#[path]`, an `include!`, a `src/main.rs`, or a host's deny line dropped |
| B3 | No wildcard arm is left in the hosts' production code | CI's `cargo +1.96.0 clippy --workspace --all-targets --locked -- -D warnings` (`ci.yml:101`) | Put back any `_ =>` that the slice listed |
| B4 | A new variant fails the build at every listed `match` | rustc E0004, the compiler's own exhaustiveness check, needs no test of ours. B3 proves that no catch-all is left | — |

B1 to B3 rest on CI steps that fail hard if `cargo +1.96.0` or clippy is missing (`ci.yml:60-62`).

## Slices and order

Each slice is one pull request and green on its own. Its tests are committed first and fail, and
the code follows in a second commit. Sizes count changed lines. For slices 2 to 6 they are the
compiled spike's changed lines per file (`$E/spec1v-spike-b-runs/trial-all.diff`), plus the test
commit and the moved deny lines.

1. **Part A** (A1 to A6): two functions (about 40 lines), ten sites down from 4 lines to about 1
   (about −30), row 3 (+3), `Holding::side` and `:1012-1015` (about 20), and `book/tests.rs`
   (about 200). About 300 lines.
2. **fbx-core, and fbx-journal `record.rs` and `kinds.rs`** (B1 to B3). Test commit: the probe
   family in `check/lints_deny.py` with its eight scan rules (about 120 lines: the probe about 50,
   the scan about 70, as its draft is 71 lines; the script is 81 lines today, `wc -l <
   check/lints_deny.py`), with hosts fbx-core `lib.rs`, `record.rs` and `kinds.rs`, and its README
   Verify row ("Lints stop a plain build", `README.md:481`) reworded to name the wildcard lint.
   Code commit: the three deny lines, and 10 arms listed (206 variants, 10 `_ =>` lines removed),
   with 3 functions under decision 2. About 340 lines.
3. **fbx-journal `walk.rs` and `custody_kinds.rs`.** Test commit: `WILDCARD_HOSTS` gets
   fbx-journal's `lib.rs` in place of `record.rs` and `kinds.rs` (review round 3, finding 5). On
   the commit before, `lib.rs` has no deny line, so the family is red. Code commit: the deny line
   moves from the two module files to `lib.rs`, and 21 arms are listed (346 variants). About 370
   lines.
4. **fbx-server `encoding4.rs`, `error.rs`, `writer.rs` and `replay.rs`**: hosts are the four
   module files, with 25 arms listed (248 variants). About 285 lines.
5. **fbx-server `book.rs` and `restore4.rs`**: two more module hosts, with 17 arms listed (289
   variants). About 325 lines.
6. **fbx-server `ledgers.rs`**, with `history.rs` and `state4.rs`. Test commit: `WILDCARD_HOSTS`
   gets fbx-server's `lib.rs` in place of its six module hosts. Code commit: the deny line moves to
   `lib.rs`, and 17 arms are listed (222 variants). About 250 lines.

Order: 1, 2, 3, 4, 5, 6. Slice 5 comes after slice 1, which removes `book.rs`'s 10 `Asset` arms.
Slices 2 to 4 do not depend on slice 1.

## Out of scope

- Record-enum shapes the lint cannot see. A catch-all over a tuple (such as `record.rs:990`, over
  `(Body, RecordFormat)`), a `matches!`, and a nested enum under a listed variant all still let a new
  variant through without a build error. The Codex review of slice 2 found them; issue 182 tracks
  them, starting with a count of the sites.
- Test code. The deny line's `cfg_attr(not(test), ..)` leaves the four test arms in fbx-server's
  `src` test modules as they are (spike 3). The 24 arms under `tests/` (run 4) are outside any
  crate attribute anyway. One of the 24 has the same shape as the eleven:
  `tests/writer.rs:9110-9113` on main, the `held` closure of the fees test, books any asset that is
  not BTC as USDT in a test oracle (run 4's `tests/writer.rs:9144`, at 3906abd9).
- fbx-api's 10 arms. The review's change 9 names three crates.
- The 64 `_ =>` arms clippy cannot see (strings, integers, tuples, `Option`, guards), apart from
  row 3 and `Holding::side`. That includes the network-string paths and encoding 4's `fee_coin` in
  the second inventory table.
- A `check_user_asset(rail)` check for `deposit_credited` (row 11's gap): fbx-exchange #175. It
  narrows the record grammar, so `check/journal_lines.py` needs the same rule, and it gets its own
  plan.
- `restore4.rs:23-62`: `CUSTODY_KINDS` is a list of 38 kinds kept by hand. A kind left off it is
  not read back on restore, and no lint sees that. This is change 8's (one table of record kinds).
  Change 8's plan must also not hide a `match` in a macro (scan rule 6).
- Asset and market as data (review question 23).

## Open questions

1. **A `UserAsset { Btc, Usdt }` type in fbx-journal, with `TryFrom<Asset>`, in place of the
   unexpected-error arm?** It would put the gas-asset rule in the type, so rows 1 to 11 could not
   name ETH. But it touches `Kind`, `Settles` and the ledger maps, well past one slice.
   *Recommended: no, not now.* The two functions keep the rule in one place, and change 23 (asset
   as data) is where the type belongs.

Settled in review round 3, and no longer open: all 12 refusing arms are listed (round 2's open
question 2). Slice 0 is dropped, because both weak-looking sites are held by `conserved` and the
swap is equivalent where no free funds exist (round 2's open question 3; Per-site mutations).

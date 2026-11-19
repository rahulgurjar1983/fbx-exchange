# Spec 1v: exhaustive `Asset` matches, then the wildcard lint

Status: draft, not yet reviewed. This plan defines the design review's "Changes before the
pilot" 9 and settles its bug candidate 6 (#157). It changes no market rule, no record on the
wire, no record kind and no snapshot byte. Every line cited was read at 72ed8ff1 (main). Commands
run from the repo root unless they name another folder.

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
  fbx-server` gives the same counts. It runs `verify.py`'s rule (`(?m)^\s*_ =>` over
  `crates/<crate>/src`, with test modules cut). `$E` is defined under "Inventory".

The review left one question open: can an ETH or TRX amount reach these arms? The answer is below.
From a request or a replay, none of the ten money arms can be reached. One arm that reads a value
can be reached, and that value is thrown away. From a restore, the arms can be reached only
through a snapshot this writer could not have written.

## Inventory

### How it was listed

1. Clippy, for each `match` on an enum: spike run 1 below. It lists 10 arms on `Asset`, all in
   `book.rs`.
2. Clippy does not lint a `match` on `Option` or `Result`, a guarded `_`, a tuple, a string, or
   an `if`/`else` (clippy source `clippy_lints/src/matches/match_wild_enum.rs`: "`!matches!(..,
   Some(sym::Option | sym::Result))`", "`PatKind::Wild if arm.guard.is_none()`"). For those:

   ```
   python3 -I $E/spec1v-assets.py 'Asset::Btc'      # 62 lines
   python3 -I $E/spec1v-assets.py 'Asset::Usdt'     # Usdt lines with no Btc on them
   python3 -I $E/spec1v-assets.py '"(BTC|USDT|ETH|TRX)"\s*(\|.*)?=>|== "(BTC|USDT)"|"BTC" \|'
   ```

   `$E` is `~/claude/fbx-next/design-review-2026-11-18`. `spec1v-assets.py` prints each
   production line (test modules cut, as `verify.py` does) in the four crates' `src` that
   matches the pattern. Each hit was read by hand.
3. `grep -rn 'enum Rail\|enum Coin\|enum Chain\|enum Network\|enum Token\|enum Currency'
   crates` finds only `RailFlag` (`ledgers.rs:18`), which names no asset. The two enums that
   stand for a user asset are `fbx_core::engine::Held` (`Btc`, `Usdt`; `engine.rs:213`) and
   `encoding3::HeldAsset` (`Btc`, `Usdt`; `encoding3.rs:163-166`). Both have two variants and
   no catch-all.

### The eleven arms that book a third asset as USDT (all in `crates/fbx-server/src/book.rs`)

"Request" covers the writer's API and the HTTP routes. "Replay" covers `replay.rs`, which applies
each record through the same `Book` methods (`replay.rs:284-290`, `:296`). "Restore" covers an
encoding-4 snapshot (`restore4.rs`, `ledgers/state4.rs`).

| # | Arm | Where the asset comes from | Third asset reaches it? | Why |
| --- | --- | --- | --- | --- |
| 1 | `:647` deposit credit, `credit_usdt` | `Kind::Credited(user, asset)`, made only at `ledgers.rs:3977` for an address `bound` to the account on the rail | Request, replay: no | A gas rail takes no deposit address: `writer.rs:1238-1242` and `ledgers.rs:3835-3839` refuse it, and replay's line check refuses it too (`custody_kinds.rs:1093-1095`, `check_user_asset` `:1505-1511`). Restore: a `credited` disposition must name a user asset (`encoding4.rs:3070-3074`), but a restored address binding is checked only for a known rail (`encoding4.rs:2113-2131`) |
| 2 | `:984` repay, `take_usdt` | the loop `for asset in [Asset::Btc, Asset::Usdt]` (`:977`) | No | The literal list |
| 3 | `:1086-1089` `available` for a withdrawal, `usdt_available` (a `match` on `Option<Asset>`, so clippy misses it) | `rail_asset(rail)` of the request | **Yes**, on a test journal. A request on `ETH/ethereum-sepolia` or `TRX/tron-nile` reads `usdt_available` | Harmless: `request_check` refuses the request (`ledgers.rs:2384-2388`, "a gas asset is never withdrawn by an account") before `available` is used, and nothing has been written yet. On a mainnet journal, `active_wallet` (`book.rs:1079-1083`) refuses first, because owner wallets exist only on user rails (`ledgers.rs:1306`). Over HTTP, `http.rs:5710` refuses first |
| 4 | `:1113` withdrawal hold, `take_usdt` | `request_check`'s answer | No | `let Some(asset @ (Asset::Btc \| Asset::Usdt)) = .. else` (`ledgers.rs:2384`) |
| 5 | `:1333` paid twice, `take_usdt` | `Settles.asset`, the withdrawal's asset (`ledgers.rs:309-315`) | Request, replay: no | A withdrawal exists only after row 4's check, or after replay's `check_user_asset` (`custody_kinds.rs:1143-1145`). Restore: a withdrawal's rail is checked only for a known rail (`encoding4.rs:2122-2126`) |
| 6 | `:1439` reversal of paid twice, `credit_usdt` | `Settles.asset` | As row 5 | As row 5 |
| 7 | `:1480` failure, `credit_usdt` | `Settles.asset` | As row 5 | As row 5 |
| 8 | `:1516` reversal of a failure, `take_usdt` | `Settles.asset` | As row 5 | As row 5 |
| 9 | `:1551` cancel, `credit_usdt` | `cancel_check`, the withdrawal's asset | As row 5 | As row 5 |
| 10 | `:1600` credit out of suspense, `credit_usdt` | `credit_out_check` | No | `ledgers.rs:2213-2217`, "a gas asset's entry is never credited to an account" |
| 11 | `:1655` removal of a credit, `take_usdt` | `Kind::Credited` (row 1) or a suspense entry credited out (row 10) | As rows 1 and 10 | As rows 1 and 10 |

**Answer to the review's "Unchecked" note.** From a request or a replay, no ETH or TRX amount
reaches a money arm (rows 1, 2 and 4 to 11). Row 3 is reached on a test journal, and the value it
reads is thrown away before anything is written. A restore could reach rows 1, 5 to 9 and 11 only
from a snapshot that binds a gas-rail address or holds a gas-rail withdrawal. This writer never
writes one, because of the checks in rows 1 and 4. But encoding 4 has no check that names it
(Open question 3).

### Other asset shapes clippy does not see (kept, each correct for all four assets)

| Where | Shape | A third asset |
| --- | --- | --- |
| `ledgers.rs:2066-2070` | `if asset == Asset::Usdt { fees } else { 0 }` | The engine's fee account is micro-USDT only (`ledgers.rs:1829`), so 0 is right for BTC, ETH and TRX |
| `custody_kinds.rs:1393` | lot check `if self.asset == Asset::Btc` | Only BTC is held in lots |
| `custody_kinds.rs:1402-1408`, `kinds.rs:264-267` | `matches!(.., Btc \| Usdt)` and `Eth \| Trx` guards | Refused: "a user balance of a gas asset", "a format-1 balance of a gas asset" |
| `writer.rs:1238`, `ledgers.rs:1306`, `:2213`, `:2384`, `:3835` | `matches!(.., Some(Asset::Btc \| Asset::Usdt))` gates | Refused (rows 1, 3, 4, 10) |
| `encoding4.rs:2036-2042` (`fee_coin`), `:2044-2050` (`minimum`), `:2052-2058` (`hard_maximum`), `:2157-2161`, `:3214-3221` (`users`), `:3299-3303`, `:3383-3387`; `custody.rs:453-457` | string `match`/`if` on `"BTC"`/`"USDT"` with `_` | Right for every rail in `FORMAT_2_RAILS` (`custody.rs:19-33`). `fee_coin`'s `_ => "TRX"` is only tron; `minimum`'s 0 is the spec's ETH and TRX minimum; `users`' 0 holds because users hold no gas asset; `:3383` sits inside `if USER_ASSETS.contains(..)` (`:3364`); `:2157` debt keys are user assets (`:1721`) |
| `fbx-api/src/http.rs:4151`, `:5720` | `if asset == "BTC" { 8 } else { 6 }` | Withdrawals are BTC or USDT (row 4); `:5720` runs after the gate at `:5710` |
| `fbx-api/src/http.rs:3576-3580`, `:4214` | `match` on `Asset` | Already exhaustive |

fbx-api has no wildcard arm on `Asset` (spike run 3).

## Spike: what the lint finds

Run in `~/claude/fbx-1s-2` at 3906abd9, toolchain 1.96.0, on 2026-11-19 at 21:54Z (box clock). The
`src` of fbx-core, fbx-journal and fbx-server there is the same as main's: `git diff --stat
72ed8ff1 HEAD -- crates/fbx-core crates/fbx-journal crates/fbx-server/src` prints nothing. So the
`src` lines below are main's. The full output and the per-site list are in
`$E/spec1v-spike-wildcard.txt`. They were split by `$E/spec1v-parse-wildcard.py`, which names each
arm's enum from clippy's `help: try:` text.

| Run | Command | Exit | Found |
| --- | --- | --- | --- |
| 1 | `cargo +1.96.0 clippy -p fbx-core -p fbx-journal -p fbx-server --lib --bins --locked -j 2 -- -W clippy::wildcard_enum_match_arm 2>&1` | 0 | fbx-core 0, fbx-journal 31, fbx-server 69; fbx-io 1 (`error.rs:172`), linted as a member of the workspace that fbx-server depends on |
| 2 | run 1 with `-W clippy::match_wildcard_for_single_variants` | 0 | 0 warnings. The lint is in `pedantic` (clippy `matches/mod.rs`), which `Cargo.toml:32` already denies |
| 3 | `cargo +1.96.0 clippy -p fbx-api --lib --bins --locked -j 2 -- -W clippy::wildcard_enum_match_arm` | 0 | fbx-api lib 10 (`Value` 7, `Command`, `Refusal`, `Request`), bin 0, none on `Asset` |
| 4 | run 1 with `--all-targets` in place of `--lib --bins` | 0 | 129 distinct sites: run 1's 101, plus 4 in fbx-server's unit-test modules (`encoding4/tests.rs:1042` on `Asset`, `ledgers.rs:7021`, `:7578`, `:7597` on `CustodyEvent`), plus 24 under `tests/` (fbx-core 6, fbx-journal 5, fbx-server `tests/writer.rs` 13) |

Run 1 by enum:

| Crate | Enum | Arms | Variants clippy would list |
| --- | --- | --- | --- |
| fbx-journal | `Body` | 14 | 10 to 27 each |
| fbx-journal | `CustodyEvent` | 11 | 11 to 27 each |
| fbx-journal | `serde_json::Value` | 4 | 4 to 5 |
| fbx-journal | `PilotKind`, `IpAddr` | 1 each | 8, 2 |
| fbx-server | `encoding4::Value` (14), `serde_json::Value` (`state4.rs:94`) | 15 | 4 to 7 |
| fbx-server | `CustodyEvent` | 13 | 22 to 27 |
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

Sum of the variants clippy would list, over run 1's 100 arms in the three crates: 1,346 (the
second column of the evidence file's site list). Of that, 1,085 are on the 48 record-kind arms
(`Body`, `CustodyEvent`), 30 on the 10 `Asset` arms, and 231 on the other 42.

## Existing tools considered

| Tool | What its docs say | Used |
| --- | --- | --- |
| clippy `wildcard_enum_match_arm` (`restriction`), clippy.rust-lang.org/rust-1.96.0/index.html#wildcard_enum_match_arm | a `_` arm that stands for two or more variants. Why: "New enum variants added by library updates can be missed" | Yes |
| clippy `match_wildcard_for_single_variants` (`pedantic`) | a `_` arm that stands for one variant | Already on: `pedantic = deny` (`Cargo.toml:32`); run 2 finds 0 |
| clippy `wildcard_in_or_patterns` (`complexity`) | a `_` inside an or-pattern | Already on: `complexity = deny` (`Cargo.toml:30`) |
| rustc `non_exhaustive_omitted_patterns`, doc.rust-lang.org/unstable-book/language-features/non-exhaustive-omitted-patterns-lint.html | unstable (feature `non_exhaustive_omitted_patterns_lint`, issue #89554); only for `#[non_exhaustive]` types | No: the toolchain is stable 1.96.0 (`rust-toolchain.toml`), and these enums are ours and exhaustive |
| A `UserAsset` type with `TryFrom<Asset>` | no tool; the type would carry the "user asset" rule | Not now (Open question 1) |

Nothing written by hand checks the arms: clippy does. The only text scans are row A4's two
`grep` counts. They also catch row 3's shape, which clippy cannot see.

### How this repo turns a lint on, and keeps an arm

- Workspace levels sit in `Cargo.toml:11-60`. Every member sets `[lints] workspace = true`, which
  `check/lints_deny.py` enforces (`:37-38`), so a member adds no lint of its own there. A deny in
  `[workspace.lints.clippy]` would hit fbx-api (10 arms), fbx-io (1) and every test target (24),
  not the three crates alone.
- One restriction lint is already on per crate, as an attribute:
  `#![deny(clippy::arithmetic_side_effects)]` at line 2 of each `lib.rs`
  (`grep -rn '#!\[deny' crates/*/src | wc -l` prints 7). This plan adds
  `#![deny(clippy::wildcard_enum_match_arm)]` on line 3 of `fbx-core`, `fbx-journal` and
  `fbx-server`'s `lib.rs`. A crate attribute covers the library and its unit-test modules, but
  not `tests/*.rs` (run 4: 24 arms stay outside, Out of scope). None of the three crates has a bin
  (`grep -n '^\[\[bin' crates/*/Cargo.toml` lists only fbx-api).
- A kept arm carries `#[expect(clippy::wildcard_enum_match_arm, reason = "...")]`. If the reason is
  missing, that is an error (`allow_attributes_without_reason`, `Cargo.toml:36`; plan 1t spike
  part 2, case D). An unused `#[expect]` is an error under CI's `-D warnings` (`ci.yml:101`; plan
  1t spike part 3, case C2).
- **Not measured: where the `#[expect]` must sit.** Clippy reports this lint with
  `span_lint_and_then(cx, ..)` at the arm's span, from its check of the `match` expression. So the
  level should come from the node around the `match`, not from the arm. An attribute on the arm
  would then be unused, and the arm still flagged. Slice 2 starts with a three-case spike on one
  arm (`custody_kinds.rs:593`): the attribute on the arm, on the statement that holds the
  `match`, and on the `fn` when the `match` is its tail. Each case is run with
  `cargo +1.96.0 clippy -p fbx-journal --lib --locked -j 2 -- -D warnings`, and the plan's
  placement rule is fixed from the result before any other arm is touched.

## Design

### Part A: `Asset` matches become exhaustive (slice 1)

Two private `Book` methods, each with one exhaustive `match`:

- `credit_user(&mut self, account, asset, amount, what: &str) -> Result<(), WriterError>`.
  `Btc` calls `credit_btc`, and `Usdt` calls `credit_usdt`. An engine refusal maps to
  `WriterError::unexpected(format!("{what} the engine refused: {r:?}"))`, the text each site
  writes today. `Eth | Trx` gives `WriterError::unexpected("a gas asset in a user's balance")` and
  calls nothing.
- `take_user(..) -> Result<u128, WriterError>`: the same, over `take_btc` and `take_usdt`.

| Row | Now |
| --- | --- |
| 1, 2, 4 to 11 | one call to `credit_user` or `take_user`, with each site's `what` ("a credit", "a repayment", "a hold", "a paid-twice", "a reversal", "a released hold", "a release", "a removal"). A third asset: the unexpected error above. The engine moves nothing, so the writer stops instead of booking USDT |
| 3 | `Some(Asset::Btc) => btc_available, Some(Asset::Usdt) => usdt_available, Some(Asset::Eth \| Asset::Trx) \| None => 0`. A third asset: 0, then the same refusal as today from `request_check` (`ledgers.rs:2384`). No behavior changes, so no test touches it |

`unexpected`, not `refused`: at each of these sites the records are already pushed into the
`Tx`, and every site maps an engine refusal to `unexpected` today. The gates make the arm
unreachable, so reaching it means a broken rule, and the writer should stop.

**BTC and USDT bytes do not change.** The `Btc` and `Usdt` arms make the same engine calls with
the same arguments in the same order. Only the `_` arm's target changes. The existing suites read
fixed bytes: the record-line vectors (`crates/fbx-journal/tests/record_lines*.json`), the
encoding-3 and -4 vectors (`check/snapshot_encoding_*.hex`, read by
`crates/fbx-server/src/snapshot.rs`, `encoding4/tests.rs` and `tests/writer.rs`), and the replay
and restore tests in `tests/writer.rs`.
Each slice must keep them green with `git diff --stat origin/main -- crates/fbx-journal/tests
check/journal_lines.py 'check/snapshot_encoding_*'` printing nothing.

### Part B: the lint on (slices 2 and 3)

Rules for each flagged arm, in this order:

1. **List the variants** on every arm that is not on a record kind. That covers every `Asset`,
   `Value`, `ledgers::Kind`, `error::Kind`, `PilotEvent`, `Reply`, `RecordedOutcome`, `Request`,
   `State`, `IpAddr` and `PilotKind` arm: 52 arms, 261 variants (`spec1v-spike-wildcard.txt`).
   Counted at one line per variant, the worst case, that is at most 261 added lines.
2. **Keep it with `#[expect]`** on the 48 record-kind arms (`Body`, `CustodyEvent`), plus the 3 in
   `ledgers.rs`'s unit tests. Each would list 10 to 27 variants, 1,085 lines for the 48. The reason
   says what the default means, for example "every other kind carries no rail", and names change 8
   (one table of record kinds). Change 8 replaces most of these `match`es with a table. Then
   `grep -rn 'expect(clippy::wildcard_enum_match_arm' crates/*/src` is the list that change 8
   shrinks. A new wildcard arm on a record kind still fails CI until someone writes its reason.
3. A `match` whose `_` arm moves money or applies a record is not kept with `#[expect]` if
   listing it fits the slice. Slice 3 checks `history.rs:151`, `:180` and `:328`,
   `replay.rs:451`, and `book.rs:1148`, and lists any that fit under 400 lines.

`check/wildcard_lint_selftest.sh` sits beside `check/timing_literals_selftest.sh` (`ci.yml:149`).
It copies the tree, as `check/lints_deny.py:56-57` does, and uses one target folder for all three
runs. For each of the three crates, it appends a probe to that crate's `lib.rs`: a documented
`pub` enum of three variants, and a `pub fn` that matches one variant and `_`. Then it runs
`cargo +1.96.0 clippy -p <crate> --lib --locked -- -D warnings`. The bare probe must fail and name
`clippy::wildcard_enum_match_arm`. The probe with an `#[expect]` in the place the spike chose must
pass. The clean copy must pass. A README Verify row names the script.

## Done when

| # | Claim | Test and how it runs | Wrong build that fails it |
| --- | --- | --- | --- |
| A1 | A gas-asset credit moves no user balance | `a_gas_asset_credit_moves_no_user_balance` (new `crates/fbx-server/src/book/tests.rs`). `Book::new()`; credit account 1 with 5 BTC sats and 5 micro-USDT. `credit_user(a, Asset::Eth, 1, "a credit")` and the same with `Asset::Trx`. Each is `Err`, `!is_refused()`, and `engine.funds(a)` is unchanged | `_ => credit_usdt` in the helper: `Ok`, and `usdt_available` is 6 |
| A2 | A gas-asset take moves no user balance | `a_gas_asset_take_moves_no_user_balance`: as A1, with `take_user` | `_ => take_usdt`: `Ok(1)`, and `usdt_available` is 4 |
| A3 | Removing a gas-asset credit books no USDT | `removing_a_gas_asset_credit_books_no_usdt` (same file). A format-2 test `Ledgers` built as `deposit_fixture` builds it (`ledgers.rs:6966-6981`, made `pub(crate)`). `dispose` (`:4114`), which checks no gate, records a `Kind::Credited(a, Asset::Eth)` of 7 wei; the account holds 10 micro-USDT. `book.remove(..)` is `Err` and `!is_refused()`, the USDT stays 10, and the ETH debt stays 0 | main's `book.rs:1653-1656`: `Ok`, 7 micro-USDT taken. This test compiles on main and fails there |
| A4 | Every engine move in `book.rs` goes through the two helpers | `grep -cE 'engine\.(credit\|take)_(btc\|usdt)\(' crates/fbx-server/src/book.rs` prints 4 (main: 20), and `grep -cE '^\s*_ => .*usdt' crates/fbx-server/src/book.rs` prints 0 (main: 11) | Any arm left behind |
| A5 | No BTC or USDT byte changes | every suite green; the `git diff --stat` in Design prints nothing | A changed vector |
| B1 | The lint fails a new wildcard arm in each of the three crates | `check/wildcard_lint_selftest.sh` in CI | No `#![deny]` in that crate's `lib.rs`: the probe passes |
| B2 | No unlisted wildcard arm is left on an enum in the three crates' `src` | CI's `cargo +1.96.0 clippy --workspace --all-targets --locked -- -D warnings` (`ci.yml:101`) | Any arm without its variants or an `#[expect]` |
| B3 | Every kept arm says why | `allow_attributes_without_reason` and `unfulfilled_lint_expectations` under `-D warnings` | An `#[expect]` with no reason, or one over no arm |

B1 to B3 rest on CI's clippy step, and that step fails hard if `cargo +1.96.0` or clippy is
missing (`ci.yml:62`).

## Slices and order

Each slice is one pull request. Its tests are committed first and fail. Then the code follows in
a second commit.

1. **Part A** (rows A1 to A5): the two helpers (about 40 lines), ten sites down from 4 lines to
   about 1 (about −30), row 3 (about +2), and `book/tests.rs` (about 150). About 230 lines.
2. **Part B, fbx-core and fbx-journal** (rows B1 to B3 for those crates): the placement spike, then
   `#![deny]` in both `lib.rs`. fbx-journal's 6 small arms take 28 variants; its 25 record-kind
   arms take one `#[expect]` each, at 1 to 2 lines. The self-test is about 90 lines
   (`wc -l < check/timing_literals_selftest.sh` prints 69), plus the `ci.yml` line and the
   README row. About 200 lines.
3. **Part B, fbx-server**: `#![deny]` in `lib.rs`. 36 small arms take at most 203 variants; 23 +
   3 record-kind arms get `#[expect]`; `encoding4/tests.rs:1042` lists `Asset::Eth | Asset::Trx`.
   The self-test gains its fbx-server probe. About 300 lines, before rule 3's listings.

Slice 3 comes after slice 1, which removes its 10 `Asset` arms. Slice 2 does not depend on
slice 1.

## Out of scope

- The 24 arms under `tests/` (run 4) and fbx-api's 10. A crate attribute does not reach them, and
  the review's change 9 names three crates.
- The 64 `_ =>` arms clippy cannot see (strings, integers, tuples, `Option`, guards), apart from
  row 3.
- Asset and market as data (review question 23) and change 8's one table of record kinds.

## Open questions

1. **A `UserAsset { Btc, Usdt }` type in fbx-journal, with `TryFrom<Asset>`, in place of the
   unexpected-error arm?** It would put the gas-asset rule in the type, so rows 1 to 11 could not
   name ETH. But it touches `Kind`, `Settles` and the ledger maps, well past one slice.
   *Recommended: no, not now.* The helpers keep the rule in one place, and change 23 (asset as
   data) is where the type belongs.
2. **List all 48 record-kind arms instead of keeping them?** That costs 1,085 variant lines, three
   or more more slices, and lines change 8 would then remove. *Recommended: keep them with
   `#[expect]` and a reason, apart from rule 3's apply paths.*
3. **Should encoding 4 refuse a gas-rail address binding or withdrawal on restore?** Today it
   checks only that the rail is the snapshot's (`encoding4.rs:2113-2131`). Then rows 1, 5 to 9
   and 11 could not be reached from a restore either. Fixing it needs the same check in
   `check/snapshot_encoding_4.py`, written twice. *Recommended: no, not in this plan.* After
   slice 1, such a snapshot makes the writer stop instead of booking USDT. File an issue that
   links #157.

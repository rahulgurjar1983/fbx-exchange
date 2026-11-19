# Spec 1v: exhaustive `Asset` matches, then the wildcard lint

Status: draft, revised after review round 1. This plan defines the design review's "Changes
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
| 11 | `:1655` removal of a credit, `take_usdt` | `Kind::Credited` (row 1) or a suspense entry credited out (row 10) | No, from any journal this writer writes | As rows 1 and 10. One gap is left: the line check of `deposit_credited` checks only `occurrence` (`custody_kinds.rs:1128-1131`). So a journal holding a gas-rail `deposit_credited`, which no writer writes, would parse, and restore's scratch would book it (`history.rs:24-26`). After slice 1, removing it stops the writer instead of taking USDT. Narrowing the grammar is a follow-up issue (Out of scope) |

**Answer to the review's "Unchecked" note.** No ETH or TRX amount reaches a money arm (rows 1,
2 and 4 to 11) from a request, a replay or a restore. Row 3 is reached on a test journal, and the
value it reads is thrown away before anything is written.

### Other asset shapes clippy does not see

| Where | Shape | A third asset | In this plan |
| --- | --- | --- | --- |
| `book.rs:2296-2301` `Holding::side(i)` | `if i == 0 { btc } else { usdt }`, an index by asset. `holds()` and `debts()` (`:958-969`) return `[u128; 2]` on the same index | Unreachable: every caller takes `i` from `[Asset::Btc, Asset::Usdt].into_iter().enumerate()` (`:1012`) | Slice 1: `side` takes an `Asset` and matches it in full; `Eth \| Trx` is the unexpected error |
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

## Spike 2: where an `#[expect]` must sit

Run in `~/claude/fbx-1v` at 304d357c (main's code), with its own `target/`, on 2026-11-20. Each
case adds `#![deny(clippy::wildcard_enum_match_arm)]` to `crates/fbx-journal/src/lib.rs`, makes
its edit, runs `cargo +1.96.0 clippy -p fbx-journal --lib --locked -j 2 --message-format=short --
-D warnings`, and then `git checkout -- crates`. The script, each case's diff and its diagnostics
are in `$E/spec1v-spike-expect.txt` (`spec1v-spike-expect-case.py`, `-run.sh`). The base case
prints 31 errors, one for each fbx-journal arm. A case that silences exactly one arm prints 30.
Every case exits 101, because of the other 30 arms.

| Case | `#[expect(clippy::wildcard_enum_match_arm, reason = "spike")]` placed | Errors | Result |
| --- | --- | --- | --- |
| arm | on the `_ =>` arm of `rails()` (`custody_kinds.rs:593`) | 31 + 1 | The arm is still flagged, and the attribute is "this lint expectation is unfulfilled" |
| tail | on the `match` that is `rails()`'s tail expression | 30 | Silenced. No `stmt_expr_attributes` error: a lint attribute on a tail `match` compiles on 1.96.0 |
| stmt | on a `match` statement (`pilot.rs:304`, the match holding `:356`) | 30 | Silenced |
| let | `let rails = match self { .. };` then `rails`, with the attribute on the `let` | 30 | Silenced; `let_and_return` does not fire |
| fn | on `fn rails` | 30 | Silenced |
| fn, second arm | case fn, plus a second `match self { Self::Pilot(_) => 1_u8, _ => 0 }` in the same `fn` | 30 | **The second arm is hidden**: the `fn`'s expectation covers it |
| let, second arm | case let, plus the same second `match` as its own statement before it | 31 | The second arm is flagged; the expected `match` stays silent |
| stmt, nested | case stmt, plus a wildcard `match` inside the expected `match`'s `_` arm | 30 | **The nested arm is hidden** |

So the placement rule is: the attribute goes **on the `match` expression itself**, whether it is a
statement or a tail. It never goes on an arm, where it does nothing, or on a `fn`, where it hides
every other `match` in the body. One cost remains that no placement removes: a wildcard `match`
nested anywhere inside an expected `match` is hidden too (case stmt, nested). That is why only
`match`es whose catch-all refuses keep an `#[expect]` (Design, rule 2), and why Open question 2
offers listing those too.

## Existing tools considered

| Tool | What it does | Used |
| --- | --- | --- |
| clippy `wildcard_enum_match_arm` (`restriction`), clippy.rust-lang.org/rust-1.96.0/index.html#wildcard_enum_match_arm | lints a `_` arm that stands for two or more variants. Why: "New enum variants added by library updates can be missed" | Yes |
| clippy `match_wildcard_for_single_variants` (`pedantic`) | lints a `_` arm that stands for one variant | Already on: `pedantic = deny` (`Cargo.toml:32`); run 2 finds 0 |
| clippy `wildcard_in_or_patterns` (`complexity`) | a `_` inside an or-pattern | Already on: `complexity = deny` (`Cargo.toml:30`) |
| rustc `non_exhaustive_omitted_patterns`, doc.rust-lang.org/unstable-book/language-features/non-exhaustive-omitted-patterns-lint.html | unstable (feature `non_exhaustive_omitted_patterns_lint`, issue #89554); only for `#[non_exhaustive]` types | No: the toolchain is stable 1.96.0 (`rust-toolchain.toml`), and these enums are ours and exhaustive |
| rustc exhaustiveness (E0004) | a `match` with no catch-all fails to build when a variant is added | Yes: that is what listing buys |
| A `UserAsset` type with `TryFrom<Asset>` | no tool; the type would carry the "user asset" rule | Not now (Open question 1) |

Nothing written by hand checks the arms: clippy and rustc do. The one text scan is row A4's
test. It also catches row 3's `Option` shape, which clippy cannot see.

### How this repo turns a lint on, and keeps an arm

- Workspace levels sit in `Cargo.toml:11-60`. Every member sets `[lints] workspace = true`, which
  `check/lints_deny.py` enforces (`:37-38`), so a member adds no lint of its own there. A deny in
  `[workspace.lints.clippy]` would hit fbx-api (10 arms), fbx-io (1) and every test target (24),
  not the three crates alone.
- One restriction lint is already on per crate, as an attribute:
  `#![deny(clippy::arithmetic_side_effects)]` at line 2 of each `lib.rs`
  (`grep -rn '#!\[deny' crates/*/src | wc -l` prints 7). This plan adds
  `#![deny(clippy::wildcard_enum_match_arm)]` on line 3 of `fbx-core`, `fbx-journal` and
  `fbx-server`'s `lib.rs`. While a crate is part done, the same line sits at the top of each
  finished module file instead, and the crate's last slice moves it to `lib.rs`. An inner
  attribute in a module file covers that module and its child modules (`ledgers.rs` covers
  `ledgers/history.rs` and `ledgers/state4.rs`, `ledgers.rs:4489-4490`; `encoding4.rs` covers
  `encoding4/tests.rs`, `:16-17`; `custody_kinds.rs` covers `custody_kinds/pilot.rs`, `:1`). A
  crate attribute covers the library and its unit-test modules, but not `tests/*.rs` (run 4: 24
  arms stay outside, Out of scope). None of the three crates has a bin (`grep -n '^\[\[bin'
  crates/*/Cargo.toml` lists only fbx-api).
- A kept `match` carries `#[expect(clippy::wildcard_enum_match_arm, reason = "...")]`, placed as
  spike 2 found. If the reason is missing, that is an error (`allow_attributes_without_reason`,
  `Cargo.toml:36`; plan 1t spike part 2, case D). An unused `#[expect]` is an error under CI's
  `-D warnings` (`ci.yml:101`; spike 2, case arm).

## Design

### Part A: `Asset` matches become exhaustive (slice 1)

Two free functions in `book.rs`, each with one exhaustive `match`. They take the engine, not
`&mut self`, because `repay` holds `self.ledgers` borrowed across its loop (`book.rs:974-994`):

- `credit_user(engine: &mut Engine, account, asset, amount, what: &str) -> Result<(), WriterError>`.
  `Btc` calls `credit_btc`, and `Usdt` calls `credit_usdt`. An engine refusal maps to
  `WriterError::unexpected(format!("{what} the engine refused: {r:?}"))`, the text each site
  writes today. `Eth | Trx` gives
  `WriterError::unexpected(format!("{what}: a gas asset in a user's balance"))` and calls nothing.
- `take_user(engine: &mut Engine, ..) -> Result<u128, WriterError>`: the same, over `take_btc` and
  `take_usdt`.

| Row | Now |
| --- | --- |
| 1, 2, 4 to 11 | one call, such as `credit_user(&mut self.engine, user, asset, amount, "a credit")?`, with each site's `what` ("a credit", "a repayment", "a hold", "a paid-twice", "a reversal", "a released hold", "a release", "a removal"). A third asset: the unexpected error above. The engine moves nothing, so the writer stops instead of booking USDT |
| 3 | `_ if !known => 0, Some(Asset::Btc) => btc_available, Some(Asset::Usdt) => usdt_available, Some(Asset::Eth \| Asset::Trx) \| None => 0`. A third asset: 0, then the same refusal as today from `request_check` (`ledgers.rs:2384`). Nothing changes, so no test touches it |
| `Holding::side` | `side(&self, asset: Asset)`: `Btc` and `Usdt` give today's pairs, and `Eth \| Trx` give the unexpected error. Its caller (`:1012`) passes the asset. `holds`, `debts` and the `[u128; 2]` fields stay, and `side` picks index 0 or 1 inside its own `match` |

`unexpected`, not `refused`: at each of these sites the records are already pushed into the
`Tx`, and every site maps an engine refusal to `unexpected` today. The gates make the arm
unreachable, so reaching it means a broken rule, and the writer should stop.

**BTC and USDT bytes do not change.** The `Btc` and `Usdt` arms make the same engine calls with
the same arguments in the same order. Only the `_` arm's target changes. The existing suites read
fixed bytes: the record-line vectors (`crates/fbx-journal/tests/record_lines*.json`), the
encoding-3 and -4 vectors (`check/snapshot_encoding_*.hex`, read by
`crates/fbx-server/src/snapshot.rs`, `encoding4/tests.rs` and `tests/writer.rs`), and the replay
and restore tests in `tests/writer.rs`. Each slice must keep them green, and `git diff --stat
origin/main -- crates/fbx-journal/tests check/journal_lines.py 'check/snapshot_encoding_*'` must
print nothing.

### Part B: the lint on (slices 2 to 5)

Rules for each flagged arm:

1. **List the variants**, so a new variant fails the build (E0004), on every arm whose catch-all
   gives a value: a default (`Ok(())`, `Vec::new()`, `None`, `{}`, a zero, `"unknown"`), a pass
   through (`_ => event`), or a call to more code (`_ => self.paid(..)`, `book_other`,
   `outcome_again`, `check_withdrawal_steps`). This covers every arm not on a record kind (52
   arms, 261 variants, `Asset` included, which slice 1 removes) and 33 of the 48 record-kind arms
   (722 variants). One example is `custody_kinds.rs:593`: a new kind's rail would skip
   `check_rail` (`:1021-1023`).
2. **Keep the `match` with `#[expect]`**, on the `match` itself, only when its catch-all refuses:
   it returns `Err(..)` or restore's `Ok(Err(..))`, or it panics in a test. Today that is 15
   record-kind arms: `record.rs:578`; `custody_kinds.rs:758`, `:794`, `:1913`; `replay.rs:233`,
   `:515`, `:839`; `restore4.rs:86`, `:231`, `:331`; `book.rs:375`, `:406`; `ledgers.rs:1793`,
   `:2790`; `history.rs:207`. The 3 test arms are `ledgers.rs:7021`, `:7578` and `:7597`. A new
   kind reaching one of them is refused, not booked. The reason names what is refused and
   change 8, which replaces these dispatchers with a table.
3. An expected `match` holds no other `match` with a wildcard, because spike 2 shows it would be
   hidden. Each Part B pull request lists its kept `match`es, and its review checks this.

The per-file counts below come from the evidence file's site list, split by rules 1 and 2.

| File (and child modules) | Arms listed | Variants listed | `#[expect]` kept |
| --- | --- | --- | --- |
| fbx-journal `record.rs` | 4 | 95 | 1 |
| fbx-journal `kinds.rs` | 5 | 94 | 0 |
| fbx-journal `walk.rs` | 4 | 99 | 0 |
| fbx-journal `custody_kinds.rs` (with `pilot.rs`) | 14 | 178 | 3 |
| fbx-server `encoding4.rs` (with `tests.rs`) | 15 | 89 | 0 |
| fbx-server `error.rs`, `writer.rs` | 6 | 55 | 0 |
| fbx-server `book.rs` (after slice 1) | 9 | 81 | 2 |
| fbx-server `ledgers.rs` (with `history.rs`, `state4.rs`) | 14 | 146 | 3 + 3 test |
| fbx-server `replay.rs`, `restore4.rs` | 5 | 118 | 6 |

**Self-test.** `check/wildcard_lint_selftest.sh` sits beside `check/timing_literals_selftest.sh`
(`ci.yml:149`). It copies the tree, as `check/lints_deny.py:56-57` does, with one target folder
for all its runs, and holds a list of target files: each finished module file, then each
`lib.rs`. For each target it appends a probe: a `pub enum Probe { A, B, C }` and a
`#[must_use] pub fn probe(p: Probe) -> u8` holding `match p { Probe::A => 1, _ => 2 }`, each with a
doc comment. In a module file, the probe also carries `#[allow(dead_code, reason = "a probe no
caller uses")]`. Then it runs `cargo +1.96.0 clippy -p <crate> --lib --locked -- -D warnings`
and checks these cases:

| Case | Probe | Must |
| --- | --- | --- |
| bare | as above | fail, and its only error names `clippy::wildcard_enum_match_arm` |
| control | bare, with the target's `#![deny]` line removed | pass |
| kept | `#[expect(.., reason = "probe")]` on the `match` | pass |
| kept, beside | kept, plus a second wildcard `match` as its own statement in the same `fn` | fail on the second (spike 2, case let, second arm) |
| no reason | `#[expect(clippy::wildcard_enum_match_arm)]` on the `match` | fail (`allow_attributes_without_reason`) |
| unused | `#[expect(.., reason = "probe")]` on a `match` with no wildcard | fail (`unfulfilled_lint_expectations`) |
| clean | no probe | pass |

Run time: a fresh-target `cargo +1.96.0 clippy -p fbx-server --lib --locked -j 2 -- -D warnings`
of main takes 116 s on this box (measured 2026-11-20; it builds every fbx-server
dependency). fbx-journal's took 25 s (spike 2, base case, `target/` fresh but for repodocs). With
one target folder, the later cases reuse the build, so each costs about 2 to 3 s (spike 2). The
runner's time is read from the first CI run of slice 2 and stated in its pull request.

## Done when

Each row's test is committed first and fails on the commit before the slice. The commit's
build must compile, so no failing test calls code that does not exist yet.

| # | Claim | Test and how it runs | Code mutation that fails it |
| --- | --- | --- | --- |
| A1 | Cancelling a gas-asset withdrawal credits no USDT (row 9) | `cancelling_a_gas_asset_withdrawal_credits_no_usdt` (new `crates/fbx-server/src/book/tests.rs`, declared `#[cfg(test)] mod tests;` in `book.rs`). A test-journal `Ledgers`: `Ledgers::start` (`ledgers.rs:1815`) on `Custody::new` with a rail list that holds `ETH/ethereum-sepolia` (as `terms()`, `:7613-7622`, builds one with none). `Book::new()` (`book.rs:307`), account `a` holds 10 micro-USDT. Plant a `withdrawal_requested` of 7 wei on the rail with the ungated `Ledgers::requested` (`ledgers.rs:2433`). `book.cancel_withdrawal(tx, a, id)` is `Err` and `!is_refused()`, and `a`'s funds are unchanged | main's `book.rs:1549-1552` (`_ => credit_usdt`): `Ok`, and `usdt_available` is 17. Compiles on main |
| A2 | Removing a gas-asset credit takes no USDT (row 11, credited) | `removing_a_gas_asset_credit_takes_no_usdt`, same file and ledger. `dispose` (`ledgers.rs:4114`), which checks no gate, records `Kind::Credited(a, Asset::Eth)` of 7 wei. `book.remove(..)` is `Err` and `!is_refused()`; the USDT stays 10, and the ETH debt stays 0 | main's `book.rs:1653-1656`: `Ok`, 7 micro-USDT taken. Compiles on main |
| A3 | Removing a credited-out gas suspense entry takes no USDT (row 11, credited out) | `removing_a_credited_out_gas_entry_takes_no_usdt`: `dispose` a `Kind::Suspense(.., Asset::Eth)`, then `credited_out(identity, 1, a, Asset::Eth, 7, ..)` (`ledgers.rs:2249`), then `book.remove(..)`: as A2 | as A2. Compiles on main |
| A4 | Every engine move in `book.rs` goes through the two functions | `book_moves_user_money_only_through_credit_user_and_take_user` (same file) reads `include_str!("../book.rs")`. It finds `engine.credit_btc(`, `credit_usdt(`, `take_btc(` and `take_usdt(` only inside the two functions' bodies (4 calls; main has 20), and no line matching `^\s*_ => .*usdt` (main has 11, row 3 among them) | Put one site back to its two-way `match`. Compiles on main and fails there |
| A5 | A gas asset in either function moves nothing | `a_gas_asset_moves_no_user_balance` (same file, code commit). `credit_user` and `take_user` on `Asset::Eth` and `Asset::Trx` are `Err`, `!is_refused()`, the text names `what`, and the funds are unchanged | `Eth \| Trx` arm calling `credit_usdt` / `take_usdt` |
| A6 | BTC and USDT move as before | The existing tests, BTC: `a_transfer_is_credited_held_in_suspense_or_counted_as_the_houses_by_where_it_went` (`tests/writer.rs:3788`), `a_withdrawal_request_holds_its_amount_and_its_cancel_returns_it_once` (`:5060`), `a_paid_twice_takes_the_amount_into_debt_and_a_plain_reopening_reverses_a_completion` (`:6334`), `a_failure_returns_the_hold_and_the_house_pays_its_network_fee_and_a_reversal_undoes_both` (`:6915`), `a_failure_pays_the_accounts_debt_first_and_its_reversal_takes_the_hold_into_debt` (`:7020`), `a_removed_credit_is_taken_back_into_debt_and_the_account_is_frozen_until_a_release_pays_it` (`:4180`), `a_suspense_entry_credited_out_pays_the_accounts_debt_first_and_its_removal_takes_it_back` (`:4462`). USDT: `a_transfer_above_its_ceiling_is_quarantined_moving_no_money_and_one_at_it_is_credited` (`:3953`), `a_usdt_failure_charges_the_eth_house_and_its_reversal_returns_the_fee` (`:7107`), `a_usdt_withdrawals_gas_and_cancel_are_entries_of_eths_reconciliation_not_usdts` (`:8596`), `completions_and_paid_twice_records_move_net_deposits_and_n_can_go_negative` (`:6514`), `removing_a_credited_out_entry_into_debt_takes_its_full_amount_out_of_n_once` (`:5743`) | M1: the `Btc` arms call the USDT methods. M2: the `Usdt` arms call the BTC methods. M3: `side` swaps BTC and USDT. Slice 1's pull request runs each mutation once and lists which tests fail. A site family whose mutation no test fails gets a new test in that slice before merge. The tests were picked by name and by their use of `BTC_RAIL`, `USDT_RAIL` and `Asset::*` (`tests/writer.rs:3576-3577`); it is not yet measured which ones fail |
| A7 | No BTC or USDT byte changes | every suite green; the `git diff --stat` in Design prints nothing | covered by A6's mutations, which change balance records |
| B1 | The lint is on in each finished file, and only an `#[expect]` on the `match` keeps an arm | `check/wildcard_lint_selftest.sh` in CI, its target list grown by each slice. Each slice's test commit adds its targets and fails, because those files have no `#![deny]` yet | Remove one target's `#![deny]` line: case bare passes, so the script fails |
| B2 | No wildcard arm is left unlisted or unexpected in the finished files | CI's `cargo +1.96.0 clippy --workspace --all-targets --locked -- -D warnings` (`ci.yml:101`) | Put back any `_ =>` that the slice listed |
| B3 | A new variant fails the build at every listed `match` | rustc E0004, the compiler's own exhaustiveness check, needs no test of ours. B2 proves that no catch-all is left | — |

B1 and B2 rest on CI's clippy step, which fails hard if `cargo +1.96.0` or clippy is missing
(`ci.yml:60-62`).

## Slices and order

Each slice is one pull request and green on its own. Its tests are committed first and fail, and
the code follows in a second commit. Sizes count changed lines, at one line per listed variant
(the worst case), plus the `_ =>` lines removed and about 2 lines per `#[expect]`.

1. **Part A** (A1 to A7): two functions (about 40 lines), ten sites down from 4 lines to about 1
   (about −30), row 3 (+3), `Holding::side` (about 15), and `book/tests.rs` (about 220). About
   300 lines.
2. **fbx-core, and fbx-journal `record.rs` and `kinds.rs`** (B1, B2): `#![deny]` in fbx-core's
   `lib.rs` (0 arms) and at the top of the two module files. 9 arms listed (189 variants), 1
   `#[expect]`. The self-test is about 110 lines (`wc -l < check/timing_literals_selftest.sh`
   prints 72), plus the `ci.yml` line and the README Verify row. About 320 lines.
3. **fbx-journal `walk.rs` and `custody_kinds.rs`**: 18 arms listed (277 variants), 3
   `#[expect]`s. The module lines move to `lib.rs`, and the self-test targets become fbx-journal's
   `lib.rs`. About 310 lines.
4. **fbx-server `encoding4.rs`, `error.rs`, `writer.rs` and `book.rs`**: 30 arms listed (225
   variants), 2 `#[expect]`s, 4 module lines. About 270 lines.
5. **fbx-server `ledgers.rs`, `replay.rs` and `restore4.rs`**: 19 arms listed (264 variants), 9 +
   3 `#[expect]`s. The module lines move to `lib.rs`. About 320 lines.

Slice 4 comes after slice 1, which removes `book.rs`'s 10 `Asset` arms. Slices 2 and 3 do not
depend on slice 1. Order: 1, 2, 3, 4, 5.

## Out of scope

- The 24 arms under `tests/` (run 4) and fbx-api's 10. A crate attribute does not reach them, and
  the review's change 9 names three crates.
- The 64 `_ =>` arms clippy cannot see (strings, integers, tuples, `Option`, guards), apart from
  row 3 and `Holding::side`. That includes the network-string paths and encoding 4's `fee_coin`
  in the second inventory table.
- A `check_user_asset(rail)` check for `deposit_credited` (row 11's gap). It narrows the record
  grammar, so `check/journal_lines.py` needs the same rule, and it gets its own plan. Filed as a
  follow-up issue linking #157.
- `restore4.rs:23-62`: `CUSTODY_KINDS` is a list of 38 kinds kept by hand. A kind left off it is
  not read back on restore, and no lint sees that. This is change 8's (one table of record kinds).
- Asset and market as data (review question 23).

## Open questions

1. **A `UserAsset { Btc, Usdt }` type in fbx-journal, with `TryFrom<Asset>`, in place of the
   unexpected-error arm?** It would put the gas-asset rule in the type, so rows 1 to 11 could not
   name ETH. But it touches `Kind`, `Settles` and the ledger maps, well past one slice.
   *Recommended: no, not now.* The two functions keep the rule in one place, and change 23 (asset
   as data) is where the type belongs.
2. **List the 15 refusing record-kind `match`es too, and keep no `#[expect]` in production code?**
   That closes spike 2's nested-arm hole. It costs 363 more variant lines (88 in fbx-journal, 275
   in fbx-server), about one more slice. *Recommended: no for now.* A new kind at these 15 is
   refused, not booked. Rule 3 keeps their bodies free of wildcard `match`es, and change 8
   replaces them.

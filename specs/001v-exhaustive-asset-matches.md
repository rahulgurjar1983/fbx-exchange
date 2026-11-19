# Spec 1v: exhaustive `Asset` matches, then the wildcard lint

Status: draft, revised after review round 2. This plan defines the design review's "Changes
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

## Spike 2: where an `#[expect]` must sit

Run in `~/claude/fbx-1v` at 304d357c (main's code), with its own `target/`, on 2026-11-19 at
22:28Z. Each case adds `#![deny(clippy::wildcard_enum_match_arm)]` to the crate's `lib.rs`, makes
its edit, runs `cargo +1.96.0 clippy -p <crate> --lib --locked -j 2 --message-format=short -- -D
warnings`, and then `git checkout -- crates`. Round 1's eight cases are in
`$E/spec1v-spike-expect.txt`, made by `spec1v-spike-expect-run.sh` and
`spec1v-spike-expect-case.py`, with the raw output in `spec1v-spike-expect-runs/`. Round 2's cases
(22:40Z to 22:55Z, at ac31c425) are in `$E/spec1v-spike-r2.txt`, made by `spec1v-r2-run.sh` and
`spec1v-r2-case.py`, raw output in `spec1v-r2-runs/`. `spec1v-summarise.py` rebuilds both
summaries from the raw output. The base case prints 31 errors in fbx-journal and 69 in
fbx-server, one per arm. A case that silences exactly one arm prints one fewer. Every placement
case exits 101, because of the other arms.

| Case | `#[expect(clippy::wildcard_enum_match_arm, reason = "spike")]` placed | Errors | Result |
| --- | --- | --- | --- |
| arm | on the `_ =>` arm of `rails()` (`custody_kinds.rs:593`) | 31 + 1 | The arm is still flagged, and the attribute is "this lint expectation is unfulfilled" |
| tail | on the `match` that is `rails()`'s block tail | 30 | Silenced |
| stmt | on a `match` statement (`pilot.rs:304`, the match holding `:356`) | 30 | Silenced |
| let | `let rails = match self { .. };` then `rails`, with the attribute on the `let` | 30 | Silenced; `let_and_return` does not fire |
| fn | on `fn rails` | 30 | Silenced |
| fn, second arm | case fn, plus a second `match self { Self::Pilot(_) => 1_u8, _ => 0 }` in the same `fn` | 30 | **The second arm is hidden**: the `fn`'s expectation covers it |
| let, second arm | case let, plus the same second `match` as its own statement before it | 31 | The second arm is flagged; the expected `match` stays silent |
| stmt, nested | case stmt, plus a wildcard `match` inside the expected `match`'s `_` arm | 30 | **The nested arm is hidden** |
| nested, control | the nested `match` of case stmt, nested, with no `#[expect]` | 32 | Both arms flagged (`pilot.rs:356`, `:359`): the nested arm is seen when nothing covers it |
| arm body | `PilotEvent::HouseAddress { base, .. } => #[expect(..)] match base.as_ref() {` (`book.rs:404`) | 1 | `error[E0658]: attributes on expressions are experimental` at `book.rs:404:54`; nothing else is checked |
| arm body, block | the same `match` wrapped as `=> { #[expect(..)] match base.as_ref() { .. } }` | 68 | Silenced (`book.rs:406` gone) |
| call argument | `Ok(#[expect(..)] match event {` (`custody_kinds.rs:1840`) | 30 | Silenced (`:1913` gone). No E0658, and plain `cargo +1.96.0 check -p fbx-journal --lib` also exits 0 |
| call argument, let | `#[expect(..)] let value = match event { .. };` then `Ok(value)` | 30 | Silenced |
| call argument, block | `Ok({ #[expect(..)] match event { .. } })` | 30 | Silenced |

So the placement rule is: the attribute goes **on the `match` expression itself**: a statement, a
block's tail, a `let`, or a call argument. A `match` that is a match arm's body gets E0658, so it
is first wrapped in `{ .. }` and becomes that block's tail. The attribute never goes on an arm,
where it does nothing, or on a `fn`, where it hides every other `match` in the body. One cost
remains that no placement removes: a wildcard `match` nested anywhere inside an expected `match`
is hidden too (case stmt, nested, against its control). Design rule 3 turns that into a check.

## Spike 3: the self-test probe, run by hand

Same runs and files as round 2's cases above. The probe is a child module file,
`wildcard_probe.rs`, with `mod wildcard_probe;` in its host. It holds a `#[derive(Debug, Clone,
Copy)]` enum `Probe { A, B, C }` and a `#[must_use] fn probe(p: Probe) -> u8`. Both are
`pub(crate)`, carry doc comments and `#[allow(dead_code, reason = "a probe no caller uses")]`.
There are two hosts: fbx-core's `lib.rs` (`-p fbx-core`), and fbx-server's `snapshot.rs`, a
module with 0 arms and an inline test module (`snapshot.rs:200`; `-p fbx-server`). The host gets
the `#![deny]` line in every case but control.

| Case | Probe body | fbx-core `lib.rs` | fbx-server `snapshot.rs` |
| --- | --- | --- | --- |
| bare | `match p { Probe::A => 1, _ => 2 }` | 101; 1 error, `wildcard_probe.rs:21:9`, wildcard | 101; 1 error, same |
| control | bare, with no `#![deny]` in the host | 0 | 0 |
| kept | bare, with the `#[expect]` on the `match` | 0 | 0 |
| kept, beside | kept, plus `let side = match p { Probe::B => 3, _ => 4 };` before it | 101; 1 error, the `let`'s arm | 101; 1 error, same |
| kept, nested | kept, with a wildcard `match` as the `_` arm's body | **0: hidden** | **0: hidden** |
| nested, control | kept, nested, with no `#[expect]` | 101; 2 errors, `:21:9` and `:23:13` | 101; 2 errors, same |
| no reason | `#[expect(clippy::wildcard_enum_match_arm)]` | 101; "`expect` attribute without specifying a reason" | 101; same |
| unused | the `#[expect]` on a `match` that lists `Probe::B \| Probe::C` | 101; "this lint expectation is unfulfilled" | 101; same |
| clean | `#![deny]` in the host, no probe | 0 | 0 |
| naive | round 1's probe (`pub enum` and `pub fn`, no docs, no derive) appended to the host | 101; 9 errors: 5 `missing_docs`, `missing_debug_implementations`, `must_use_candidate`, `needless_pass_by_value`, the wildcard | 101; 4 errors: 2 `dead_code`, `needless_pass_by_value`, the wildcard |

So the child-module probe raises only this lint, in both kinds of host. Round 2's finding 5 was
right about `missing_debug_implementations` and `dead_code`. It also found `needless_pass_by_value`,
which `Copy` avoids. It was wrong about `items_after_test_module`: that lint did not fire, because
under `--lib` the `#[cfg(test)]` module is removed before clippy runs. The kept-nested case passes,
and that is the hole. The self-test pins it as passing, and rule 3's check is what fails it.

## Existing tools considered

| Tool | What it does | Used |
| --- | --- | --- |
| clippy `wildcard_enum_match_arm` (`restriction`), clippy.rust-lang.org/rust-1.96.0/index.html#wildcard_enum_match_arm | lints a `_` arm that stands for two or more variants. Why: "New enum variants added by library updates can be missed" | Yes |
| clippy `match_wildcard_for_single_variants` (`pedantic`) | lints a `_` arm that stands for one variant | Already on: `pedantic = deny` (`Cargo.toml:32`); run 2 finds 0 |
| clippy `wildcard_in_or_patterns` (`complexity`) | a `_` inside an or-pattern | Already on: `complexity = deny` (`Cargo.toml:30`) |
| rustc `non_exhaustive_omitted_patterns`, doc.rust-lang.org/unstable-book/language-features/non-exhaustive-omitted-patterns-lint.html | unstable (feature `non_exhaustive_omitted_patterns_lint`, issue #89554); only for `#[non_exhaustive]` types | No: the toolchain is stable 1.96.0 (`rust-toolchain.toml`), and these enums are ours and exhaustive |
| rustc exhaustiveness (E0004) | a `match` with no catch-all fails to build when a variant is added | Yes: that is what listing buys |
| A `UserAsset` type with `TryFrom<Asset>` | no tool; the type would carry the "user asset" rule | Not now (Open question 1) |

Nothing written by hand checks the arms: clippy and rustc do. There are two text scans. Row A4's
test also catches row 3's `Option` shape, which clippy cannot see. Rule 3's span check covers the
nested `match` that spike 2 shows clippy cannot see under an `#[expect]`.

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
| 1, 2, 4 to 11 | one call, such as `credit_user(&mut self.engine, user, asset, amount, "a deposit credit")?`, with one `what` per site: "a deposit credit" (row 1), "a repayment" (2), "a withdrawal hold" (4), "a paid-twice" (5), "a paid-twice reversal" (6), "a failure's released hold" (7), "a failure reversal's hold" (8), "a cancel's release" (9), "a credit out" (10), "a removal" (11). Today "a credit" serves rows 1 and 10, and "a hold" rows 4 and 8 (`book.rs:649`, `:1602`, `:1115`, `:1518`). No test asserts the old text: `grep -rn 'the engine refused' crates/fbx-server/tests` prints nothing. A third asset: the unexpected error above. The engine moves nothing, so the writer stops instead of booking USDT |
| 3 | `_ if !known => 0, Some(Asset::Btc) => btc_available, Some(Asset::Usdt) => usdt_available, Some(Asset::Eth \| Asset::Trx) \| None => 0`. A third asset: 0, then the same refusal as today from `request_check` (`ledgers.rs:2384`). Nothing changes, so no test touches it |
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
'check/snapshot_encoding_*'` must print nothing, except for tests that slice 0 adds. Slice 1's
tests go in the new `crates/fbx-server/src/book/tests.rs`, which the guard does not cover. No
slice changes an existing test.

### Part B: the lint on (slices 2 to 5)

Rules for each flagged arm:

1. **List the variants**, so a new variant fails the build (E0004), on every arm whose catch-all
   gives a value: a default (`Ok(())`, `Vec::new()`, `None`, `{}`, a zero, `"unknown"`), a pass
   through (`_ => event`), or a call to more code (`_ => self.paid(..)`, `book_other`,
   `outcome_again`, `check_withdrawal_steps`). Also list every replay arm that refuses, because
   on replay the record is already in the journal: a refusal there is a writer that cannot
   restart, found after the fact (`replay.rs:233`, `:515`, `:839`; 25 + 22 + 21 = 68 variants).
   This covers every arm not on a record kind (52 arms, 261 variants, `Asset` included, which
   slice 1 removes) and 36 of the 48 record-kind arms (790 variants). One example is
   `custody_kinds.rs:593`: a new kind's rail would skip `check_rail` (`:1021-1023`). At
   `book.rs:1148`, the guarded `_ if self.custody()?.is_mainnet() => return Err(..)` arm
   (`:1145`) stays where it is, above the new list. A guarded `_` does not count toward
   exhaustiveness, so a new variant still fails the build there.
2. **Keep the `match` with `#[expect]`**, on the `match` itself, only when its catch-all refuses
   on the write path (it returns `Err(..)`, and nothing is written) or passes over a snapshot on
   restore (`Ok(Err(..))`), or when it panics in a test. Today that is 12 record-kind arms:
   `record.rs:578`; `custody_kinds.rs:758`, `:794`, `:1913`; `restore4.rs:86`, `:231`, `:331`;
   `book.rs:375`, `:406`; `ledgers.rs:1793`, `:2790`; `history.rs:207`. The 3 test arms are
   `ledgers.rs:7021`, `:7578` and `:7597`. A new kind reaching one of them is refused before
   anything is written, or the snapshot is passed over. Each write-path one runs when the live
   writer writes the record, so a record already in the journal has passed it; `history.rs:207`
   is restore's copy of `book.rs:375`'s check. The three `replay.rs` arms differ: they run only
   on replay, so rule 1 lists them. The reason names which kind of refusal it is, and change 8,
   which replaces these dispatchers with a table. Two of the 12 `match`es are a match arm's body
   (`book.rs:404`, `restore4.rs:329`), so each is wrapped in `{ .. }` first (spike 2, arm body,
   block; about 3 lines each). `custody_kinds.rs:1840` is a call argument and takes the
   attribute as it stands (spike 2, call argument).
3. **An expected `match` holds no other `match` or `matches!`.** Spike 2 shows a nested wildcard
   is hidden. Today one does: `ledgers.rs:2784-2791` holds the `PilotEvent` match at `:2786`,
   with its `_` at `:2788`. `$E/spec1v-kept-spans.py` (output `spec1v-kept-spans.txt`) finds 1 of
   the 12 spans holding a nested `match`. Slice 5 lifts that match into a helper fn,
   `fn prepared_base(pilot: &PilotEvent) -> Result<&CustodyEvent, WriterError>`, with its 3
   variants listed. Then a check in `check/lints_deny.py` keeps the rule. It finds each
   `#[expect(clippy::wildcard_enum_match_arm` in the three crates' `src`, takes the `match` that
   follows it up to its closing brace, and fails if that span holds `match` or `matches!`.
   `spec1v-kept-spans.py` is its first draft.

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
| fbx-server `replay.rs` | 5 | 107 | 0 |
| fbx-server `ledgers.rs` (with `history.rs`, `state4.rs`) | 14 | 146 | 3 + 3 test |
| fbx-server `restore4.rs` | 3 | 79 | 3 |

`encoding4.rs`'s 15 and 89 are run 1's 14 arms and 87 variants, plus `encoding4/tests.rs:1042`.
Its `help: try:` is `other @ Asset::Eth | other @ Asset::Trx`: 2 variants (run 4 output, pinned
in `$E/spec1v-encoding4-tests-1042.txt`).

**Self-test: a probe family in `check/lints_deny.py`.** The cases join `lints_deny.py`, the
repo's lint-probe script, as a third probe family. It already copies the tree (`:56-57`), scrubs
`CARGO_*`, `RUSTFLAGS` and `RUSTDOCFLAGS` from the environment (`:53`), and runs probe and
control pairs on a fresh target folder. Spike 3 found no reason for a separate script. The family
holds a list of hosts: each finished module file, then each `lib.rs`. For each host it writes
spike 3's child-module probe and runs `cargo +1.96.0 clippy -p <crate> --lib --locked --color
never -- -D warnings` once per case, all on one target folder.

| Case | Must (spike 3) |
| --- | --- |
| bare | fail, and its only error is the wildcard lint |
| control | pass |
| kept | pass |
| kept, beside | fail, only on the beside `match` |
| kept, nested | pass: the measured hole, pinned so that a change in clippy shows up |
| nested, control | fail, with two wildcard errors |
| no reason | fail, on `allow_attributes_without_reason` |
| unused | fail, on "this lint expectation is unfulfilled" |
| clean | pass |

Then the span check (rule 3) runs over the real tree. It also runs on a copy where one probe's
kept `match` holds a nested `match`, and it must fail there.

Run time: a fresh-target `cargo +1.96.0 clippy -p fbx-server --lib --locked -j 2 -- -D warnings`
of main took 116 s on this box. It finished at 2026-11-19T22:31:59Z and built 241 crates
(`$E/spec1v-time-server.txt`, with the command). fbx-journal's took 25 s (spike 2, base case, with
`target/` fresh but for repodocs). On one target folder, each later case took 0 to 5 s (spike 3).
So once fbx-server is a host, the family adds about 2 to 3 minutes to `lints_deny.py` on this
box. The runner's time is read from the first CI run of slice 2 and stated in its pull request.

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

Every site has at least one failing test, so this plan needs no slice 0: no test-only pull
request comes before slice 1. Two sites are weakly held. At `:1333` the two failing tests read the
withdrawal list and `watch`, not the moved balance. At `:1655`, neither the removal tests
(`a_removed_credit_is_taken_back_into_debt_and_the_account_is_frozen_until_a_release_pays_it`,
`removing_suspense_house_foreign_and_quarantined_entries_reverses_only_what_each_moved`) nor
`a_suspense_entry_credited_out_pays_the_accounts_debt_first_and_its_removal_takes_it_back` fails.
Why the swap leaves them green was not traced line by line. Only two refusal tests fail.
Open question 3 asks whether to add a test for each site.

Only `tests/writer.rs` was run. The fbx-server lib tests and fbx-api's tests were not run against
the mutations, and did not need to be, since every site failed in `tests/writer.rs`.

## Done when

Each row's test is committed first and fails on the commit before the slice. The commit's
build must compile, so no failing test calls code that does not exist yet.

| # | Claim | Test and how it runs | Code mutation that fails it |
| --- | --- | --- | --- |
| A1 | Cancelling a gas-asset withdrawal credits no USDT (row 9) | `cancelling_a_gas_asset_withdrawal_credits_no_usdt` (new `crates/fbx-server/src/book/tests.rs`, declared `#[cfg(test)] mod tests;` in `book.rs`). A test-journal `Ledgers`: `Ledgers::start` (`ledgers.rs:1815`) on `Custody::new` with a rail list that holds `ETH/ethereum-sepolia` and `TRX/tron-nile` (as `terms()`, `:7613-7622`, builds one with none). `Book::new()` (`book.rs:307`), account `a` holds 10 micro-USDT. For each gas rail, plant a `withdrawal_requested` of 7 base units with the ungated `Ledgers::requested` (`ledgers.rs:2433`). `book.cancel_withdrawal(tx, a, id)` is `Err` and `!is_refused()`, and `a`'s funds are unchanged | main's `book.rs:1549-1552` (`_ => credit_usdt`): each cancel is `Ok`, and `usdt_available` grows by 7. Compiles on main |
| A2 | Removing a gas-asset credit takes no USDT (row 11, credited) | `removing_a_gas_asset_credit_takes_no_usdt`, same file and ledger. `dispose` (`ledgers.rs:4114`), which checks no gate, records `Kind::Credited(a, Asset::Eth)` of 7 wei. `book.remove(..)` is `Err` and `!is_refused()`; the USDT stays 10, and the ETH debt stays 0 | main's `book.rs:1653-1656`: `Ok`, 7 micro-USDT taken. Compiles on main |
| A3 | Removing a credited-out gas suspense entry takes no USDT (row 11, credited out) | `removing_a_credited_out_gas_entry_takes_no_usdt`: `dispose` a `Kind::Suspense(.., Asset::Eth)`, then `credited_out(identity, 1, a, Asset::Eth, 7, ..)` (`ledgers.rs:2249`), then `book.remove(..)`: as A2 | as A2. Compiles on main |
| A4 | Every engine move in `book.rs` goes through the two functions | `book_moves_user_money_only_through_credit_user_and_take_user` (same file) reads `include_str!("../book.rs")`. It finds `engine.credit_btc(`, `credit_usdt(`, `take_btc(` and `take_usdt(` only inside the two functions' bodies (4 calls; main has 20), and no line matching `^\s*_ => .*usdt` (main has 11, row 3 among them) | Put one site back to its two-way `match`. Compiles on main and fails there |
| A5 | BTC and USDT move as before at each site | The tests of the mutation table, unchanged (plus slice 0's, if Open question 3 is answered yes) | Each site's mutation in the table, made at the call site as slice 1 leaves it: that site's call made with the other user asset, or with a wrong amount (`hold` for `amount` at rows 7 and 8). Slice 1's pull request reruns the ten and lists the failing tests. Swapping the arms inside `credit_user` or `take_user` is not one of them, because it moves every site at once |
| A6 | No BTC or USDT byte changes | every suite green; the `git diff --stat` in Design prints nothing | A5's mutations, which change balance records |
| B1 | The lint is on in each finished file, and only an `#[expect]` on the `match` keeps an arm | the probe family in `check/lints_deny.py` (CI: `ci.yml:107`), its host list grown by each slice. Each slice's test commit adds its hosts and fails, because those files have no `#![deny]` yet | Remove one host's `#![deny]` line: case bare passes, so the script fails |
| B2 | No kept `match` hides a nested `match` | the span check in `check/lints_deny.py`, on the real tree and on a planted nested probe | Put the `PilotEvent` match back inside `ledgers.rs:2784`'s `match` (slice 5): the check fails |
| B3 | No wildcard arm is left unlisted or unexpected in the finished files | CI's `cargo +1.96.0 clippy --workspace --all-targets --locked -- -D warnings` (`ci.yml:101`) | Put back any `_ =>` that the slice listed |
| B4 | A new variant fails the build at every listed `match` | rustc E0004, the compiler's own exhaustiveness check, needs no test of ours. B3 proves that no catch-all is left | — |

B1 to B3 rest on CI steps that fail hard if `cargo +1.96.0` or clippy is missing (`ci.yml:60-62`).

## Slices and order

Each slice is one pull request and green on its own. Its tests are committed first and fail, and
the code follows in a second commit. Sizes count changed lines, at one line per listed variant
(the worst case), plus the `_ =>` lines removed and about 2 lines per `#[expect]`.

1. **Part A** (A1 to A6): two functions (about 40 lines), ten sites down from 4 lines to about 1
   (about −30), row 3 (+3), `Holding::side` and `:1012-1015` (about 20), and `book/tests.rs`
   (about 200). About 300 lines.
2. **fbx-core, and fbx-journal `record.rs` and `kinds.rs`** (B1 to B3): `#![deny]` in fbx-core's
   `lib.rs` (0 arms) and at the top of the two module files. 9 arms listed (189 variants), 1
   `#[expect]`. The probe family and span check in `check/lints_deny.py` (about 100 lines; the
   script is 81 lines today, `wc -l < check/lints_deny.py`). Its README Verify row ("Lints stop
   a plain build", `README.md:481`) is reworded to name the wildcard lint. About 310 lines.
3. **fbx-journal `walk.rs` and `custody_kinds.rs`**: 18 arms listed (277 variants), 3
   `#[expect]`s. The module lines move to `lib.rs`, and the probe hosts become fbx-journal's
   `lib.rs`. About 310 lines.
4. **fbx-server `encoding4.rs`, `error.rs`, `writer.rs`, `book.rs` and `replay.rs`**: 35 arms
   listed (332 variants), 2 `#[expect]`s, one of them wrapped in a block (`book.rs:404`), 5
   module lines. About 385 lines.
5. **fbx-server `ledgers.rs` and `restore4.rs`**: 17 arms listed (225 variants), 6 + 3
   `#[expect]`s, `restore4.rs:329` wrapped in a block, and the `prepared_base` helper (about 12
   lines). The module lines move to `lib.rs`. About 290 lines.

Order: 1, 2, 3, 4, 5. Slice 4 comes after slice 1, which removes `book.rs`'s 10 `Asset` arms.
Slices 2 and 3 do not depend on slice 1.

## Out of scope

- The 24 arms under `tests/` (run 4) and fbx-api's 10. A crate attribute does not reach them, and
  the review's change 9 names three crates. One of the 24 has the same shape as the eleven:
  `tests/writer.rs:9110-9113` on main, the `held` closure of the fees test, books any asset that
  is not BTC as USDT in a test oracle (run 4's `tests/writer.rs:9144`, at 3906abd9).
- The 64 `_ =>` arms clippy cannot see (strings, integers, tuples, `Option`, guards), apart from
  row 3 and `Holding::side`. That includes the network-string paths and encoding 4's `fee_coin`
  in the second inventory table.
- A `check_user_asset(rail)` check for `deposit_credited` (row 11's gap): fbx-exchange #175. It
  narrows the record grammar, so `check/journal_lines.py` needs the same rule, and it gets its own
  plan.
- `restore4.rs:23-62`: `CUSTODY_KINDS` is a list of 38 kinds kept by hand. A kind left off it is
  not read back on restore, and no lint sees that. This is change 8's (one table of record kinds).
- Asset and market as data (review question 23).

## Open questions

1. **A `UserAsset { Btc, Usdt }` type in fbx-journal, with `TryFrom<Asset>`, in place of the
   unexpected-error arm?** It would put the gas-asset rule in the type, so rows 1 to 11 could not
   name ETH. But it touches `Kind`, `Settles` and the ledger maps, well past one slice.
   *Recommended: no, not now.* The two functions keep the rule in one place, and change 23 (asset
   as data) is where the type belongs.
2. **List the 12 kept record-kind `match`es too, and keep no `#[expect]` in production code?**
   That would make rule 3's span check needless. It costs 295 more variant lines (88 in
   fbx-journal, 207 in fbx-server), about one more slice. *Recommended: no for now.* A new kind at
   these 12 is refused before anything is written, or the snapshot is passed over. Rule 3's check
   keeps their bodies free of nested `match`es, and change 8 replaces them.
3. **Add a test at `:1333` and at `:1655` that asserts the moved balance?** Each would be a
   test-only pull request before slice 1, "slice 0". A test-only pull request has no code of its
   own to revert, so the named mutation, each site's swap, stands in for "fails without the
   code": the test must fail on main with that mutation and pass on main without it. *Recommended:
   yes, for `:1655`*: a removal when the account still holds free BTC, about 60 lines in
   `tests/writer.rs`. `:1333` is held by two tests, though neither reads a balance; one more test
   there is optional.

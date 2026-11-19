# Spec 1t: changes from the design review of 2026-11-18, part 2

Status: draft, revised after review round 1. This plan defines the design review's "Changes
before the pilot" 5 and 7. It changes no market rule, no record on the wire and no record kind.
Every line cited was read at c0aa8416, whose code is bb7d10c7's. Commands run from the repo root.

## Why

Three time reads in `fbx-api` skip the injected `Clock` (`crates/fbx-api/src/clock.rs:41`), so no
test can move them (issue #144; bug 5, #157). The binary tests lose the child's error output (three
ledger rows have no known cause) and race for ports. Tests hold 141 real sleep lines
(`grep -rnE '\bsleep\(' crates/*/tests | wc -l`), and no check reads them.

## 5. The faucet day and the two limiters read the service clock

### Every clock read in `crates/fbx-api/src`

Found with `grep -n 'Instant::now\|SystemTime::now' crates/fbx-api/src/*.rs` and
`grep -nE '\.elapsed\(\)|time::(timeout|sleep_until|interval)|\.timeout\(' crates/fbx-api/src/*.rs`
(28 lines, one in the test module), plus `service.rs:274` by reading.

| Read | What it reads | In this plan |
| --- | --- | --- |
| `http.rs:6478` `faucet_day(now_millis())` | `SystemTime`: the day in `FaucetCredit { day }` (`fbx-journal/src/record.rs:140`) | Yes |
| `http.rs:1599-1608` `withdrawal_limiter` on `sign_in::TokioClock` | tokio `Instant::now()` (`sign_in.rs:135-143`) | Yes |
| `sign_in.rs:237-244` `Buckets::new` on `TokioClock` | the same: address and wide-unit buckets | Yes |
| `sign_in.rs:291`, `:366`, `:401` | tokio `Instant`: the failure window (`:336`, `:371`, `:376`), a remembered cookie's age (`:306-308`, `:408`) | Yes |
| `http.rs:4634`, `:4807` | `SystemTime`: CSRF key end, signed request time | No |
| `auth.rs:596-598`; `main.rs:249-253`, `:939-945`, `:1013-1017` | lock-out retry gaps; start time; chrony probe deadlines | No |
| `clock.rs:208`, `:222`, `:262`, `:277`, `:294`, `:330` | `SystemClock` itself | No |
| `.elapsed()`: `clock.rs:317`, `:337`; `main.rs:1015` | feed freshness; `SystemClock::monotonic`; a log gap | No |
| `sleep_until` `auth.rs:609`, `clock.rs:355`; `timeout` `auth.rs:631`, `:928`, `chrony.rs:87`, `http.rs:250`, `:878`, `:1907`, `:4482`, `:4549`, `:4642`, `:4689`, `:5388`, `:6185`, `:6308`, `:6375`, `:6552`, `main.rs:1029`, `:1039`, `:1051`, `:1196`; `interval` `main.rs:957`, `:980`; reqwest `.timeout` `auth.rs:187`, `feed.rs:197` | bounds on a wait, retry gaps, poll cadence | No |
| `service.rs:274` `lease_acquired_elapsed()` | a std `Instant` beside the service's `mono` | No |

`MonoClock` (`http.rs:1151-1162`) already serves the per-account rate and key management. Every
limiter is built with `hashmap_with_clock` (`http.rs:1600`, `sign_in.rs:238-243`).

The failure window and cookie age go beyond #144, which names only the withdrawal limiter and
`Buckets`. They move anyway: leaving them would keep two clocks in one `Tables`.

### What changes

1. **Faucet day.** The handler (`http.rs:6478`) stops computing a day and sends
   `Request::Faucet(account, 0)`. The variant keeps its day (`fbx-server/src/writer.rs:54`) because
   replay rebuilds it from the record (`replay.rs:758`). Via `open_then` (`http.rs:5366-5391`) and
   `queued_write` (`:2997-2998`, `:3764`), `Service::handle` (`service.rs:1134`) sets the day to the
   UTC day of its own stamp `at` (`:1176`) before `writer.handle` (`:1178`). `faucet_day` and its
   unit test (`http.rs:6730`) move to `service.rs` and take `UtcMicros`. `FaucetCredit { day }` on
   the wire is unchanged; the day now matches its record's time. `last_stamp` resets per call
   (`service.rs:1136`), so after a wall step back the day can be earlier; `engine.rs:532` (`d >=
   day`) refuses it, as today.
2. **Withdrawal limiter.** The `withdrawal` field (`http.rs:1193`) takes `KeyManagement`'s type
   (`:1164-1169`); `withdrawal_limiter` takes `MonoClock(Arc::clone(&mono))`.
3. **Sign-in tables.** `auth::Holdings` (`auth.rs:107-120`) gains a required
   `fn monotonic(&self) -> Duration`, with no default. `App` returns `(self.state.mono)()`
   (`http.rs:5272`). `Tables::new(limits, secret)` (`sign_in.rs:255`) gains a `governor` clock over
   `monotonic`, which `with_transport` builds from `holdings` (`auth.rs:213`). `Entry::expires`
   and `Remembered::at` become `Duration`s on it. `TokioClock` goes.
4. **Test fakes.** `NoAccounts` (`tests/sign_in.rs:22`, a unit struct) and `Held`
   (`tests/auth.rs:76`) gain `started: tokio::time::Instant`, set when the test builds them;
   `monotonic` returns `started.elapsed()`, not a shared static from another runtime. The 19
   `start_paused` tests (`grep -c start_paused crates/fbx-api/tests/sign_in.rs`) keep their
   assertions. The 20th, `the_eviction_order_holds_no_more_than_the_remembered_cookies`
   (`sign_in.rs:468-476`), passes `Tables::new` a clock from an `Instant` it takes at its start.

## 7. Child error output, port 0, and sleeps under clippy

### (a) Waits on a child that hide its error output

Found with `grep -rnE 'Command::new\(' crates/*/tests crates/*/src`. `serving_through`
(`binary.rs:396-417`), `exit` (`:356-371`) and `exits_cleanly` (`:439-453`) show stderr. These do
not:

| Where | Today |
| --- | --- |
| `Exchange::wait_for(&self)`, `binary.rs:464-473`, 18 callers (`grep -c '\.wait_for(' crates/fbx-api/tests/binary.rs`) | never checks the child: "not within 10 s" |
| `watermark(addr)`, `:2741-2759`, polled by `launch_archived` (`:2797-2816`) | panics "the exchange listens" (`:2744`) |
| `check_records`, `:2761-2787` | returns code and stdout only |
| test bodies at `:571`, `:609` | `try_wait().is_none()`: "it waits, it does not exit" |

Settled: the `.status()` children (`binary.rs:431`, `:4258`, `tests/auth.rs:1610`,
`fbx-core/tests/clearing/vectors.rs:32`) reach the raw log, since libtest captures only "the output
of the print macros and panics" (github.com/rust-lang/rust, `library/std/src/io/stdio.rs:22`).

**Change.** `async fn died(&mut self) -> Option<String>` gives the exit status and stderr once the
child has exited. `wait_for` takes `&mut self` (all 18 callers bind `let mut x`) and calls `died`
on each poll and before it panics. `watermark` returns `None` when it cannot connect;
`launch_archived` takes `&mut Exchange` (callers `:2822`, `:2838`) and calls `died` on each poll.
The two test bodies assert `x.died().await` is `None`. `check_records` also returns stderr.

### (b) Port 0 and a printed address

`free_port` (`binary.rs:193-198`) drops its listener before the binary binds the port: a race.
`grep -c 'free_port()' crates/fbx-api/tests/binary.rs` prints 10: the definition and 9 uses.
`listeners::bind` (`listeners.rs:72-85`) binds in order and stops at the first error (`?` at
`:79`): `FBX_LISTEN` first (`main.rs:1185`), then `CUSTODY`, `OPERATOR`, `VERIFIER` as
`listener_settings` lists them (`main.rs:368-385`). It runs at `main.rs:1189`, after
`wait_for_trusted_clock` (`:1184`). Serve mode prints nothing on stdout.

**Binary.** After `bind`, one stdout line per listener: `listening <SETTING> <address>`.
`Bound.name` is `"FBX_LISTEN"` for the public listener (`main.rs:1185`) and a role such as
`"CUSTODY"` otherwise (`main.rs:368`); a role's line prints `FBX_{name}_LISTEN`, as `validate` does
(`internal_tls.rs:66-69`). The line uses `writeln!` and ignores its error: `println!` "Panics if
writing to io::stdout fails" (doc.rust-lang.org/std/macro.println.html), and a test may drop the
pipe. A failed bind prints none. `internal_tls::validate` (`:55-79`) skips a pair whose port is 0.

**Tests.** `spawn` (`binary.rs:218-228`) pipes stdout (today `Stdio::null()`, `:222`) and starts a
task that drains it to the end, filling one `watch<Option<SocketAddr>>` per `*_LISTEN` setting. The
`addr` field (`:202`, `:280`, `:310`) goes; `x.addr()` and `x.listening(name)` read the watches.
`serving_through` first waits for the watch, calling `died` on each poll, so a child refused at
start never fills it and `died` reports. Every respawn calls `Exchange::respawn`, which replaces
child and watches: `:353`, `:932`, `:951`, `:955`, `:1135`, `:1181`, `:1235`, `:1317` (`grep -c
'child = spawn(' crates/fbx-api/tests/binary.rs` prints 8). The pre-trust checks (`:569`, `:607`,
`:922`) assert the watch still holds `None`. Each `*_LISTEN` becomes `127.0.0.1:0` (`:280`, `:986`,
`:3060`, `:3443-3444`, `:3554-3556`; `:772` becomes `0.0.0.0:0`). `free_port` goes. The child at
`:1081`, refused before binding, keeps `Stdio::null()`.

### (c) Sleeps under clippy `disallowed-methods`

A root `clippy.toml` lists `tokio::time::sleep`, `tokio::time::sleep_until`, `std::thread::sleep`
and `std::thread::park_timeout`, each with the reason "wait for an event or move the test clock
(`ManualClock::advance`, `advance_lease_clock`)". CI runs clippy on all targets with
`-D warnings` (`ci.yml:101`); the lint's group, `style`, is denied (`Cargo.toml:34`).

Each site that keeps a real wait carries `#[expect(clippy::disallowed_methods, reason = "...")]`
on its function, the smallest item that holds it (`Cargo.toml:36` denies an allow without a
reason). The reason names what the wait stands for and any issue that will remove it ("#166: a
real lease lapse"). An `#[expect]` whose sleep is gone fails as `unfulfilled_lint_expectations`.
`check/timing_literals.py` does not change. No test wait moves into `fbx_budget`.

**Measured** (spike `spec1t-spike-clippy.md`, toolchain 1.96.0, the four paths above):

| Group | Count | Command |
| --- | --- | --- |
| Sites | 152: 142 in `tests/`, 10 in `src/` | `cargo +1.96.0 clippy --workspace --all-targets --locked --message-format=short -- --force-warn clippy::disallowed_methods`, `sort -u` of the `disallowed method` lines |
| Functions holding them | 140: `fbx-api` 116 (7 in `src`), `fbx-io` 13, `fbx-server` 10, `fbx-verifier` 1 | `python3 -I spec1t-count-fns.py . spec1t-spike-clippy-sites.txt` (review folder) |
| Lease waits | 34 lines in 31 functions | the same script over the sites on the lines `grep -rnE '\bsleep\(\s*(LEASE\|PAST_SHORT\|PAST_LEASE\|LEASE_GONE\|Duration::from_millis\(5_?500\))' crates/*/tests` prints |
| Without `--force-warn` | exit 101 at `fbx-io/src/db.rs:231` | the same |

Nine `src` sites are production waits. The tenth,
`fbx-verifier/src/verifier.rs:1140`, sits in a test module.

**Not caught:** a `timeout` over a never-ready future (13 `pending()` lines, `grep -rnE
'pending\(\)' crates/*/tests | wc -l`), `interval`, `recv_timeout`, and a literal passed to a helper
that sleeps, whose one `#[expect]` covers every caller (`slow_proxy(...,
Duration::from_millis(100))`, `fbx-server/tests/writer.rs:1843`). `timeout` is not listed: a bounded
wait for an event is the pattern we want (45 uses, `grep -rnE '\btimeout\(' crates/*/tests | wc
-l`).

## Not in this plan

- The CSRF and signed-request times (`http.rs:4634`, `:4807`): tests sign with wall time
  (`binary.rs:2731`).
- The other "No" rows; turning real waits into events (#166 starts with lease waits).
- A claim whose clock moves while queued: no seam holds a claim there.

## Existing tools considered

| Tool | What its docs say | Used |
| --- | --- | --- |
| `governor` 0.10.4 (`Cargo.lock:1432-1433`), docs.rs/governor/0.10.4/governor/clock/trait.Clock.html | "A time source used by rate limiters" | Yes, as `MonoClock` does |
| tokio 1.54.1 `TcpListener`, docs.rs/tokio/1.54.1/tokio/net/struct.TcpListener.html | "a port number of 0 will request that the OS assigns a port" | Yes |
| sonda-server 1.2.0, docs.rs/crate/sonda-server/1.2.0/source/tests/common/mod.rs | spawns with `--port 0`, parses the first stdout line `{"sonda_server":{"port":N}}` | Yes: a line |
| `port-file` 0.1.0, docs.rs/crate/port-file/latest | "Publish a server's bound socket address to a file" | No: a file to clean up |
| clippy `disallowed_methods`, clippy.rust-lang.org/master/index.html#disallowed_methods | "Denies the configured methods and functions in clippy.toml" | Yes, instead of a hand-made rule |

## Done when

Each test fails on the wrong build named. Change 5 rows use a `ManualClock`, tokio time unpaused.

| # | Claim | Test and how it runs | Wrong build that fails it |
| --- | --- | --- | --- |
| 5.1 | The faucet day is its record's day | `the_faucet_day_is_the_service_clocks_day` (`tests/http.rs`): set-up on a ticking clock (`:5236-5243`); `set_now` 10 s before today's UTC midnight, a step back as at `:7463`; a claim's `FaucetCredit.day` is yesterday, its record's time over `DAY_MICROS`; a second is `faucet_used`; `set_now` to midnight; a third is credited for today | Wall time: today |
| 5.2 | The withdrawal limit refills on the service clock | `the_withdrawal_limit_refills_on_the_service_clock` (`tests/http.rs`), as `:5234-5275`: `funded_withdrawal_fixture_with_rate` (`:7235`) with `rate` 1, which sets burst too (`:7324-7325`); 201, 429; `advance(59_999 ms)` 429; `advance(1 ms)` 201 | `TokioClock` |
| 5.3 | The address buckets refill on the holdings clock | `an_address_limit_refills_on_the_holdings_clock` (`tests/sign_in.rs`): limit 1, burst equal (`sign_in.rs:238`); `advance(59_999 ms)` refused; `advance(1 ms)` admitted | `TokioClock` |
| 5.4 | The failure window ends on the holdings clock | `a_failure_window_ends_on_the_holdings_clock` (`tests/sign_in.rs`) | `sign_in.rs:291`, `:366` |
| 5.5 | A remembered cookie ages on the holdings clock | `a_remembered_session_ages_on_the_holdings_clock` (`tests/sign_in.rs`) | `sign_in.rs:401` |
| 5.6 | `App`'s holdings clock is the service clock | `the_apps_holdings_clock_is_the_service_clock` (`tests/http.rs`): `advance(d)` moves `monotonic()` by exactly `d` | An impl on tokio time |
| 7.1 | Each wait on an exited binary shows its stderr | `a_wait_on_an_exited_binary_shows_its_error_output`: `FBX_LEASE_MS=0` (refused, `:798`); `wait_for`, `launch_archived` and a `died` assert each panic, in a spawned task, with `FBX_LEASE_MS` | Today's helpers |
| 7.2 | `check_records` gives back stderr | `check_records_gives_back_its_error_output`: no bucket, as `:2935` | Stdout only |
| 7.3 | The binary prints each address it bound | `a_binary_on_port_0_prints_each_address_it_bound`: `FBX_LISTEN` and `FBX_CUSTODY_LISTEN` on `127.0.0.1:0`; two lines, ports not 0, markets 200 on the first | No line; "must be distinct" |
| 7.4 | Port-0 pairs pass; equal fixed addresses are refused | extends `all_listener_addresses_must_be_distinct` (`internal_tls.rs:325`): public and a role on port 0 pass; each refusal says "must be distinct" | No skip; a skip of every pair |
| 7.5 | A failed bind prints no line | `a_server_that_cannot_listen_takes_no_lease_and_writes_nothing` (`binary.rs:1436`): `FBX_LISTEN=127.0.0.1:0`, `FBX_CUSTODY_LISTEN` on the taken port, bound after it; stderr names `CUSTODY`; stdout empty | Printing as each bind succeeds |
| 7.6 | A sleep without `#[expect]` fails clippy; so does a stale `#[expect]` | `check/sleep_lint_selftest.sh`, built as `check/timing_literals_selftest.sh`, run beside it (`ci.yml:149`): copies the tree (`lints_deny.py:56-57`), plants `crates/fbx-budget/tests/planted.rs`, runs `cargo +1.96.0 clippy -p fbx-budget --test planted --locked -- -D warnings`. A bare `std::thread::sleep` fails; with `#[expect]` it passes; an `#[expect]` with no sleep fails; the clean copy passes | No `clippy.toml` |

Also: `grep -rn TokioClock crates` and `grep -n free_port crates/fbx-api/tests/binary.rs` print
nothing; every suite stays green. CI's clippy proves the tokio paths: each `#[expect]` on a tokio
sleep is unfulfilled if its path does not match. No record on the wire changes:
`git diff --stat origin/main -- crates/fbx-journal check/journal_lines.py check/snapshot_encoding_*`
prints nothing.

## Slices and order

Each slice is one pull request. Tests that do not compile without their code go in the
failing-tests commit, before the code. An `#[expect]` is up to 4 lines after
rustfmt and is sized at 4.

1. Change 5, rows 5.1 to 5.6: about 380 lines.
2. Change 7a, rows 7.1 and 7.2: about 140 lines.
3. Change 7b, rows 7.3 to 7.5: about 280 lines: 8 respawns, 21 `.addr` uses
   (`grep -c '\.addr\b' crates/fbx-api/tests/binary.rs`), 9 `free_port` uses, 3 pre-trust checks,
   and a custody-settings helper from `:3021-3073`.
4. Change 7c: 140 attributes (about 560 lines), the file and the self-test exceed 600, so it
   splits by crate.
   - 4a: `clippy.toml`, row 7.6, and the 31 functions outside `fbx-api/tests`: about 230 lines.
     The 6 `fbx-api` test files with sites get
     `#![allow(clippy::disallowed_methods, reason = "spec 1t slice 4b")]`.
   - 4b: the 109 functions in `fbx-api/tests`; the 6 allows go: about 450 lines. Without the
     attributes, removing the allows makes clippy exit 101 (spike run 1).

Slice 4 goes last: it annotates `binary.rs` functions slices 2 and 3 change.

## Open questions

1. Not run: whether a claim after `set_now` needs `ticking` (`tests/http.rs:3013`), as the
   withdrawal at `:7464` does. Row 5.1 stays 10 s from midnight so 50 ms ticks cannot cross it.

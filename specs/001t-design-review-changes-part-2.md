# Spec 1t: changes from the design review of 2026-11-18, part 2

Status: draft, revised after review round 3. This plan defines the design review's "Changes
before the pilot" 5 and 7. It changes no market rule, no record on the wire and no record kind.
Every line cited was read at a3dbfff5, whose code is bb7d10c7's. Commands run from the repo root.

## Why

Three time reads in `fbx-api` skip the injected `Clock` (`crates/fbx-api/src/clock.rs:41`), so no
test can move them (issue #144; bug 5, #157). Binary tests lose the child's error output (three
ledger rows lack a cause) and race for ports. Tests hold 141 real sleep lines
(`grep -rnE '\bsleep\(' crates/*/tests | wc -l`), and no check reads them.

## 5. The faucet day and the two limiters read the service clock

### Every clock read in `crates/fbx-api/src`

Over `crates/fbx-api/src/*.rs`, `grep -n 'Instant::now\|SystemTime::now'` prints 18 lines,
`grep -nE '\.elapsed\(\)|time::(timeout|sleep_until|interval)|\.timeout\('` 28, and
`grep -n 'time::sleep('` 5, none in a test module. `service.rs:274` was found by reading.

| Read | What it reads | In this plan |
| --- | --- | --- |
| `http.rs:6478` `faucet_day(now_millis())` | `SystemTime` (`:5118-5122`): the day in `FaucetCredit { day }` (`fbx-journal/src/record.rs:140`) | Yes |
| `http.rs:1599-1608` `withdrawal_limiter` on `sign_in::TokioClock` | tokio `Instant::now()` (`sign_in.rs:135-143`) | Yes |
| `sign_in.rs:235-245` `Buckets::new` on `TokioClock` | the same: address and wide-unit buckets | Yes |
| `sign_in.rs:291`, `:366`, `:401` | tokio `Instant`: the failure window (`:336`, `:371`, `:376`), a remembered cookie's age (`:306-308`, `:408`) | Yes |
| `http.rs:4634`, `:4807` | `now_millis`: CSRF key end, signed request time | No |
| `auth.rs:596-598`; `main.rs:249-253`, `:939-945`, `:1013-1017` | lock-out retry gaps; start time; chrony probe deadlines | No |
| `clock.rs:208`, `:222`, `:262`, `:277`, `:294`, `:330` | `SystemClock` itself | No |
| `.elapsed()`: `clock.rs:317`, `:337`; `main.rs:1015` | feed freshness; `SystemClock::monotonic`; a log gap | No |
| The second grep's other 25 lines: `sleep_until` (`auth.rs:609`, `clock.rs:355`), `timeout`, `interval`, reqwest `.timeout` | bounds on a wait, retry gaps, poll cadence | No |
| `sleep` `http.rs:6181`, `:6304`, `:6371`; `main.rs:950`, `:1019` | poll gaps; chrony and launch-wait cadence | No |
| `service.rs:274` `lease_acquired_elapsed()` | a std `Instant` beside the service's `mono` | No |

`MonoClock` (`http.rs:1151-1162`) already serves the per-account rate and key management. The
failure window and cookie age go beyond #144; they move so one `Tables` has one clock.

### What changes

1. **Faucet day.** The handler (`http.rs:6478`) sends `Request::Faucet(account, 0)`; the variant
   keeps its day (`fbx-server/src/writer.rs:54`) for replay (`replay.rs:758`). Via `open_then`
   (`http.rs:5366-5391`) and `queued_write` (`:2997-2998`, `:3764`), `Service::handle`
   (`service.rs:1134`) sets the day from its stamp `at` (`:1176`) before `writer.handle`
   (`:1178`), with the existing `utc_day` (`fbx-server/src/ledgers.rs:812-815`). It becomes
   `pub` in `pub use ledgers::{..}` (`fbx-server/src/lib.rs:16-20`), with `#[must_use]`.
   Its `u64` becomes the variant's `u32` as in `faucet_day` (`http.rs:6491`).
   `faucet_day` (`:6488-6492`) and `DAY_MICROS` (`:54`; `grep -c DAY_MICROS
   crates/fbx-api/src/http.rs` prints 2) go. Their unit test (`http.rs:6729-6746`) moves to
   `ledgers.rs`'s tests (`:4492-4493`) on `utc_day`. `last_stamp` resets per call
   (`service.rs:1136`); a day earlier after a wall step back is refused by `engine.rs:532`
   (`d >= day`), as today.
2. **Withdrawal limiter.** The `withdrawal` field (`http.rs:1193`) takes `KeyManagement`'s type
   (`:1164-1169`); `withdrawal_limiter` takes `MonoClock(Arc::clone(&mono))`.
3. **Sign-in tables.** `auth::Holdings` (`auth.rs:107-120`) gains a required
   `fn monotonic(&self) -> Duration`. `App` returns `(self.state.mono)()` (`http.rs:5272`).
   `Tables::new(limits, secret)` (`sign_in.rs:255`) gains a `governor` clock over `monotonic`,
   which `with_transport` builds from `holdings` (`auth.rs:213`). `Entry::expires` and
   `Remembered::at` become `Duration`s on it. `TokioClock` goes.
4. **Existing test fakes.** `NoAccounts` (`tests/sign_in.rs:22`) and `Held` (`tests/auth.rs:76`)
   gain `started: tokio::time::Instant` for `monotonic` (`started.elapsed()`). The 19
   `start_paused` tests (`grep -c start_paused crates/fbx-api/tests/sign_in.rs`) keep their
   assertions; the 20th (`src/sign_in.rs:468-476`) gives `Tables::new` a clock from its own
   `Instant`. Like `TokioClock`, they read tokio time; rows 5.3 to 5.5 tell the clocks apart.
5. **A fake on the service clock.** Rows 5.3 to 5.5 use `OnClock(Arc<ManualClock>)` in
   `tests/sign_in.rs`: `holds_account` answers `Ok(false)` as `NoAccounts` does (`:29`);
   `monotonic` is the `ManualClock`'s (`clock.rs:157-159`).

## 7. Child error output, port 0, and sleeps under clippy

### (a) Waits on a child that hide its error output

From `grep -rnE 'Command::new\(' crates/*/tests crates/*/src`: `serving_through`
(`binary.rs:396-417`), `exit` (`:356-371`) and `exits_cleanly` (`:439-453`) show stderr; these do
not:

| Where | Today |
| --- | --- |
| `Exchange::wait_for(&self)`, `binary.rs:464-473`, 18 callers (`grep -c '\.wait_for(' crates/fbx-api/tests/binary.rs`) | never checks the child: "not within 10 s" |
| `watermark(addr)`, `:2741-2759`, polled by `launch_archived` (`:2797-2816`) | panics "the exchange listens" (`:2744`) |
| `check_records`, `:2761-2787` | returns code and stdout only |
| test bodies `:571`, `:609` | `try_wait().is_none()` |

**Change.** `async fn died(&mut self) -> Option<String>` gives the exit status and stderr once the
child has exited, or the status alone when a test has taken stderr (`:587`, before `:613` and
`:615`), where `exit`'s `.expect("stderr")` (`:366`) would panic. `wait_for` takes `&mut self`
(all 18 callers bind `let mut x`) and calls `died` on each poll and before it panics. `watermark`
returns `None` when it cannot connect; `launch_archived` takes `&mut Exchange` (callers `:2822`,
`:2838`) and calls `died` on each poll. The two test bodies assert `x.died().await` is `None`.
`check_records` also returns stderr. When `wait_for` or `launch_archived` runs out with the child
still alive, it kills the child, waits for it, and puts `died`'s report in its panic. `watermark`
also returns `None` on a failed write, a failed read or an empty answer; a non-empty body that is
not JSON still panics.

### (b) Port 0 and a printed address

`free_port` (`binary.rs:193-198`) drops its listener before the binary binds: a race. `grep -c
'free_port()' crates/fbx-api/tests/binary.rs` prints 10: the definition and 9 uses.
`listeners::bind` (`listeners.rs:72-85`) binds in order and stops at the first error (`?` at
`:79`): `FBX_LISTEN` first (`main.rs:1185`), then `CUSTODY`, `OPERATOR`, `VERIFIER`
(`main.rs:368-385`), at `main.rs:1189`. Serve mode prints nothing to stdout.

**Binary.** After `bind`, one stdout line per listener: `listening <SETTING> <address>`.
`Bound.name` is `"FBX_LISTEN"` (`main.rs:1185`) or a role such as `"CUSTODY"` (`main.rs:368`),
printed as `FBX_{name}_LISTEN` (as `internal_tls.rs:66-69`). The line uses
`writeln!` and ignores its error: `println!` panics on a failed write
(doc.rust-lang.org/std/macro.println.html). A failed bind prints none. `internal_tls::validate`
(`:55-79`) skips a pair whose port is 0.

**Production.** Any `*_LISTEN` on port 0 is refused when `FBX_ENVIRONMENT` is `production`: a
free port there is one the front, the firewall and the peers cannot reach. The refusal names the
setting and port 0. It sits in `run`, after the loopback check and before `archive_store`, so no
bucket is read first. `production_refuses_minio_and_any_custom_s3_endpoint` is refused later, in
`archive_store`; it gets a fixed `FBX_LISTEN` port that is never bound, so this refusal does not
mask it. `local` and `certification` keep port 0. The `//!` docs in `main.rs` name the printed
line and say that port 0 picks a free port and is refused in production.

**Tests.** `spawn` (`binary.rs:218-228`) pipes stdout (today `Stdio::null()`, `:222`) and starts a
task that drains it to the end, keeps each line, and fills one `watch<Option<SocketAddr>>` per
`*_LISTEN` setting. The `addr` field (`:202`, `:280`, `:310`) goes. `x.addr()` and
`x.listening(name)` (`&mut self`, as `died`) return the announced address once the watch holds
it; only while they wait do they call `died`, and panic with a dead child's report. The wait is
bounded as `serving_through` is today (300 polls of 100 ms, `:397`, `:416`): when it runs out they
kill the child and panic with "never announced {name}" and `died`'s report, so a child that lives
but never prints fails its test, not the CI job's time limit. `serving_through` reads `announced`
inside its own 300-poll loop.
`x.announced(name)` (`&self`) reads the watch without waiting. `post_faucet(&self)` (`:373-374`),
the only `&self` helper reading the address, uses it: `None` while empty. No `&self` helper turns
`&mut`. Every respawn calls `Exchange::respawn`, which replaces child and watches: `:353`,
`:932`, `:951`, `:955`, `:1135`, `:1181`, `:1235`, `:1317` (`grep -c 'child = spawn('
crates/fbx-api/tests/binary.rs` prints 8). The pre-trust checks (`:569`, `:607`, `:922`) assert
`announced("FBX_LISTEN")` is `None` (`bind` follows `wait_for_trusted_clock`,
`main.rs:1184-1189`). Each `*_LISTEN` becomes `127.0.0.1:0` (`:280`, `:986`, `:3060`,
`:3443-3444`, `:3554-3556`; `:772` becomes `0.0.0.0:0`). `free_port` goes.

`VerifierSetup`'s three address fields (`:3529-3531`, set at `:3612-3616`) go. The 19
`(custody|operator|verifier).port()` uses (`grep -cE '(custody|operator|verifier)\.port\(\)'
crates/fbx-api/tests/binary.rs`), read `x.listening(..)` instead of dialling port 0. Six sit in two
helpers that get only `&VerifierSetup` (`:3963`, `:4029`): their caller (`:4118-4119`) reads the
three addresses after `x.serving()` and passes them in.

The child at `:1080` is refused before binding and keeps `Stdio::null()` (`:1084`).

### (c) Sleeps under clippy `disallowed-methods`

A root `clippy.toml` lists `tokio::time::sleep`, `tokio::time::sleep_until`, `std::thread::sleep`
and `std::thread::park_timeout`, each with the reason "wait for an event or move the test clock
(`ManualClock::advance`, `advance_lease_clock`)". CI runs clippy on all targets with
`-D warnings` (`ci.yml:101`); the lint's group, `style`, is denied (`Cargo.toml:34`), so spike
run 1 failed at `fbx-io/src/db.rs:231` with no flag.

Each kept wait carries `#[expect(clippy::disallowed_methods, reason = "...")]` on its own
statement: lint levels are lexical, so one on the function would pass a later sleep. Spike
part 2 (`fbx-io/tests/archive.rs:501`) measured each case row 7.6 replays; no reason is an error
(`Cargo.toml:36`); fmt keeps the attribute on its own line, and splits it over four lines when
its arguments pass 70 columns (`attr_fn_like_width`): at slice 4, 120 sites take four lines and
33 take one. Of the 33, 31 fit in 70 columns and 2 sit in statements rustfmt leaves as written
(`tests/http.rs:6918`, `fbx-server/tests/writer.rs:12279`). `too_many_lines` counts those lines, so a reason may be cut to fit one. The reason names what the wait stands for and any issue that removes it.

`#[allow]` is denied for the workspace (`clippy::allow_attributes`, `Cargo.toml:37`), so
`#[expect]` with a reason is the only way to keep a sleep: an `#[allow]` is never unfulfilled
and covers every later sleep in its scope. Clippy also runs over libs and bins without
dev-dependencies (`cargo +1.96.0 clippy --workspace --lib --bins --locked -- -D warnings`, beside
`ci.yml:101`). With `--all-targets`, each crate's dev-dependency on itself turns `test-util` on in
every lib build (`fbx-api/Cargo.toml:50`, `fbx-io/Cargo.toml:25`), so only that step lints code
under `#[cfg(not(feature = "test-util"))]` (`fbx-io/src/lib.rs:10`, `fbx-api/src/http.rs:4530`).
`check/timing_literals.py` does not change; no wait moves into `fbx_budget`.

An attribute on a macro call does nothing: on `select!` it is an "unused attribute" and the sleep
is still flagged (spike part 3, case F). So a sleep inside any macro call moves to a `let` just
before it, the `#[expect]` sits on that `let`, and the macro polls the binding (case G:
clean). Never on the enclosing `loop`: it would pass a later sleep. The odd forms:

| Site | Form | The `#[expect]` goes on |
| --- | --- | --- |
| `tests/http.rs:7678`, `:7726` | a `select!` arm in a `loop` (`:7675-7676`, `:7723-7724`) | `let tick = tokio::time::sleep(fbx_budget::TICK);` before the `select!`; the arm is `() = tick => {}` |
| `tests/http.rs:6782` | `let waiting = async { loop { .. } };`, polled by the `select!` at `:6783` | that `let`, outside the macro; it holds one sleep |
| `tests/http.rs:3143`, `:14378`, `:14453`, `:14683`; `tests/service.rs:1775`, `:1870` | in an `async` block in the function call `axum::routing::get(..)` (`:3142`); `ticking(&clock, sleep(..)).await;`; four lines | that statement |

**Measured** (spike `spec1t-spike-clippy.md`, toolchain 1.96.0, the four paths above; sites
measured again at slice 4's base, `4c6ae954`, where `tests/binary.rs` holds 18, one more than the
spike):

| Group | Count | Command |
| --- | --- | --- |
| Sites, one `#[expect]` each | 153: 143 in `tests/`, 10 in `src/` | `cargo +1.96.0 clippy --workspace --all-targets --locked --message-format=short -- --force-warn clippy::disallowed_methods`, `sort -u` of the `disallowed method` lines |
| Lease waits among them | 34 lines | `grep -rnE '\bsleep\(\s*(LEASE\|PAST_SHORT\|PAST_LEASE\|LEASE_GONE\|Duration::from_millis\(5_?500\))' crates/*/tests \| wc -l` |

`--force-warn` overrides `#[expect]`, so it counts every site. Nine `src` sites are production
waits; `fbx-verifier/src/verifier.rs:1140` is in a test module.

**Not caught:** a `timeout` over a never-ready future (13 lines, `grep -rnE 'pending\(\)'
crates/*/tests | wc -l`), `interval`, `recv_timeout`, and a literal passed to a sleeping helper
(`slow_proxy`, `fbx-server/tests/writer.rs:1843`; `ticking`, `tests/http.rs:3018`). `timeout`
stays: a bounded wait for an event is wanted (45 uses, `grep -rnE '\btimeout\('
crates/*/tests | wc -l`).

## Not in this plan

- The CSRF and signed-request times (`http.rs:4634`, `:4807`): tests sign with wall time
  (`binary.rs:2731`).
- The other "No" rows; real waits into events (#166, lease waits first).
- A claim whose clock moves while queued: no seam holds one.

## Existing tools considered

| Tool | What its docs say | Used |
| --- | --- | --- |
| `governor` 0.10.4 (`Cargo.lock:1432-1433`), docs.rs/governor/0.10.4/governor/clock/trait.Clock.html | "A time source used by rate limiters" | Yes |
| tokio 1.54.1 `TcpListener`, docs.rs/tokio/1.54.1/tokio/net/struct.TcpListener.html | "a port number of 0 will request that the OS assigns a port" | Yes |
| sonda-server 1.2.0, docs.rs/crate/sonda-server/1.2.0/source/tests/common/mod.rs | spawns with `--port 0`, parses the first stdout line | Yes: a line |
| `port-file` 0.1.0, docs.rs/crate/port-file/latest | "Publish a server's bound socket address to a file" | No: a file to clean up |
| clippy `disallowed_methods`, clippy.rust-lang.org/master/index.html#disallowed_methods | "Denies the configured methods and functions in clippy.toml" | Yes |

## Done when

Each test fails on the wrong build named. Change 5 rows move a `ManualClock`; tokio time runs
unpaused, never advanced.

| # | Claim | Test and how it runs | Wrong build that fails it |
| --- | --- | --- | --- |
| 5.1 | The faucet day is its record's day | `the_faucet_day_is_the_service_clocks_day` (`tests/http.rs`): set-up ticking (`:5236-5243`); `set_now` 10 min before UTC midnight; a claim under `ticking` (`:3013`) credits yesterday; an unticked second is `faucet_used`; `set_now` to midnight; a ticked third credits today. A credit's answer waits for its archive (`http.rs:3936-3937`), made only in `step` (`service.rs:1109-1117`) once monotonic time passes `next_wake` (`http.rs:2542-2549`); a refusal writes nothing. 10 min outlasts any claim's ticks (`:3018-3019`). `set_now` moves the wall clock alone (`clock.rs:136-138`); with hourly seals (`:493`) `seal` stays `Idle` | Wall time: today |
| 5.2 | The withdrawal limit refills on the service clock | `the_withdrawal_limit_refills_on_the_service_clock` (`tests/http.rs`): `funded_withdrawal_fixture_with_rate` (`:7235`), `rate` 1 and burst 1 (`:7324-7325`). Bodies: `withdrawal("0.01")` (`:7330-7331`), `client_id` 1, 2, 3 (a repeat is 200, `:7427-7428`; `0.05` spends the day, `:7416-7434`). The first, under `ticking` (`:3013-3026`): 201. Clock still: the second is 429 (`http.rs:5680-5690`), before `st.send` (`:5732`). `advance(WITHDRAWAL_WINDOW)` (`fbx-budget/src/lib.rs:114`), then `app.journal_head()` waits one loop turn: the handler's wedge check (`gate_answer`, `http.rs:2393`) answers 503 while the last beat is over `WEDGED` old, and the advance ages it by 60 s. The third, ticked: 201. No `Opening`: 60 s holds at most one hourly seal (`:493`), `Behind` needs `next < latest` (`service.rs:1795`), and the woken loop (`http.rs:2566`) steps with catch-up and archives (`service.rs:1109-1111`) before any command (`:2541-2552`); the lease is on real time (`fbx-server/src/writer.rs:1132`) | `TokioClock`: no real minute passed, so 429 |
| 5.3 | The address buckets refill on the holdings clock | `an_address_limit_refills_on_the_holdings_clock` (`tests/sign_in.rs`): limit 1, burst equal (`sign_in.rs:238`); admitted, refused; `advance(59_999 ms)` refused; `advance(1 ms)` admitted (exact: only the test moves the clock) | `TokioClock` |
| 5.4 | The failure window ends on the holdings clock | `a_failure_window_ends_on_the_holdings_clock` (`tests/sign_in.rs`): wrong passwords to the limit, as `:403`; refused; `advance(SIGN_IN_WINDOW)`; admitted | `sign_in.rs:291`, `:366` |
| 5.5 | A remembered cookie ages on the holdings clock | `a_remembered_session_ages_on_the_holdings_clock` (`tests/sign_in.rs`): `advance(SIGN_IN_WINDOW)` first, so the old clock (near zero) and the new one differ by a minute; remember; `advance` 1 ms under `KRATOS_SESSION_LIFESPAN`, the TOTP step finds it; `advance(1 ms)`, 401 as `:818` | `sign_in.rs:401` |
| 5.6 | `App`'s holdings clock is the service clock | `the_apps_holdings_clock_is_the_service_clock` (`tests/http.rs`): `advance(d)` moves `monotonic()` by `d` | Tokio time |
| 7.1 | Each wait on an exited binary shows its stderr | `a_wait_on_an_exited_binary_shows_its_error_output`: `FBX_LEASE_MS=0` (refused, `:798`); `wait_for`, `launch_archived` and a `died` assert each panic in a spawned task (slice 2); `addr()` joins them in slice 3, where part (b) first makes it a method (`addr` is a field today, `:202`); with stderr taken, `died` gives the status | Today's helpers |
| 7.2 | `check_records` gives back stderr | `check_records_gives_back_its_error_output`: an empty bucket (`main.rs:186`) | Stdout only |
| 7.2a | A wait that runs out on a live binary shows its exit and stderr | `a_wait_that_runs_out_on_a_live_binary_shows_its_error_output` | Today's `wait_for`: no kill, no report |
| 7.3 | The binary prints each address it bound | `a_binary_on_port_0_prints_each_address_it_bound`: `FBX_LISTEN` and `FBX_CUSTODY_LISTEN` on `127.0.0.1:0`; two lines, ports not 0, markets 200 on the first | No line; "must be distinct" |
| 7.4 | Port-0 pairs pass; equal fixed addresses are refused | extends `all_listener_addresses_must_be_distinct` (`internal_tls.rs:325`): public and a role on port 0 pass; each refusal says "must be distinct" | No skip; a skip of every pair |
| 7.4a | Production refuses a listener on port 0 | `production_refuses_a_listener_on_port_0` (`tests/binary.rs`): with the pilot settings, `FBX_LISTEN` on `127.0.0.1:0` is refused, and so is `FBX_CUSTODY_LISTEN` on port 0 beside a fixed `FBX_LISTEN`; each refusal, read through `died`, names its setting and port 0. With both on port 0, `certification` and `local` serve and print ports that are not 0 | No refusal |
| 7.5 | A failed bind prints no line | extends `a_server_that_cannot_listen_takes_no_lease_and_writes_nothing` (`binary.rs:1436`): `FBX_LISTEN=127.0.0.1:0`, full custody settings (a helper from `:3021-3073`; a partial set is refused before `bind`, `main.rs:401-405`), `FBX_CUSTODY_LISTEN` on the taken port. Stderr holds `CUSTODY {taken}:` (`listeners.rs:79`); no stdout line, asserted after the drain task has ended (its `JoinHandle`), since `exit()` returns when the child is reaped (`:356-371`), before the pipe is read out; lease and journal asserts stay. The same settings then start on a free custody port and print the custody line, so the row cannot pass on a binary that prints nothing; the first, `FBX_LISTEN` taken-port case stays | Printing as each bind succeeds; printing nothing |
| 7.6 | Clippy fails each unannotated sleep and each bad `#[expect]` | `check/sleep_lint_selftest.sh`, beside `check/timing_literals_selftest.sh` (`ci.yml:151`): copies the tree (`lints_deny.py:56-57`), writes `crates/fbx-budget/tests/planted.rs`, runs `cargo +1.96.0 clippy -p fbx-budget --test planted --locked -- -D warnings`. `fbx-budget` has no dependencies, so plants use `std::thread::sleep` and start with `#![doc = ".."]` (`Cargo.toml:20`). One plant at a time: a bare sleep fails; one under a statement `#[expect]` with a reason passes; that plus a second bare sleep fails; an `#[expect]` over no sleep fails (an error once denied, spike part 3, case C2; under CI's real flags); one with no reason fails. Each failure names its lint; the clean copy passes | No `clippy.toml` |
| 7.6a | An `#[allow]` cannot keep a sleep, and clippy lints the shipped features | `check/sleep_lint_selftest.sh`: a plant `#[allow(clippy::disallowed_methods, reason = "a planted kept wait")]` over a sleep fails and names `-D clippy::allow-attributes`; `check/lints_deny.py` lists `clippy::allow_attributes`; CI runs `cargo +1.96.0 clippy --workspace --lib --bins --locked -- -D warnings` after the `--all-targets` step (`ci.yml:101`), and a sleep planted under `#[cfg(not(feature = "test-util"))]` (`fbx-io/src/lib.rs:10`) passes the old step and fails the new one | `allow_attributes` not denied; only the `--all-targets` step |

Also: `grep -rn TokioClock crates` and `grep -n free_port crates/fbx-api/tests/binary.rs` print
nothing; every suite stays green. CI's clippy proves the tokio paths: an `#[expect]` whose path
does not match is unfulfilled. `git diff --stat origin/main -- crates/fbx-journal
check/journal_lines.py check/snapshot_encoding_*` prints nothing.

## Slices and order

Each slice is one pull request. Tests that do not compile without their code go in the
failing-tests commit, before the code.

1. Change 5, rows 5.1 to 5.6: about 400 lines.
2. Change 7a, rows 7.1 and 7.2: about 150 lines.
3. Change 7b, rows 7.3 to 7.5: about 360 lines: 8 respawns, 21 `.addr` uses
   (`grep -c '\.addr\b' crates/fbx-api/tests/binary.rs`), 19 `.port()` uses, 9 `free_port` uses,
   3 pre-trust checks, a custody-settings helper from `:3021-3073`, and the `addr()` case of
   row 7.1's test.
4. Change 7c, row 7.6: 153 attributes in 513 lines (33 of one line, 120 of four), two `let tick`
   lines and their two arms; `clippy.toml`, 6; the self-test, 49; 574 lines in all (`git diff
   --shortstat 4c6ae954 128b57f4`). One change, so it does not split.
   `clippy.toml` and the attributes share a commit.

Slice 4 goes last: it annotates `binary.rs` sleeps that slices 2 and 3 change or add.

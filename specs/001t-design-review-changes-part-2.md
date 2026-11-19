# Spec 1t: changes from the design review of 2026-11-18, part 2

Status: draft. This plan defines the design review's "Changes before the pilot" 5 and 7. It changes
no market rule, no record on the wire and no record kind. Every line cited was read at bb7d10c7,
which holds spec 1s section 3's code (draft #165). Commands run from the repo root.

## Why

Three time reads in `fbx-api` skip the injected `Clock` (`crates/fbx-api/src/clock.rs:41`), so no
test can move them (issue #144; bug 5, #157). The binary tests lose the child's error output (three
ledger rows have no known cause) and race for ports. Tests hold 141 real sleep lines
(`grep -rnE '\bsleep\(' crates/*/tests | wc -l`), and `check/timing_literals.py:82` scans
`crates/*/src` only.

## 5. The faucet day and the two limiters read the service clock

### Every wall-clock read in `crates/fbx-api/src`

Found with `grep -n 'Instant::now\|SystemTime::now' crates/fbx-api/src/*.rs`.

| Read | What it reads | In this plan |
| --- | --- | --- |
| `http.rs:6478` `faucet_day(now_millis())`, `now_millis` at `:5118-5122` | `SystemTime`: the day in `FaucetCredit { day }` (`fbx-journal/src/record.rs:140`) | Yes |
| `http.rs:1599-1608` `withdrawal_limiter` on `sign_in::TokioClock` | tokio `Instant::now()` (`sign_in.rs:135-143`) | Yes |
| `sign_in.rs:237-244` `Buckets::new` on `TokioClock` | the same: address and wide-unit buckets | Yes |
| `sign_in.rs:291`, `:366`, `:401` | tokio `Instant`: the failure window (`:336`, `:371`, `:376`), a remembered cookie's age (`:306-308`, `:408`) | Yes |
| `http.rs:4634` (`csrf_ok`), `:4807` (`signing::precheck`) | `SystemTime`: the old CSRF key's end, a signed request's timestamp | No |
| `auth.rs:596-598`; `main.rs:249-253`, `:939-945`, `:1013-1017` | lock-out retry gaps; start time; chrony probe deadlines | No |
| `clock.rs:208`, `:222`, `:262`, `:277`, `:294`, `:330` | `SystemClock` itself | No |

The per-account rate and the key-management limiter already use the service clock: `MonoClock`
(`http.rs:1151-1162`) wraps `mono` (`:1983`), used at `:2025-2032` and `:4569-4585`.

### What changes

1. **Faucet day.** `AppState` gains `utc: Arc<dyn Fn() -> UtcMicros + Send + Sync>`, built from
   the clock beside `mono` (`http.rs:1981-1983`). The handler passes `utc().get() / 1_000` to
   `faucet_day`, so the function and its unit test (`:6730`) stay. In production
   `SystemClock::now` (`clock.rs:329-334`) reads the same `SystemTime` as `now_millis`, and
   `DAY_MICROS` is a multiple of 1,000, so the day is the same number.
2. **Withdrawal limiter.** The `withdrawal` field (`http.rs:1193`) takes `KeyManagement`'s type
   (`:1164-1169`); `withdrawal_limiter` takes `MonoClock(Arc::clone(&mono))`.
3. **Sign-in tables.** `auth::Holdings` (`auth.rs:108-120`) gains a required
   `fn monotonic(&self) -> Duration`. It has no default, so nothing falls back to tokio's clock.
   `App` returns `(self.state.mono)()` (`http.rs:5272`). `Tables::new` (`sign_in.rs:255`) takes it
   as a `governor` clock. `Entry::expires` and `Remembered::at` become `Duration`s on it.
   `TokioClock` goes.
4. The test fakes `NoAccounts` (`tests/sign_in.rs:24`) and `Held` (`tests/auth.rs:78`) implement
   `monotonic` from tokio's clock, so the 19 `start_paused` tests
   (`grep -c start_paused crates/fbx-api/tests/sign_in.rs`) keep their assertions and `advance`
   calls.

## 7. Child error output, port 0, and sleeps in the timing gate

### (a) Helpers that wait on a child

Found with `grep -rnE 'Command::new\(' crates/*/tests crates/*/src`. `serving_through`
(`binary.rs:396-417`, since 10b4424b), `exit` (`:356-371`) and `exits_cleanly` (`:439-453`) show
stderr. These do not:

| Helper | Today |
| --- | --- |
| `Exchange::wait_for`, `binary.rs:464-473` | never checks the child: "not within 10 s" |
| `launch_archived` with `watermark`, `binary.rs:2741-2816` | "the exchange listens", no stderr |
| `check_records`, `binary.rs:2761-2787` | returns code and stdout only |
| `try_wait().is_none()` asserts, `binary.rs:571`, `:609` | "it waits, it does not exit" |

The `.status()` children (`binary.rs:431`, `:4258`, `tests/auth.rs:1610`,
`fbx-core/tests/clearing/vectors.rs:32`) inherit stderr. Not confirmed: that libtest leaves an
inherited child's stderr in the log. `install_command_with` (`:1477`) and `key_command` (`:1879`)
return the whole `Output`.

**Change.** `Exchange::died(&mut self) -> Option<String>` gives the exit status and stderr once the
child has exited. Every helper above calls it on each poll and before it panics. `check_records`
also returns stderr.

### (b) Port 0 and a printed address

`free_port` (`binary.rs:193-198`) drops its listener before the binary binds the port: a race.
`grep -c 'free_port()' crates/fbx-api/tests/binary.rs` prints 10: the definition and 9 uses. The
binary binds in `listeners::bind` (`listeners.rs:72-85`) at `main.rs:1189`, after
`wait_for_trusted_clock` (`:1184`), and prints nothing in serve mode.

**Change.** Once every listener is bound, the binary prints one stdout line per listener,
`listening <SETTING> <address>` (for example `listening FBX_LISTEN 127.0.0.1:41234`), from
`local_addr`. If any bind fails it prints none. `internal_tls::validate` (`internal_tls.rs:64-79`)
refuses equal addresses. It now skips a pair whose port is 0. Tests pipe stdout (today
`Stdio::null()`, `binary.rs:222`), set every `*_LISTEN` to `127.0.0.1:0`, and read the lines.
`free_port` goes. The pre-trust tests (`binary.rs:562`, `:585`) assert that no line has come yet.

### (c) Sleeps in tests count in the timing gate

**Rule, decided from the code alone.** In a `.rs` file under `crates/*/tests`, a call to `sleep(`,
`sleep_until(` or `thread::sleep(` passes only if:

1. every name in its argument is an `fbx_budget::` constant (integer factors and methods between
   such constants allowed); or
2. it is in a test marked `#[tokio::test(start_paused = true)]`; or
3. it is in a `wake_at` inside an `impl Clock for` block; or
4. it is in a fault helper named in the gate's `FAULT_HELPERS` set (file, function), which injects
   a delay at a real boundary. A listed helper that no longer exists fails the gate.

The gate keeps no count and no list of lines. A new sleep with a literal or a test-local constant
fails.

**Measured today:**

| Group | Lines | Command or place |
| --- | --- | --- |
| All `sleep(` | 141 | `grep -rnE '\bsleep\(' crates/*/tests \| wc -l` |
| Clause 1 | 42 | 41 from `grep -rnE '\bsleep\(fbx_budget::[A-Z0-9_]+( \* [0-9]+)?\)' crates/*/tests \| wc -l`, plus `tests/http.rs:3295` |
| Clause 2 | 3 | `tests/chrony.rs:241`, `:250`, `:265` |
| Clause 4 | 4 | `proxy` `tests/service.rs:1663`; `slow_proxy` and `slow_puts` `fbx-server/tests/writer.rs:1785`, `:1987`; `send` `tests/auth.rs:1075` |
| Break the rule | 92 | the 100 lines `grep -rnE '\bsleep\(' crates/*/tests \| grep -vE 'sleep\(fbx_budget::[A-Z0-9_]+( \* [0-9]+)?\)'` prints, less the 8 above |
| `sleep_until(` | 1 | `tests/service.rs:1699`, `RealClock::wake_at`: clause 3 |

**The 92 lines** are few enough to convert in one slice. Each literal becomes an `fbx_budget`
constant **of the same value**, named for what it waits for, so the gate passes on landing. Naming
a wait does not remove its race. The follow-up issue "test sleeps become events" starts with the 34
lease-lapse lines
(`grep -rnE '\bsleep\(\s*(LEASE|PAST_SHORT|PAST_LEASE|LEASE_GONE|Duration::from_millis\(5_?500\))' crates/*/tests | wc -l`),
which can use `fbx_test_db::advance_lease_clock` (spec 1s section 1; `binary.rs:351`).

## Not in this plan

- The CSRF and signed-request times (`http.rs:4634`, `:4807`). Tests sign with wall time
  (`binary.rs:2731`), so this is a follow-up.
- The other "No" rows above, and the 8 sleeps in `crates/*/src`, which the gate already reads.
- Turning "sleep, then assert nothing happened" into a wait for a log line.

## Existing tools considered

| Tool | What its docs say | Used |
| --- | --- | --- |
| `governor` 0.10.4 (`Cargo.lock:1432-1433`), `clock::Clock`, docs.rs/governor/0.10.4/governor/clock/trait.Clock.html | "A time source used by rate limiters"; one method, `now` | Yes, as `MonoClock` already does. Not `FakeRelativeClock`: the service clock is the seam |
| tokio 1.54.1 `TcpListener`, docs.rs/tokio/1.54.1/tokio/net/struct.TcpListener.html | "a port number of 0 will request that the OS assigns a port"; `local_addr` finds it | Yes |
| Announce line or port file: sonda-server tests (docs.rs/crate/sonda-server/1.2.0/source/tests/common/mod.rs), `port-file` (docs.rs/crate/port-file/latest) | Seen in search results only: **unconfirmed** | A line: one pipe, no file to clean up |

## Done when

Each test fails on the wrong build named. Change 5 rows use a `ManualClock` on unpaused tokio time.
Change 7 rows wait for events: a child's exit, a printed line.

| # | Claim | Test and how it runs | Wrong build that fails it |
| --- | --- | --- | --- |
| 5.1 | The faucet day is the service clock's UTC day | `the_faucet_day_is_the_service_clocks_day` (`tests/http.rs`): clock 1 ms before a UTC midnight two days ahead; a claim's `FaucetCredit.day` is that day; a second is `faucet_used`; `advance(1 ms)`; a third is credited for the next day | Wall time: today's day |
| 5.2 | The withdrawal limit refills on the service clock | `the_withdrawal_limit_refills_on_the_service_clock` (`tests/http.rs`), as `the_key_management_limit_refills` (`:5234-5275`): burst 1 at 600 a minute; `sleep(fbx_budget::TICK * 3)` gives 429; `advance(99 ms)` 429; `advance(1 ms)` 201 | `TokioClock`: 150 ms of real time refills |
| 5.3 | The address buckets refill on the holdings clock | `an_address_limit_refills_on_the_holdings_clock` (`tests/sign_in.rs`), `Holdings` over a `ManualClock`, the same steps | `TokioClock` |
| 5.4 | The failure window ends on the holdings clock | `a_failure_window_ends_on_the_holdings_clock` (`tests/sign_in.rs`) | `sign_in.rs:291`, `:366` |
| 5.5 | A remembered cookie ages on the holdings clock | `a_remembered_session_ages_on_the_holdings_clock` (`tests/sign_in.rs`) | `sign_in.rs:401` |
| 5.6 | `App`'s holdings clock is the service clock | `the_apps_holdings_clock_is_the_service_clock` (`tests/http.rs`): `advance(d)` moves `monotonic()` by exactly `d` | An impl on tokio time |
| 7.1 | Each wait on an exited binary shows its stderr | `a_wait_on_an_exited_binary_shows_its_error_output` (`tests/binary.rs`): `FBX_LEASE_MS=0`, refused at start (as `:792` uses it); `wait_for`, `launch_archived` and the `try_wait` assert each run in a spawned task; each panic holds `FBX_LEASE_MS` | Today's helpers |
| 7.2 | `check_records` gives back stderr | `check_records_gives_back_its_error_output`: no bucket, as `:2935` | Stdout only |
| 7.3 | The binary prints each address it bound on port 0 | `a_binary_on_port_0_prints_each_address_it_bound`: `FBX_LISTEN` and `FBX_CUSTODY_LISTEN` both `127.0.0.1:0`; two lines, ports not 0, markets 200 on the first | No line; "must be distinct" |
| 7.4 | Two equal fixed addresses are still refused | `two_listeners_on_one_fixed_port_are_refused`; no test covers it today (`grep -rn 'must be distinct' crates/fbx-api/tests` prints nothing) | A `validate` that skips every pair |
| 7.5 | A failed bind prints no line | `a_server_that_cannot_listen_takes_no_lease_and_writes_nothing` (`:1437`) also asserts empty stdout | Printing as each bind succeeds |
| 7.6 | A new sleep in a test fails the gate | `check/timing_literals_selftest.sh` plants in `crates/x/tests/t.rs`: a literal, a local constant, `sleep_until`, `thread::sleep` fail; clauses 1 to 4 pass; a removed listed helper fails | `timing_literals.py:82` scans `src` only |

Also: `python3 check/timing_literals.py` exits 0; `grep -rn TokioClock crates` prints nothing;
`grep -c free_port crates/fbx-api/tests/binary.rs` prints 0; every suite stays green. No record
on the wire changes:
`git diff --stat origin/main -- crates/fbx-journal check/journal_lines.py check/snapshot_encoding_*`
prints nothing.

## Slices and order

Each slice is one pull request, failing tests committed before code.

1. Change 5, rows 5.1 to 5.6: about 350 lines.
2. Change 7a, rows 7.1 and 7.2: about 120 lines.
3. Change 7b, rows 7.3 to 7.5, and the 9 `free_port` uses: about 300 lines.
4. Change 7c, row 7.6, the 92 converted lines and their constants: about 300 lines. It goes last
   because it rewrites `binary.rs` lines that slices 2 and 3 touch. New sleeps in slices 1 to 3
   name `fbx_budget` constants.

## Open questions

1. Owner: section 5 item 4's set-up lines and slice 4's 92 renamed lengths change no assertion
   and cannot fail without their code. Do they break "every test a PR touches must fail without
   its code"?
2. Owner: may test-only waits live in `fbx-budget`, say in a `wait` module?
3. Unconfirmed: that `App::start` accepts a `ManualClock` two days ahead of the database. If not,
   row 5.1 starts 1 ms before the next UTC midnight. The third claim still fails the wrong build.

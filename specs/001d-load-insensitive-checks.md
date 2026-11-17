# Spec 1d: checks that do not depend on the box's load

Status: draft, from issue #27 (tier B). It changes no market rule.

## Why

Two tests have failed on a loaded 4-core box and never in CI. A check that fails under load
proves nothing about the code; it proves the box was busy. Each claim moves to a test that
measures the claim and nothing else.

## 1. A slow `chronyc` read

The claim (spec 1 Records 7, `fbx-budget`'s `CHRONY_READ_BOUND`): a `chronyc` read that answers
inside 500 ms is a reading, and one that takes longer is `Unavailable`, never a fault of the
clock's own.

- `fbx_api::chrony::read_within_bound(read)` holds the bound over any reader: a future that
  gives the tracking line or a `ChronyError`. `read_chronyc` runs the command through it.
- The claim is tested under a paused tokio clock with an injected reader
  (`crates/fbx-api/tests/chrony.rs`): reads of 0, 320 and 499 ms are readings; 501, 600 and
  30,000 ms are `Unavailable`; a failed or unreadable answer inside the bound keeps its own error.
  No real time passes, so no load can change the outcome.
- The binary test keeps only the wiring: with the stub `chronyc` in `slow` mode (a 100 ms
  pause, leaving 400 ms of the bound for two shell spawns) the exchange keeps sealing. It no
  longer claims that 320 ms of sleep plus a shell spawn finish inside 500 ms of real time.

## 2. The bucket-outage lease

`a_bucket_outage_does_not_lose_the_lease` (`crates/fbx-api/tests/service.rs`) walks 35 steps with
real 200 ms sleeps against a real database lease. It stays as it is for now and is the open
half of issue #27; it needs a lease the test can pause, which is spec 2's.

## 3. What a clock fed by `chronyc` does with a read (issue #78)

Two tests check wiring, not the bound: a check reads `chronyc` now, not a minute-old reading,
and a failed read is a fault at once. They ran the stub `chronyc` inside the real 500 ms bound,
so a loaded runner's spawn alone could red them. `SystemClock::read_bound` sets the bound a
chronyc-fed clock holds each read to; the server keeps `CHRONY_READ_BOUND`. The two tests set a
minute. A third test proves the setting is held: a stub read of 100 ms against a 10 ms bound is
a fault, and load can only make that read slower.

## 4. The API's database bound (issue #81)

Every database call a request makes is bounded by `LOOKUP_BOUND` (2.5 s). HTTP tests of other
behaviour ran inside that real bound, so a loaded runner could turn a slow call into 503
`unavailable` and red a test that checks something else (CI run 42767752702 redded two). The
bound is an `AppConfig` setting, `lookup_bound`; the server sets `LOOKUP_BOUND`. The HTTP tests
run with a minute, and the two tests of the bound itself, a key store and an API journal that
stop answering, set `LOOKUP_BOUND` and still answer `unavailable` within 4 s. A third proves
the setting is held: with a minute's bound, a silent key store is still being waited on at
twice `LOOKUP_BOUND`, and load can only make an answer later.

## 5. A smoke step that stops names itself

`check/docker_smoke.sh` runs under `set -e`. A command whose exit stops it, outside a `must` or
an explicit `FAIL` test, stopped it silently: CI run 43829436756 on main ended in exit 124 a
timeout's length after the stack started, with no line saying which of the dozen 30 s calls it
was. A red run must say what failed, or the only next step is a blind rerun.

- The script traps `ERR` with `errtrace` on. A command that stops the script prints
  `FAIL: docker_smoke.sh line N (called from L…) exited C: <command>` before the cleanup's log
  dump, where `<command>` is the line's text as written, never its expanded values, `L…` are the
  lines of the calls that led to it (`BASH_LINENO`, ending in 0 at the top level), and the exit
  status stays `C`. A function called directly (`mc …`) stops inside it, so its line alone
  would not say which call failed; the called-from lines do. Inside `$(…)` the caller's
  assignment prints its own line too.
- Commands whose failure the script already handles (`|| …`, `if`, `!`, a background job)
  print nothing, so a passing run prints no `FAIL` line.
- `check/docker_smoke_selftest.sh` proves it without a stack: a stand-in `docker` that answers
  every call but times out (exit 124) on `compose exec`. The smoke must exit 124 and print the
  `FAIL` line of the `pg` call, called from its caller's line, and the caller's own, each with
  the command unexpanded.

## 6. The storage setup's second run (issue #102)

`docker_smoke.sh` ran the storage setup a second time with `compose run --rm storage` under a
120 s bound, and on the m93p-4 runner it failed at that bound (CI runs 43913129829 and
43958210385, and the earlier runs in #102). The setup was not slow. The runner's Docker journal
shows the one-shot container started, ran its five `mc` calls in under 3 s and exited
(12:18:14 to 12:18:17 local time in run 43958210385); `compose run` then did not return until
the bound killed it 110 s later. The calls each print their time, and all were 0 to 2 s. That
runner keeps its Docker data on a 7,200 rpm laptop disk with IO pressure near 80% and its swap
mostly full, so a container's create and teardown can take minutes. A local measurement on the
same laptop disk agrees. Without other load, 30 second runs took 4.4 to 5.0 s. Under a steady
direct-IO writer, 15 took 13 to 20 s: the `mc` calls took 0 to 5 s, and the container's create
and exit took the rest, up to 13 s and 11 s. Under the same writer, the same setup run with
`compose exec` in the running minio container took 1.2 to 6.9 s in 10 runs. MinIO's IAM changes
did not slow the next call.

- The setup is one script, `deploy/minio/storage-setup.sh`, built into the minio image as
  `/usr/local/bin/fbx-storage-setup`. The `storage` service runs it, so a deploy is unchanged.
- The smoke's later runs execute the same script inside the running minio container
  (`compose exec`), with `storage.env` on stdin, so they create and remove no container. The
  first run is still the `storage` service, inside `compose up`.
- Each `mc` call in the script has its own bound, 30 s (`FBX_MC_BOUND_S` may lower it, for the
  selftest). A call past it stops the setup with `storage: mc <call> did not answer within N s`.
  Nothing is retried: a write that timed out may have landed, so the next run reads the state
  again.
- `check/storage_setup_selftest.sh` proves the bound without MinIO. A stand-in `mc` that hangs on
  one call must stop the script with its own failure and the bound's line naming that call,
  made once and last. A stand-in that answers every call must leave the script passing. The
  selftest sets no deadline of its own beyond a 120 s guard against a hang.

## Verify

| Claim | Command | Pass |
|---|---|---|
| The bound holds over an injected reader under a paused clock; a chronyc-fed clock holds its own bound (section 3) | `cargo test --locked -p fbx-api --test chrony` | `18 passed`, exit 0 |
| A slow stub `chronyc` still feeds the exchange's clock | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test binary a_chronyc_that_answers_slowly` | `1 passed`, exit 0 |
| A smoke step that stops names its line and command (section 5) | `check/docker_smoke_selftest.sh` | `PASS`, exit 0 |
| A stalled `mc` call stops the storage setup within its bound, naming it, and is not retried (section 6) | `check/storage_setup_selftest.sh` | `PASS`, exit 0 |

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

## Verify

| Claim | Command | Pass |
|---|---|---|
| The bound holds over an injected reader under a paused clock | `cargo test --locked -p fbx-api --test chrony` | `17 passed`, exit 0 |
| A slow stub `chronyc` still feeds the exchange's clock | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test binary a_chronyc_that_answers_slowly` | `1 passed`, exit 0 |

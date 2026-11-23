# Spec 1w: the test MinIO keeps a new bucket's Object Lock

Status: draft plan; fixes #179. Evidence: `~/claude/fbx-next/design-review-2026-11-18/`
(`flake179-diagnosis.md`, `flake179-race.sh`, `fix179-*.txt`).

## Goal

A bucket made with Object Lock always takes its lock configuration in the test MinIO. The lock
PUT after a lock-enabled create never gets a 409, however often buckets are listed at the same
time. Every test run, local or CI, uses only that MinIO build.

## Why

Run 44657386053 failed at `binary.rs:113`. The create with Object Lock passed, then
`put_object_lock_configuration` got `409 InvalidBucketState`. The cause is a lost update in
MinIO's bucket metadata cache, at `MINIO_COMMIT` 9e49d5e7:

1. `MakeBucket` (`cmd/erasure-server-pool.go` 854-905) makes the bucket's volume, saves
   `.metadata.bin` with the lock config (897), then stores it in the cache with `Set` (901).
2. `ListBuckets` (2169-2180) calls `CreatedAt`, and so `GetConfig`, for every bucket
   (`cmd/bucket-metadata-sys.go` 363).
3. On a cache miss, `GetConfig` (458-494) loads from disk. `loadBucketMetadata`
   (`cmd/bucket-metadata.go` 219-262) gives empty metadata, with no error, when
   `.metadata.bin` is not there yet. `GetConfig` then stores what it read without looking again
   (line 490).
4. So a list that reads the new bucket before its metadata is saved, and stores after `Set`,
   overwrites the locked metadata. The lock PUT then finds no lock config and returns 409
   (`cmd/bucket-handlers.go` 1826-1829). The cache stays wrong until a restart.

In CI the reader is MinIO's own data scanner, which lists buckets once a minute
(`cmd/data-scanner.go` 56, 172). Our code never lists buckets.

## Build or buy

- MinIO is archived upstream. `GetConfig` on master is the same as at 9e49d5e7, so there is no
  fix to pick up, and no upstream report of this race was found.
- Production uses AWS S3. MinIO is only a test stand-in, so a small patch on the test build is
  enough.
- A maintained S3 server with Object Lock, to replace MinIO, is a later question for the owner
  (Open 2).

## Measured

- Diagnosis (`flake179-diagnosis.md`), 2400 creates in all: no ListBuckets clients, 0 of 1200
  failed; with 4 ListBuckets loops, 5 of 1200 failed, each with the CI body.
- This plan, the check's shape on the unpatched binary (`fix179-measure.txt`):
  - 5000 creates, buckets kept: 5 failed, 215 s. ListBuckets grows with the bucket count, so the
    run slows down and the early buckets fail most.
  - Each bucket deleted after its lock PUT: 64 of 2000, then 35, 25, 32, 43 and 36 of 1000; about
    50 s per 1000 on this box, at load 6-7. In all, 235 of 7000 (3.4%).
  - The patched binary, same shape: 0 of 1000.
- Builds: the unpatched source rebuilt on 2026-11-23 with a fresh Go cache gives sha256
  `41e0fe57…`, the same as `~/.local/bin/minio` built on 2026-11-05. Two patched builds, from
  two source folders with two fresh caches, both give `ac0e948b…`. So the build is reproducible,
  and a pinned sha256 of the binary proves the patch.

Not measured: the race rate on the CI runner, the scanner's timing in run 44657386053, and other
`GetConfig` callers one by one (the patch covers them all).

## Design

1. `check/minio-getconfig-race.patch` changes line 490 to store only if the bucket is still
   absent; else it returns what is cached. `Set` and `save`, which must replace metadata, do not
   change.
2. `check/minio_lock_race.sh` starts its own MinIO from the binary `check/test_env.sh` uses
   (`MINIO_BIN`, else `~/.local/bin/minio`), on a free port with data in `/dev/shm`. Beside 4
   ListBuckets loops, it runs 1000 lock-enabled creates, each followed by the lock PUT and a
   delete. It fails on any create or PUT other than 200, and on a delete other than 204. A trap
   stops MinIO and the loops by pid and removes the data. It fails hard if a tool or the binary
   is missing. It has no random input.
3. N = 1000. Every run so far failed at least 2.5% of creates. At 1.5%, a clean run of 1000 on
   the unpatched binary has probability e^-15, below 10^-6. It takes about 50 s here.
4. `check/test_env.sh` and `check/ci_tools.sh` refuse a binary whose sha256 is not the pinned
   patched one (`MINIO_SHA256` in `ci.yml`). `ci_tools.sh` rebuilds when its cached binary does
   not match, applies the patch, and fails if the result does not match. It puts `MINIO_BIN` in
   `GITHUB_ENV`, so CI's `test_env.sh` uses the binary CI built.
5. The race check is a one-line step in `ci.yml` and a README Verify row. The build commands in
   `crates/fbx-io/README.md` apply the patch and name the sha256.

## Checks

| # | Claim (check) | Fails without |
| --- | --- | --- |
| 1 | 1000 lock-enabled creates beside 4 ListBuckets loops all get 200 (`minio_lock_race.sh`) | The patch |
| 2 | `test_env.sh` refuses the unpatched binary and names the README | The sha256 check |
| 3 | `ci_tools.sh` rebuilds a cached unpatched binary, and fails if its build does not match | The sha256 check |
| 4 | The race check leaves no MinIO, loop or data folder, also when stopped by TERM | The trap |

## Done when

- Check 1 passes 3 times in a row on the patched binary, with run times, and fails on the
  unpatched one.
- With the unpatched binary put back, `test_env.sh` refuses it.
- `cargo test -p fbx-api --test binary` passes on `test_env.sh`.
- `ci_jobs.py`, `ci_jobs_selftest.py`, `repodocs.py check`, `timing_literals.py` and
  `shellcheck` on the new script exit 0.
- CI is green on the pull request.

## Out of scope

- Flake #173, a real-time poll bound with another cause.
- Slowing the scanner (`MINIO_SCANNER_SPEED`): a longer wait, not a fix.

## Open

1. The first CI run after merge rebuilds MinIO on the runner, about 4 min. If the runner's build
   does not give the pinned sha256, `ci_tools.sh` fails and prints the sha it got.
2. Replace MinIO with a maintained S3 server that has Object Lock: the owner's call.
3. The race rate on the CI runner is not measured. If the check is ever clean on an unpatched
   build there, raise N.

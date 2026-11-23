# Spec 1w: the test MinIO keeps a new bucket's Object Lock

Status: draft plan, review round 1 answered; fixes #179. Evidence: `~/claude/fbx-next/design-review-2026-11-18/`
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
   (`cmd/bucket-handlers.go` 1826-1829). The cache stays wrong until the 15-minute refresh or a
   restart.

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
- This plan, on the unpatched binary:
  - 5000 creates, buckets kept (`fix179-measure-5000.txt`): 5 failed, 215 s, the failures at
    buckets 145 to 2117. ListBuckets grows with the bucket count, so the run slows down.
  - Each bucket deleted after its lock PUT (`fix179-measure.txt`): 35, 25, 32, 43 and 36 of 1000,
    about 50 s each on this box, at load 6-7. In all, 171 of 5000 (3.4%). Then 39 of 1000
    (`fix179-fail.txt`) and 28 of 1000 (`fix179-wrong-build.txt`).
  - The patched binary, same shape: 0 of 1000, three times (`fix179-pass.txt`).
- Builds (`fix179-builds-r0.txt`): the unpatched source rebuilt with a fresh Go cache gives sha256
  `41e0fe57…`, the same as `~/.local/bin/minio` built on 2026-11-05. Two patched builds, from
  two source folders with two fresh caches, both give `ac0e948b…`. So the build is reproducible,
  and a pinned sha256 of the binary proves the patch. Round 1 repeats the two clean builds with
  the build settings made explicit (`fix179-r1-builds.txt`).

Not measured: the race rate on the CI runner, the scanner's timing in run 44657386053, and other
`GetConfig` callers one by one (the patch covers them all).

Delete, then a create of the same name, at 9e49d5e7: `DeleteBucketHandler` calls
`globalNotificationSys.DeleteBucketMetadata` (`cmd/bucket-handlers.go` 1766), which calls
`globalBucketMetadataSys.Remove` (`cmd/notification.go` 531). `Remove` deletes the map entry and
forgets the load in flight (`cmd/bucket-metadata-sys.go` 64-72). So a new bucket of an old name
starts with no entry, and `MakeBucket`'s `Set` replaces any entry a late reader stored in between.
The patch needs no change for this. Our tests use random bucket names anyway.

## Design

1. `check/minio-getconfig-race.patch` changes line 490 to store only if the bucket is still
   absent; else it returns what is cached. `Set` and `save`, which must replace metadata, do not
   change.
2. `check/minio_lock_race.sh` starts its own MinIO from the binary `check/test_env.sh` uses
   (`MINIO_BIN`, else `~/.local/bin/minio`), on a free port with data in `/dev/shm`. Beside 4
   ListBuckets loops, it runs 1000 lock-enabled creates, each followed by the lock PUT and a
   delete. It fails on any create or PUT other than 200, and on a delete other than 204. The
   loops are bash arithmetic, and it fails unless all 1000 creates ran. Each lister counts its
   ListBuckets 200s; it fails if a lister died or got none, and the PASS line prints the count.
   It fails hard if a tool or the binary is missing. It has no random input.
3. Clean-up: the listers start under `set -m`, so each has its own process group in the step's
   session. The trap (EXIT, INT, TERM) kills each group, so a curl in flight dies too, then MinIO,
   then removes the data. Not `setsid`: a new session would leave CI's step session
   (`check/ci_step_shell.sh`, spec 1u part 2) and escape a cancel.
4. N = 1000, from a model, not a proof. The model assumes each create fails on its own, at a
   fixed rate. Every run here failed at least 2.5% of creates. At 1.5%, a clean run of 1000 on the
   unpatched binary would have probability e^-15, below 10^-6. Timing and load change the rate,
   and the CI rate is not measured (Open 3). It takes about 50 s here. A forced interleaving would
   give a deterministic check, but it needs a second MinIO patch that holds `MakeBucket` between
   its steps; that is test-only code inside MinIO, so it is not done.
5. `check/test_env.sh` refuses a binary whose sha256 is not the pinned patched one. The MinIO part
   of `check/ci_tools.sh` moves to `check/ci_minio_build.sh`, so a self-test can run it with
   stand-in `git` and `go`. It keeps the binary at `$FBX_CI_TOOLS/minio/<first 16 hex of
   MINIO_SHA256>/minio`, a path only this pin uses. An older branch's job still checks and
   rebuilds `bin/minio`, so it can neither take nor replace this one. The file keeps the name
   `minio`, which `ci_minio_stop.sh` matches. It rebuilds when the file there does not match,
   applies the patch, and fails if the result does not match. `ci_tools.sh` puts that path in
   `GITHUB_ENV` as `MINIO_BIN`, and CI's MinIO step and `test_env.sh` start `$MINIO_BIN`.
6. The build fails unless `go version` is `go$GO_VERSION`. It sets `GOFLAGS=`, `GOEXPERIMENT=`,
   `CGO_ENABLED=0`, `GOOS=linux`, `GOARCH=amd64`, `GOAMD64=v1` and `-trimpath` itself. The
   README recipe does the same.
7. The race check is a one-line step in `ci.yml`, its self-tests run with the spec checks, and
   one README Verify row covers them. The build commands in `crates/fbx-io/README.md` apply the
   patch and name the sha256.

## Checks

| # | Claim (check) | Fails without |
| --- | --- | --- |
| 1 | 1000 lock-enabled creates beside 4 ListBuckets loops all get 200 (`minio_lock_race.sh`) | The patch |
| 2 | `test_env.sh` refuses the unpatched binary and names the README | The sha256 check |
| 3 | `ci_minio_build.sh` rebuilds a file at its path that does not match, and fails if its build does not match (`ci_minio_build_selftest.sh`) | The sha256 check |
| 4 | The race check leaves no MinIO, curl, loop or data folder when stopped by TERM mid-run (`minio_lock_race_selftest.sh`, a stand-in MinIO whose lists hang) | Process groups |
| 5 | A stand-in MinIO that answers every list with 503 fails the race check (same) | Lister counts |
| 6 | A `seq` that fails for `1 1000`: a PASS means the stand-in saw 1000 lock-enabled creates (same) | Arithmetic loops and the done count |
| 7 | An unpatched `bin/minio` left by an older branch is not used; `MINIO_BIN` is the pinned path (`ci_minio_build_selftest.sh`) | The pinned path |
| 8 | A `go` that is not `go$GO_VERSION` fails the build; a caller's `GOFLAGS` and `GOEXPERIMENT` do not reach it (same) | The version check and explicit settings |

## Done when

- Check 1 passes 3 times in a row on the patched binary, with run times, and fails on the
  unpatched one.
- With the unpatched binary put back, `test_env.sh` refuses it.
- `cargo test -p fbx-api --test binary` passes on `test_env.sh`.
- `minio_lock_race_selftest.sh` and `ci_minio_build_selftest.sh` print `PASS`, and each fails
  on the code before round 1.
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

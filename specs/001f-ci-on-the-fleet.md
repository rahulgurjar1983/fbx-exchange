# Spec 1f: CI runs on the fleet

Status: approved by Rahul on 2026-11-09 (its three Open items as recommended). It changes no
market rule and no product code.

## Why

Since 2026-11-08 GitHub has started no job on its own runners for this repo: every job ends in
seconds with no steps and the annotation "The job was not started because recent account
payments have failed or your spending limit needs to be increased". Eight pull requests are
reviewed and waiting, and none can merge without a green `check`.

Rahul approved two self-hosted runners for this repo on 2026-11-07 (`fbx-exchange-m93p-3` and
`fbx-exchange-m93p-4`, labels `self-hosted`, `Linux`, `X64`, `fbx-heavy`), and self-hosted jobs
are not billed. Both CI jobs move to them.

Since 2026-11-27 both jobs run on the HP DL380 server `fbx-exchange-dl380-1` (labels `self-hosted`,
`Linux`, `X64`, `dl380`), so the m93p boxes can be switched off. Its setup is in
`~/claude/fbx-next/dl380-usb/RUNNERS.md`. The `fbx-heavy` label stays on the runners but no job
asks for it.

## 1. Where the jobs run

- `check` and `docker-smoke` run on `[self-hosted, dl380]`. Each box has one fbx-exchange
  runner, so one fbx-exchange job runs on a box at a time, and the `check` job's fixed ports
  (PostgreSQL on 127.0.0.1:55432, MinIO on 127.0.0.1:9100) cannot collide with another of ours.
- Each box also runs the stopped FBatchEx project's runner, as the same user, and that project's
  old dev containers. Both are stopped since 2026-11-09 (Open item 2, approved). This repo keeps
  its own Cargo, rustup and tool homes, and MinIO's binary, under `~/.cache/fbx-ci`, so a
  FBatchEx job using its own paths does not replace one of our tools.
- The boxes run Linux Mint 22.3. Some `setup-*` actions refuse a platform that is not a GitHub
  image (`ruby/setup-ruby` did on these boxes in August), and `setup-python` installs only the
  builds made for GitHub's images, so no job uses a `*/setup-*` action. No job uses a cache
  action either: the boxes keep what a cache would (the Cargo target, the tool downloads), and a
  cache restored across branches would carry one branch's files into another's run. Every
  action is pinned to a full commit SHA, and every image (a `docker://` step, a service, a job
  container) to a digest.
- `check/ci_jobs.py` holds these rules for every workflow file (`.yml` or `.yaml`) and every local
  composite action, matching action names without regard to case and refusing any action whose
  name holds `cache`; its self-test refuses 22 planted breaches.

## 2. The tools

`check/ci_tools.sh` provisions what the `setup-*` actions did, into the runner's own
`~/.cache/fbx-ci`, and fails hard on any mismatch or failed download:

| Tool | Pin | Check |
|---|---|---|
| uv | 0.13.5 | the release tarball's SHA-256, `f68d291c…928f`, matched to the release's own `.sha256` file; the kept tarball is checked again and unpacked afresh every job |
| Python | 3.14.9, installed by uv | uv's own hash for each CPython build; the venv's `python3 --version` |
| cogapp, PyYAML, markdown-it-py, mdurl | 3.6.0, 6.0.3, 4.0.0, 0.1.2 | every file by SHA-256 in `check/ci-requirements.txt` (made by `uv pip compile --generate-hashes --python-version 3.14 --python-platform x86_64-unknown-linux-gnu`), installed with `--require-hashes` into a fresh venv each job |
| Node.js | 24.14.0, for `check/try_page_selftest.py`, which runs the page's own ES-module `sign.js` | the linux-x64 tarball's SHA-256 from nodejs.org's `SHASUMS256.txt`, `dbf5b866…d355`; the unpacked `node --version`, and again in the spec checks step, so a runner's own older node is never used |
| Go | 1.24.13, only to build MinIO | the tarball's SHA-256 from go.dev, `1fc94b57…d730` |
| MinIO | release 2025-10-15, commit `9e49d5e7…84a`, kept at `~/.cache/fbx-ci/bin/minio` | the clone's `HEAD` equals the commit, and the binary carries `vcs.revision` of it |

Python moves from 3.14.10 to 3.14.9: under uv 0.13.5, `uv python list --all-versions
--only-downloads` offers 3.14.9 as its newest 3.14 build. Both are patch releases of one minor
version; if a check depended on the difference, the fleet run would show it. Rust comes from
`dtolnay/rust-toolchain` as before, which installs rustup when it is missing. Downloads retry on
GitHub's intermittent 504s for up to 15 minutes: the first fleet run met nine 504s in a row over
45 seconds from GitHub's release downloads. A download is kept on the box once its hash checks,
so only a box's first run depends on it.

The Cargo target directory is kept between jobs on a box so a run compiles only what changed:
`~/.cache/fbx-ci/target-main` for pushes to `main` and `~/.cache/fbx-ci/target-pr` for pull
requests, so a well-behaved pull request's build does not write what `main`'s run reuses (section
4 says what a hostile one could do). Each is emptied when it passes 40 GB, checked once a day. Jobs
on one box run one at a time, so two trees never share a target at once.

## 3. Cleanup

A cancelled run (`cancel-in-progress`) can stop a step before its own cleanup. So each job runs
`check/ci_cleanup.sh` first, and again as its last step with `if: always()`, which runs after a
cancel too. It takes down every Compose project started from this repo's checkout (found by
Compose's working-directory label), removes every test database `check/test_env.sh` or
`check/pg_ready.py` started from this checkout (labelled `fbx.test-env.root=<this checkout>`), and
stops this job's MinIO. It touches nothing else on the box: another checkout's test databases and
FBatchEx's containers stay as they are. It fails, not passes, when Docker cannot be queried.

## 4. What a pull request can reach

A pull request's code runs on the box as the runner's user, with Docker, which is as good as root
on the box. It can change anything a later run reuses, `main`'s included: both Cargo targets, the
Rust toolchains under `~/.cache/fbx-ci/rustup`, the Cargo registry and the `cargo-audit`,
`cargo-deny`, `cargo-hack` and `cargo-udeps` binaries under `~/.cache/fbx-ci/cargo`, the Python
and MinIO under `~/.cache/fbx-ci`, the runner's own files and token, and the stopped FBatchEx
runner (same user). So a hostile pull request could make a later `main` run pass falsely, for
example by swapping `cargo-deny` for a script that prints its passing lines. Only the uv tarball
and the Python packages are checked again every job. This is accepted for now: the repo is private
and only its collaborators open pull requests, which is trust a collaborator already has, since
they can push to a branch. A runner user of its own, or a fresh runner per job, would close it
(Open item 3).

## 5. What the first fleet runs found

The fleet's boxes are slower than GitHub's, and three races hidden by speed showed:
- The Compose stack's PostgreSQL health check passed against the image's first-boot init server
  (carried here so this pull request's own smoke can pass). `check/pg_ready.py` asks the
  server that first answers over TCP for its process id, and fails unless it is the real server's
  (the second ready line in the log), not the init server's. The CI job's own PostgreSQL service
  probes over TCP too.
- The binary tests' `serving()` helper required the first answer from `/v1/markets` to be 200. A
  restart after a killed writer starts in a records outage until it archives what that writer
  left (spec 1 Records 3), and journals the seals it missed, so a slower box answers 503
  `records_unavailable` or `resuming` first. The one test that restarts after a killed writer and
  then waits to serve now waits through those two codes, for up to 30 s, and fails on any other
  answer. Every fresh start still must answer 200 first. This changes a test's wait, not a claim:
  the server's behaviour is the spec's.
- The binary test that a 320 ms chronyc read is no clock fault timed the shell's start too, so
  on a busy box a correct exchange faulted (issue #27). Spec 1d's fix, from pull request #44, is
  carried here: the claim moves to a paused-clock test with an injected reader, and the binary test
  keeps only the wiring, so its tests commit comes after the code commit, as in #44.

## Done when

1. `python3 check/ci_jobs.py` passes on this repo's workflows and `python3 check/ci_jobs_selftest.py`
   refuses each planted breach. `check/ci_tools.sh` refuses a download whose SHA-256 is not the
   pin, and a kept tarball that changed.
2. A pull request's `check` and `docker-smoke` both run to green on the fleet, the first run
   provisioning the tools and a second run reusing them.

## Verify

| Claim | Command | Pass |
|---|---|---|
| Item 1 | `python3 check/ci_jobs.py && python3 check/ci_jobs_selftest.py` | `PASS` lines, exit 0 |
| Item 2 | `gh pr checks <n>` on this pull request | `check` and `docker-smoke` pass |

## Open

1. When GitHub billing works again, whether `check` moves back to hosted runners. Approved by
   Rahul on 2026-11-09: stay on the fleet; it costs nothing and the target directory makes it
   faster.
2. Stop the FBatchEx runners on m93p-3 and m93p-4 while FBatchEx is stopped. Approved by Rahul on
   2026-11-09; done that day.
3. A runner user of its own for fbx-exchange (section 4). Approved by Rahul on 2026-11-09: after
   milestone 2, with the move of the heavy jobs that issue #25 asks for.

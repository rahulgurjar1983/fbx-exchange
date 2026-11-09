# Spec 1f: CI runs on the fleet

Status: draft, 2026-11-09. It changes no market rule and no product code.

## Why

Since 2026-11-08 GitHub has started no job on its own runners for this repo: every job ends in
seconds with no steps and the annotation "The job was not started because recent account
payments have failed or your spending limit needs to be increased". Eight pull requests are
reviewed and waiting, and none can merge without a green `check`.

Rahul approved two self-hosted runners for this repo on 2026-11-07 (`fbx-exchange-m93p-3` and
`fbx-exchange-m93p-4`, labels `self-hosted`, `Linux`, `X64`, `fbx-heavy`), and self-hosted jobs
are not billed. Both CI jobs move to them.

## 1. Where the jobs run

- `check` and `docker-smoke` run on `[self-hosted, fbx-heavy]`. Each box has one runner, so one
  job runs on a box at a time, and the `check` job's fixed ports (PostgreSQL on 55432, MinIO on
  9100) cannot collide.
- The boxes run Linux Mint 22.3. Marketplace `setup-*` actions refuse a platform that is not a
  GitHub image, and the GitHub cache service is part of the hosted product. So no job uses a
  `*/setup-*` action, `actions/cache` or `Swatinem/rust-cache`. Every action is pinned to a
  full commit SHA.
- `check/ci_jobs.py` holds all three rules for every workflow file, and its self-test refuses
  planted workflows that break each.

## 2. The tools

`check/ci_tools.sh` provisions what the `setup-*` actions did, into the runner's own
`~/.cache/fbx-ci`, each pinned and hash-checked, and fails hard on any mismatch:

| Tool | Pin | Check |
|---|---|---|
| uv | 0.13.5 | the release tarball's SHA-256, `f68d291c…928f`, matched to the release's own `.sha256` file |
| Python | 3.14.9, installed by uv | uv's own hash for each CPython build; the venv's `python3 --version` |
| cogapp, PyYAML, markdown-it-py | 3.6.0, 6.0.3, 4.0.0 | installed into a fresh venv each job |
| Go | 1.24.13, only to build MinIO | the tarball's SHA-256 from go.dev, `1fc94b57…d730` |
| MinIO | release 2025-10-15, commit `9e49d5e7…84a` | the clone's `HEAD` equals the commit, and the binary carries `vcs.revision` of it |

Python moves from 3.14.10 to 3.14.9 because uv 0.13.5 offers 3.14.9 as its newest 3.14 build;
the checks use nothing either patch release changed. Rust comes from `dtolnay/rust-toolchain` as
before, which installs rustup when it is missing. Downloads retry on GitHub's intermittent 504s.

The Cargo target directory is `~/.cache/fbx-ci/target`, kept between jobs on a box so a run
compiles only what changed; it is emptied when it passes 40 GB. Jobs on one box run one at a
time, so two trees never share it at once.

## Done when

1. `python3 check/ci_jobs.py` passes on this repo's workflows and `python3 check/ci_jobs_selftest.py`
   refuses each planted breach.
2. A pull request's `check` and `docker-smoke` both run to green on the fleet, the first run
   provisioning the tools and a second run reusing them.

## Verify

| Claim | Command | Pass |
|---|---|---|
| Item 1 | `python3 check/ci_jobs.py && python3 check/ci_jobs_selftest.py` | `PASS` lines, exit 0 |
| Item 2 | `gh pr checks <n>` on this pull request | `check` and `docker-smoke` pass |

## Open

- When GitHub billing works again, whether `check` moves back to hosted runners. Recommended:
  stay on the fleet; it costs nothing and the target directory makes it faster.

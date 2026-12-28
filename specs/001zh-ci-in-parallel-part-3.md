# Plan 1zh part 3: a pull request runs only what its change can break

Status: plan, 2026-12-03. Class B (CI tooling). It replaces part 2's single path decision
(`check/ci_deploy_paths.txt`, removed) with change classes. Owner, 2026-12-03: "what you have in
CICD is overkill, and killing velocity".

## 1. Why, in numbers

Runs 47012989357 (PR) and 47012948062 (push), `gh api repos/rahulgurjar1983/fbx-exchange/actions/runs/<id>/jobs`,
step `completed_at − started_at`: `check` 2554 s and 2832 s, of which "spec checks" 1212 s and 1248 s
(`check/journal_lines_selftest.py` alone 851 s, from the job log's timestamps); `deploy-offline`
3169 s and 2863 s; `docker-smoke` 2629 s and 2434 s (browser suite 1705 s and 1739 s). Every PR ran all
of it, then `main` ran it again. Unit tests (`--lib --bins`) take 23 s of the 792 s of test binaries.

## 2. Change classes

`check/ci_classes.toml` maps a path to one class by its longest listed prefix (a file or a
directory); a path no entry names is `full`. A class is a set of jobs; a pull request runs the union
of its changed paths' classes, from the merge base, renames as two paths.

| Class | Paths (main ones) | Jobs |
|---|---|---|
| docs | `specs/`, `docs/`, `README.md`, `.gitignore` | none beyond `docs` |
| page | `deploy/front/site/`, page checks (`page_contrast*`, `page_logo*`, `try_page*`, `check/page_e2e.*.compose.yaml`) | `page-main`, `page-funds` |
| page-pilot | `deploy/front/site/index.html`, `icon.svg`, `vendor/` (the records suite's `check/pilot_front.py:41`, `:280` serves and fingerprints them) | page jobs, `deploy-records` |
| page-stack | `check/page_e2e.py`, `check/page_e2e/`, `check/page_e2e.compose.yaml` (the identity check imports them) | page jobs, `docker-smoke` |
| rust | crate READMEs, `crates/fbx-test-db`, `clippy.toml` | `check` |
| core (owner trial, 2026-12-16) | `crates/` other than below and above, `crates/fbx-api` included, any new crate | `check`, `docker-smoke`, `page-main`, `page-funds`, `fuzz-smoke`, `deploy-cert` (it builds `fbx-exchange`, which links fbx-api, fbx-budget, fbx-core, fbx-io, fbx-journal and fbx-server, and starts its writer: `check/pilot_custody_tls.py:65`, `check/pilot_launch_terms_start.py:110`) |
| fuzz | `fuzz/` | `fuzz-smoke` |
| deploy-records / -node / -cert | each suite's own scripts | that suite's job alone |
| pilot-node, pilot-cert, deploy | `deploy/pilot`, `deploy/pilot-cert` and `specs/001zb…`, shared pilot helpers | the suites that read them |
| aws | `deploy/aws` | the three suites, `docker-smoke`, `page-main`, `selftests` |
| runbook | `docs/pilot-runbook.md` (a Rust test and the records suite read it) | `check`, `deploy-records` |
| full | `.github`, all other `check/` (the `ci_*` scripts included), `Cargo.*`, `rust-toolchain.toml`, `.cargo`, `deny.toml`, `Dockerfile`, `deploy/` other than above, `crates/fbx-budget/src/lib.rs` (the records suite and the rollout read its retention and limits), every migration, fbx-api's custody link, retention, recovery and launch terms, any unknown path | all |

How the API rule was decided: the browser suite reads refusal codes from `fbx-api`, `fbx-server`,
`fbx-core` and `fbx-journal` (`check/page_e2e.py:225-251`), so the page calls `fbx-api` and the
others are class A anyway; any `fbx-api` change runs the browser. `fbx-api` is in the crate class whole, not split by
file: 14 of its 25 source files name custody (`git grep -li custody -- 'crates/fbx-api/src/*.rs' 'crates/fbx-api/src/bin/*.rs' | wc -l`),
deposits and withdrawals run through `http.rs`, `service.rs`, `main.rs`, `keys.rs` and `reference.rs`
(`git grep -lE 'fn custody_|withdraw|deposit' -- 'crates/fbx-api/src/*.rs'`), and split by file, a new file
would fall to the narrower class. So a change to its custody lease (`service.rs`) runs `fuzz-smoke` and `deploy-cert` too. The owner's trial of 2026-12-16 ("CI is overkill") narrows the other crates: `deploy-node`
(`check/pilot_node.sh`), `deploy-records` (`check/pilot_deploy.sh infra`) and `selftests` build and run no crate code,
and `deploy-host` runs the built image only for `key create` (`check/pilot_play.py:447`), code in `fbx-api`, whose old class
skipped it on `main` before this plan. The review of PR #425 accepts losing that image build and `key create` run on crate paths.
A rollout still needs a FULL run on `main` and a green `upgrade-snapshots` run (`check/ci_release_evidence.py`, section 4),
since FULL runs the upgrade rehearsal with `--plants` only. The page and deploy carve-outs come
from which suite's scripts name which files (`git grep` over `check/`, `deploy/`, `crates/`, run
2026-12-03); when two suites read a path, both run.

Events: `pull_request` by paths; `push` to `main` the class `main` = `quick`; `schedule`,
`workflow_dispatch` and any other event `full`. An empty diff or unrelated histories: `full`.

## 3. Jobs

`changes` and `docs` run on every event. `docs` (about 2 min) is the first result: repodocs and the
CI tooling's own checks (`ci_jobs.py` and its selftest, `ci_changes_selftest.sh`,
`ci_release_evidence_selftest.py`). Every other job has
`if: ${{ !contains(fromJSON(needs.changes.outputs.skip || '[]'), '<job>') }}`; `ci-gate` passes
alls-green `allowed-skips: join(skip, ',')`. A selected job is never in `skip`, so its failure,
cancel or skip is red (alls-green spike, part 2 section 4); a failed `changes` leaves `skip` empty, so
every skip is red.

- `quick` (push to `main` only): rustfmt, both clippy passes, `cargo test --workspace --lib --bins`
  with the inventory check, `timing_literals.py`. About 5 min warm.
- `check`: as before minus "spec checks" and repodocs; keeps lints, all tests, hack, udeps, audit,
  deny, `timing_literals.py`, the test-env checks.
- `selftests` (new): the old "spec checks" lines that read no Rust source: the Python oracles and the
  self-tests of check scripts, `journal_lines_selftest.py` among them. They run in `full` and `aws`.
- `page-main`: page static checks, `page_e2e.py main-check` (main page, cache, invite), `try_page.py`.
- `page-funds`: `page_e2e.py funds-check` (funds page and the custody driver selftest). `page_e2e.py`
  with no argument still runs both, unchanged.
- `docker-smoke`: image smoke, Kratos, Caddy, identity resets.
- `deploy-records`, `deploy-node`, `deploy-cert`: part 2's `deploy-offline`, one suite each.

Not split: `check` into lint and test jobs. With one runner per server a second heavy job of the same
run takes the other slot, so the split saves at most the lint minutes (about 4) and costs a second
warm build per server. Revisit with two slots per server.

## 4. Main and the release evidence

Push to `main`: `changes`, `docs`, `quick`. FULL runs nightly at 23:17 UTC and on demand
(`gh workflow run ci.yml --ref main`), concurrency group per event, so a push never cancels it.

Rule: commit T may be rolled out when T is on `main`, and the latest completed FULL run of `ci.yml`
on `main` whose commit E is T or an ancestor of T succeeded with every FULL job green, and every path
changed from E to T is class `docs` or `page` (the owner's class C), and the latest completed
`upgrade-snapshots` run (`.github/workflows/upgrade-snapshots.yml`, a push to `main` or manual) on `main` whose
commit S is T or an ancestor of T succeeded with its `upgrade-snapshots` job green, and no path changed from
S to T is a journal or snapshot format path. Otherwise dispatch FULL, or `gh workflow run upgrade-snapshots.yml --ref main`, on T
first.

No snapshot run is needed when none is usable and the release the host runs holds T's engine: the same blobs
for every path except a named list (docs, the page, tooling, tests and the crates the exchange image leaves
out), so a path nobody placed is part of the engine. `fbx-api` is in it: it starts the writer, runs migrations
and walks the archive. The two releases then hold one reader and one writer, so a rollout is a restart. A red
newest run on that engine, or a file, lock or commit that cannot be read, still needs a run. A run cancelled
before its job started is no evidence either way.

Since 2026-12-28 `upgrade-snapshots` is the rollback check (plan 1zv section 2a), started by each push to
`main` on a hosted runner, beside CI. It stays out of `ci.yml` because it judges a pair of releases: when the
pilot moves, only this check runs again. A commit's snapshot digest holds the workflow file, so no run of the
old 6-hour workflow covers a commit with the new one, or the reverse; and a green run ends the block of a red
one on the same engine only when both the candidate and that run's commit hold the same workflow. A commit's
own newest started run judges it; a run on another commit with the same digest counts only when it has none, so
a later merge's check cannot stop a rollout under way and a twin's green does not clear a red. The head's
own run is waited for even when older evidence covers it, since a red end after the rollout began would stop it
at W8 with a halt. A red run gets one second run, then a `deploy-plan` issue; a second red never passes.

Journal and snapshot format paths, listed once as `FORMAT_PATHS` in `check/ci_release_evidence.py`, each a
file or a directory prefix: `crates/fbx-journal` (record kinds, chain, segments), `crates/fbx-server/src`
(the writer, snapshot encodings 3 and 4, restore, replay, and the book and ledgers a snapshot holds),
`crates/fbx-io/src` (archive, store, restore), `crates/fbx-budget/src/lib.rs` (snapshot thresholds and
replay chunks) and `Cargo.lock` (the hashing and compression crates the encodings use). The script has no
"from" commit (the commit the pilot runs), so it cannot tell whether this rollout changes a format; the rule
asks it of every rollout instead, which is the smallest sound one: the snapshot rehearsal starts the release
the pilot runs (`deploy/aws/pilot-release`) and then S, so a green run on S with no format path changed
since covers T. Its cost is one rehearsal, at most 40 min, beside the merge's CI. `check/ci_release_evidence.sh <sha>` answers `yes:`/`no:` with reasons (exit 0/1, 2 when the
API cannot answer), from `gh api`; its selftest runs it on recorded answers
(`check/fixtures/ci_release_evidence/`, recorded 2026-12-03, varied in the selftest; the
`upgrade-snapshots` runs are those answers with that workflow's path and job). Wiring it into
`deploy/aws/pilot-rollout.sh` follows in section 9.

Build versus buy (2026-12-03): GitHub environments offer reviewers and wait timers; a custom
deployment protection rule is a GitHub App and needs Enterprise for a private repository
(docs.github.com, "Configure custom protection rules"). Path filters and changed-file actions were
weighed in part 2 section 4; the same git-diff choice stands.

## 5. Expected wall time, excluding queue

From the steps in section 1, warm caches, plus about 20 s setup per job; LPT packing. Estimates, not
measurements.

| Class | Jobs (min) | 1 runner per server | 2 per server |
|---|---|---|---|
| docs | docs 2 | 3 | 3 |
| page | docs 2, page-main 12, page-funds 18 | 19 | 19 |
| rust | docs 2, check 22 | 23 | 23 |
| api | + docker-smoke 15, page jobs | 36 | 23 |
| fuzz | fuzz-smoke 3 | 4 | 4 |
| one deploy suite | records 28 / node 4 / cert 21 | 29 / 5 / 22 | same |
| aws | 3 suites, docker-smoke, page-main, selftests 20 | 53 | 29 |
| push to main | docs 2, quick 5 | 6 | 6 |
| full (nightly) | all, about 150 runner-min | 76 | 39 |

Today every PR is "full" plus queue: 1.5 to 3 hours.

## 6. What moved or was dropped

Moved to FULL and `aws` only: the check-script self-tests and Python oracles (about 20 min of
`check`). Moved to `docs`: repodocs. Not run on a PR any more unless the class selects it: offline
deployment suites for a Rust change, the browser suite for a non-API Rust change, everything on
`main` after a merge but `quick`. Dropped: nothing; every step still runs in FULL.

## 7. Codex review, round 1, and rulings

File `~/claude/fbx-next/design-review-2026-11-18/ci-risk-codex1.txt`. It found no way for `ci-gate`
to pass a failed, cancelled or wrongly skipped selected job.

1. P1, a page change skips `check/pilot_front.py` in `deploy-records`. ACCEPTED in part: the files it
   serves by name and fingerprints (`index.html`, `icon.svg`, `vendor/`) are class `page-pilot`, which
   also runs `deploy-records`, and the release rule does not let them follow a FULL run. REBUTTED for
   `app.css`, `app.js` and the logos: `page-main`'s cache check serves the same files through
   `deploy/front/Caddyfile` and checks status, `no-cache` and the `?v=<sha256>` names; the pilot's
   Caddyfile is class `aws`.
2. P1, the release rule is advisory. ACCEPTED as stated in section 4: wiring it into the rollout is
   the owner's call (open question), not this PR.
3. P2, `test_db_leftovers.sh` no longer runs after the selftests. REBUTTED: on `main` it ran right
   after the Rust tests and before "spec checks" (`git show origin/main:.github/workflows/ci.yml`,
   lines 94-95 and 112), as it does now in `check`; no context was lost.

Codex review of PR #425, round 2 (`~/claude/fbx-next/queue/out/cinarrow/codex2.txt`):

4. P2, `fbx-api` (its custody lease in `service.rs`) skips `fuzz-smoke` and `deploy-cert`, and the
   crate guard samples no `fbx-api` path. ACCEPTED: `fbx-api` is in the crate class (section 2), and
   `check/ci_jobs.py` samples `crates/fbx-api/src/service.rs` and `http.rs` among the class A crate paths.
5. P2, the `upgrade-snapshots` condition is stated, not enforced. ACCEPTED: `ci_release_evidence.py`
   requires it (section 4).

## 8. Capacity, measured 2026-12-03

Run 47108788011 ran `check` on slot `fbx-exchange-dl380-2-r2` while `selftests` (`dl380-2`) and
`page-funds`, then `quick` (`dl380-2-r3`) ran on the same server: three heavy jobs at once.
`a_live_writer_is_refused_and_nothing_changes` (`crates/fbx-api/tests/recover_at.rs:1066`, a 30 s
wait for the exchange to serve) failed. With `-r3` out of rotation, two heavy jobs at once on
server 2, the rerun passed, as it did in run 47079854501 with one job per server. So the slots are
2 on server 2 (`dl380-2`, `dl380-2-r2`) and 1 on server 1 until slice 5 measures more; the test's
wait stays as it is.

The first push to `main` under this plan (run 47185328312): `changes` 17 s, `docs` 79 s, `quick`
388 s, gate 15 s; 7 min 10 s from creation to gate.

## 9. Rollouts need the evidence

`deploy/aws/pilot-rollout.sh` W1 and W8 run `check/ci_release_evidence.sh <commit>` before they act
and refuse on any answer but yes, printing its reasons; a GitHub error refuses too. The override
`FBX_ROLLOUT_WITHOUT_EVIDENCE="<why>"` proceeds and records the reason and the answer in the step's
`begin` line. Selftest: `check/pilot_rollout_selftest.py` E.1, with the real evidence script and a
stand-in `gh`.

## 10. The light lane

Measured: #308's gate waited 49 min and #310's 35 min for a free heavy runner after every job had
finished (runs 47079860368, 47187967743). `changes`, `docs` and `ci-gate` now run on
`[self-hosted, fbx-light]`, served by one more runner process on each server,
`fbx-exchange-dl380-1-l1` and `fbx-exchange-dl380-2-l1`, registered with the label `fbx-light` and
without `dl380`, so no heavy job can land on them and two servers keep the lane up when one is
down. Their slot is `l1` (`check/ci_slot.sh`): own tool, Cargo and rustup homes under
`~/.cache/fbx-ci-l1` and MinIO data `/dev/shm/fbx-l1-minio-data`.

What they need: `changes` and `ci-gate` only Git and Python 3. `docs` runs `repodocs.py check`, which
calls `cargo metadata` (no build) and the pinned Structurizr image under Docker for seconds, and the
CI self-tests (Python, Git, PyYAML from `check/ci_tools.sh`). So the light lane is on the servers,
which have Docker and the toolchain, and not on `fbx-exchange-m93p-4`: its laptop disk stalled
Docker behind cargo write-back (retired 2026-11-27), and `docs` needs Docker.

Rule (`check/ci_jobs.py`, selftest first): in a pull request workflow `changes`, `docs` and
`ci-gate` run on exactly `[self-hosted, fbx-light]`, every other job on `[self-hosted, dl380]`; a
light job has no service or container, uses only checkout, the Rust toolchain action and
alls-green, and no run step names cargo, Docker, Compose, the test environment or a suite.

## 11. The aux lane (2026-12-04)

Measured, 35 latest completed `ci` runs (`gh api .../actions/runs/<id>/jobs`, successful jobs,
minutes, wall and queue = started minus created):

| Job | n | wall median | wall max | queue median | queue max |
|---|---|---|---|---|---|
| deploy-records | 14 | 26.1 | 37.7 | 20.8 | 121.5 |
| check | 10 | 23.8 | 42.4 | 20.9 | 115.2 |
| deploy-cert | 12 | 21.9 | 32.7 | 27.0 | 141.2 |
| selftests | 13 | 20.3 | 29.5 | 13.2 | 143.7 |
| page-funds | 15 | 18.9 | 25.9 | 11.4 | 138.1 |
| page-main | 16 | 14.1 | 23.1 | 23.0 | 121.4 |
| docker-smoke | 15 | 12.5 | 41.3 | 44.4 | 143.1 |
| deploy-node | 13 | 4.3 | 6.8 | 26.6 | 118.6 |
| fuzz-smoke | 12 | 3.4 | 10.5 | 18.1 | 142.3 |
| quick | 16 | 2.9 | 12.0 | 13.2 | 141.1 |

At 15:05 UTC seven runs were queued, the oldest 5 h, while server 2's load was 3 to 8 of 16 threads:
the two heavy runners, not the CPU, were the limit. The scheduled `fuzz-journal` (cron 05:23 UTC,
created 06:05) held heavy runner `dl380-2` from 07:56 to 12:02, four hours of daytime capacity; the
04:11 run was `daily-audit` (cron 03:17) and the 11:32 one this workflow's FULL (cron 23:17,
created 12 h late). GitHub starts scheduled runs late under load; none should not exist.

Change:

- Lane `fbx-aux`: two more runners on server 2, `fbx-exchange-dl380-2-x1` and `-x2` (slots `x1`,
  `x2`), labels `fbx-aux` only, with `CPUWeight=20` on their units against the default 100, so the
  kernel gives heavy jobs the CPU first. They take `selftests`, `deploy-records`, `deploy-node`,
  `deploy-cert`, `fuzz-smoke` (single-threaded Python, offline suites in their own test hosts, a
  short fuzz build) and the scheduled `daily-audit` and `fuzz-journal`. The heavy lane keeps the
  jobs that build and run the exchange against real time: `check`, `quick`, `docker-smoke`,
  `page-main`, `page-funds`.
- Cargo caps: `CARGO_BUILD_JOBS` 6 on each heavy job and 2 on each aux job, so two heavy jobs and
  two aux jobs ask for at most 16 build threads. `check/ci_jobs.py` requires both (selftest first).
- Crons into the owner's night (AEDT): FULL 15:17 UTC, `fuzz-journal` 13:23, `daily-audit` 12:17.
- Superseded runs already cancel: the concurrency group is per event and ref with
  `cancel-in-progress` for pull requests and pushes (section 4).

Expected queue, by heavy-lane work per FULL run (wall medians above): before, all ten heavy jobs =
148 min on 2 heavy runners = 74 min per run; after, heavy `check` + `quick` + `docker-smoke` +
`page-main` + `page-funds` = 72 min = 36 min per run, aux 76 min on 2 aux runners = 38 min per run,
in parallel. Throughput about doubles (0.8 to 1.6 FULL runs an hour). Seven queued FULL-sized runs
drain in about 7 x 38 = 4.4 h instead of 7 x 74 = 8.6 h; one run alone still takes its longest
chain (about 26 min, `deploy-records`). The fuzz run no longer takes a heavy runner. Not
measured yet: whether aux Docker test hosts, which sit outside the runner's CPU weight, slow the
heavy lane's real-time tests; the first week's `recover_at` and page results decide (issue #274's
measure).

Measured on server 2 during this PR's run, 15:13-15:30 UTC (per-runner cgroup `cpu.stat` and
`/proc/stat` every 10 s, a sampler in a user unit): the aux jobs are not idle. `selftests` on
`x2` used up to 9.0 cores and `deploy-node` on `x1` up to 10.9, saturating the host (16 of 16)
with load up to 37.6 while the heavy runners' jobs ran. So each aux runner is also capped,
`CPUQuota=400%` beside `CPUWeight=20` (systemd drop-in `20-aux-cpu-weight.conf`): the aux lane uses
at most 8 cores and the two heavy jobs keep at least 8. The privileged test hosts ran with
`CpuShares` 205 (`docker inspect`, 15:40:50 UTC).

Codex review, round 1 (`~/claude/fbx-next/design-review-2026-11-18/ci-aux-codex1.txt`):

1. P1, aux Docker test hosts sit outside the runner's CPU weight. ACCEPTED: the privileged test
   hosts of `check/pilot_play.py` and `check/pilot_cert_play.py` start with `--cpu-shares 205`
   (cgroup v2 weight about 8, against 39 for a default container such as the page stacks' and 100
   for a runner); image builds through the Docker daemon stay unweighted and are cached unless
   crates changed.
2. P1, the scheduled fuzz run (3 targets x 4 forks for 4 h) at weight 20 may miss its 900 s build
   budget under contention. ACCEPTED as a risk, not changed: it now runs at 13:23 UTC (AEDT
   midnight), when PR traffic is lowest, and a missed budget fails it loudly; before, it held a
   heavy runner at full weight in the working day.
3. P2, the cap is incomplete: `cargo test` threads and Docker builds are not bounded by
   `CARGO_BUILD_JOBS`. ACCEPTED as stated; the 16-thread sum holds for cargo builds only.
4. P2, the queue arithmetic is an upper bound on throughput; packing, contention and the night
   fuzz run make it optimistic. ACCEPTED: the numbers above are that bound, to be measured.

## 12. Verification

| Check | Command | Red how |
|---|---|---|
| Classes and their fail-safes, examples (a)-(g), every tracked path in one class | `check/ci_changes_selftest.sh` | on `main`'s code: no `ci_classes.py` |
| Workflow shape, gate expression, class table rules, (h) by construction | `python3 check/ci_jobs.py && python3 check/ci_jobs_selftest.py` | on `main`'s code: the new plants pass |
| Release evidence rule, FULL and `upgrade-snapshots` | `python3 -I check/ci_release_evidence_selftest.py`, `python3 -I check/pilot_rollout_selftest.py` E.1 | no script; without the snapshot rule, a target with no green `upgrade-snapshots` run or a format path changed since is a yes |
| Live | this PR (FULL by its own rule) and two throwaway PRs (app.css; a spec) | — |

Risks, stated: a reader the audit missed (a check that reads a path in a lower class) is caught only
by the nightly FULL and the release rule; FULL runs nightly, so a red can land in `main` for up to a
day; `quick` does not run integration tests on `main`.

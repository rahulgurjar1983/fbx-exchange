# Plan 1zh part 2: the offline deployment checks in their own job, run only when they can change

Status: draft plan, 2026-12-01. Risk tier C: CI and check scripts only; no product code and no
change to what any check tests. It amends plan 1zh (`specs/001zh-ci-in-parallel.md`, on the
branch of PR #248 and not yet on `main`), sections 5, 6, 7 and 10. It is a separate file so that
this pull request and PR #248 do not both add one file. When both have merged, a plan-only pull
request folds this text into plan 1zh.

## 1. Why, in numbers

Run 46566681181, one green `check` job of 5,602 s on a 16-thread DL380
(`gh api repos/rahulgurjar1983/fbx-exchange/actions/runs/46566681181/jobs`, the steps'
`started_at` and `completed_at`):

| Step of `check` | Seconds |
|---|---|
| the pilot's AWS records deployment, offline (`check/pilot_deploy.sh`) | 1,651 |
| the pilot's certification custody instance, offline (`check/pilot_cert.sh`) | 1,248 |
| spec checks | 1,128 |
| test, every binary reported | 922 |
| the pilot's network and custody node deployment, offline (`check/pilot_node.sh`) | 215 |
| every other step | under 170 each |

The three offline deployment steps take 3,114 s, 56 % of the job. A run today has three jobs:
`check` (93 min), `docker-smoke` (35 min) and `fuzz-smoke` (3 min), on two runners, one per
server. Only `check` is a required status check on `main`.

## 2. What this part builds

1. **A new job `deploy-offline`** with the three steps above, moved out of `check` unchanged.
   It has `check`'s runner labels, tool setup (the Rust 1.96.0 toolchain, `check/ci_tools.sh`),
   test PostgreSQL service, MinIO and clean-up steps before and after, because
   `check/pilot_custody_tls.py:155`, `:171` and `check/pilot_cert_service.sh:10` need
   `FBX_TEST_DATABASE_URL` and the `FBX_TEST_S3_*` settings. It does not install the nightly
   toolchain or the cargo tools: none of the three scripts calls them
   (`grep -nE 'udeps|cargo-hack|cargo hack|audit|deny|nightly' check/pilot_deploy.sh check/pilot_node.sh check/pilot_cert.sh`
   prints nothing).
2. **Time limits from the measurement.** `deploy-offline`: 52 min measured (3,114 s), limit
   80 min, about 1.5 times, so a cold Cargo target (the `fbx-exchange` build in
   `check/pilot_custody_tls.py:65`) still fits. `check`: 5,602 − 3,114 = 2,488 s, about 41.5 min,
   limit 65 min, about 1.5 times; it was 120 min as a stopgap. `changes`: 10 min; `ci-gate`:
   5 min. These are the measured times of one run, not of the split; the first runs of this
   pull request and of `main` after it are the first real numbers.
3. **A path decision.** New first job `changes` runs `check/ci_changes.sh`. On a
   `pull_request` it lists the files the pull request changes and answers `deploy=skip` only
   when none of them is under a path in `check/ci_deploy_paths.txt`. On every other event (a
   push to `main`, a manual run, any event added later) it answers `deploy=run`.
   `deploy-offline` has `if: needs.changes.outputs.deploy != 'skip'`, so a missing answer runs it.
4. **One gate, `ci-gate`**, `if: always()`, `needs:` every other job, green only when every
   job that ran succeeded and every skip was the path decision's skip (section 5).
5. **No docs-only skip in this part.** Plan 1zh section 6 makes it safe with an allowlist and a
   reader audit (V14) and a separate `docs` job; without those, a Markdown file that a check
   reads could skip that check. It stays in plan 1zh slice 3. A docs-only pull request still
   skips `deploy-offline` (section 3 lists the two Markdown files those checks read); `check`,
   with `check/repodocs.py`, still runs on every pull request.

## 3. The path list and its evidence

`check/ci_deploy_paths.txt`, one literal path per line, matched by Git itself as a
`:(top,literal)` pathspec (a file, or a directory and everything under it):

| Path | Why |
|---|---|
| `.github/workflows/ci.yml` | the workflow that runs the job and makes the decision |
| `check` | the three scripts and every helper and fixture they run: `$root/check/...` names 33 distinct files (`grep -noE '\$root/check/[A-Za-z0-9_./-]+' check/pilot_deploy.sh check/pilot_node.sh check/pilot_cert.sh`); Python helpers import from `check/` (`check/plan_w1_kinds.py:28`); the test hosts build with all of `check/` as a build context (`check/pilot_play.py:513`, `check/pilot_cert_play.py:482`); the decision script and this list live here too |
| `deploy` | the Terraform and Ansible trees, Compose files, Dockerfiles and site the scripts read |
| `crates`, `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` | the checks run the exchange built from this source (below) |
| `.cargo` | Cargo reads `.cargo/config.toml` from the directory it builds in, so a new one changes the `fbx-exchange` build of `check/pilot_custody_tls.py:65`. It does not exist today; it is listed so that adding it runs the job (Codex part 2 round 1, finding 1) |
| `Dockerfile`, `.dockerignore` | `deploy/compose.yaml:121-124` builds the `install` image from the repo root with this Dockerfile, which copies `crates` (`Dockerfile:6-7`) |
| `docs/pilot-runbook.md` | read by `check/runbook_tfvars.py:8`, run by `check/pilot_deploy.sh` |
| `specs/001zb-pilot-custody-deploy.md` | read by `check/runbook_tfvars.py:9` and `check/plan_w1_kinds.py:7`, run by `check/pilot_cert.sh` |

**`crates/**` stays in the list.** A Rust change can change these checks' outcome:

- `check/pilot_custody_tls.py:65` runs `cargo build --locked -p fbx-api --bin fbx-exchange` and
  then checks mutual TLS against that binary;
- `check/pilot_play.py:265` builds the Compose `install` image, which compiles the workspace
  (`Dockerfile:6-7`), and runs it inside the test host;
- `check/pilot_deploy.sh` reads `crates/fbx-budget/src/lib.rs`.

`fbx-exchange` depends on `fbx-budget`, `fbx-io`, `fbx-core`, `fbx-journal` and `fbx-server`
(`crates/fbx-api/Cargo.toml:25-34`); only `fbx-test-db` and `fbx-verifier` are outside it. Leaving
those two out would save little and makes the list depend on the crate graph, which a later
dependency change would silently break, so the whole of `crates` stays.

Paths not in the list (so a change only there skips `deploy-offline`): `specs/` other than the
one file above, `docs/` other than the runbook, `README.md`, `fuzz/`, `clippy.toml`, `deny.toml`,
`.gitignore`, and the other workflow files. The reader audit of plan 1zh section 6,
`git grep -nE '"specs"|specs/|"docs"|docs/|README|"fuzz"|fuzz/|clippy\.toml|deny\.toml|ROOT\.r?glob|os\.walk|rglob\(' -- check deploy`
(run 2026-12-01), finds no other reader of those paths in what the three scripts run; the other
hits are prose, fuzz fixtures, or walks inside `deploy/`. Limit, as in plan 1zh: a reader that
names no path escapes the audit, and `main`'s full run after every merge is the backstop.

So a Rust-only, `check/`-only or `deploy/`-only pull request still runs `deploy-offline`. The
skip applies to plan, docs and fuzz pull requests. Most of the gain for code pull requests comes
from the split itself: `check` and `deploy-offline` run at the same time on the two servers.

## 4. The decision: tools searched (2026-12-01) and the choice

| Option | Verdict |
|---|---|
| `on.pull_request.paths` filters | Rejected: a workflow skipped by a path filter leaves its required check "Pending"; GitHub's "Troubleshooting required status checks" page advises against path filters on required workflows |
| `dorny/paths-filter` v4.0.3 (plan 1zh section 6's choice for slice 3) | Not used here. On a pull request it lists files through the REST API, so the job needs `pull-requests: read`, a permission no job here has; its git fallback (`token: ''`) fetches and deepens history itself, and its behaviour with `persist-credentials: false` is not spiked. The decision would also live in workflow globs that `check/ci_jobs.py` would have to parse |
| `tj-actions/changed-files` | Rejected: the March 2025 supply-chain compromise (CVE-2025-30066) |
| `git diff` against the merge base, in a script | **Chosen.** Git is on both runners (2.43.0, `ssh … git --version`). `actions/checkout` with `fetch-depth: 0` gives the base and head commits; `git merge-base`, `git diff --name-only --no-renames` and Git's own `:(top,literal)` pathspecs do all the work, so no glob or rename logic is hand-rolled. The script is short, needs no permission beyond `contents: read`, and its selftest runs it against real Git repositories |
| `re-actors/alls-green` v1.3.0 (commit `b5b5b37504aa4183270bd3d855c52a67f212be35`, tag object `d82f4327…` checked with `gh api repos/re-actors/alls-green/git/tags/d82f432793b5994acd184fcde0e830f7fa2c0cd1`) | **Chosen for the gate**, as plan 1zh section 7 already decides. Spike (2026-12-01): its `src/normalize_needed_jobs_status.py` at that commit, run with Python 3.12.3 on six `needs` inputs: skipped `deploy-offline` allowed → exit 0; skipped `deploy-offline` not allowed → 1; `deploy-offline` cancelled while allowed to skip → 1; `check` skipped → 1; `changes` failed → 1; all success → 0; empty `needs` → 1. Its composite step calls `python`, which the DL380s do not have (`command -v python` prints nothing on either), so the gate job first puts a `python` link to `/usr/bin/python3` on its own `PATH` |

Hand-rolled part, and why: the script that turns the Git answers into `deploy=run|skip`
(`check/ci_changes.sh`), because the tools that list changed files either need a new permission
or were compromised, and the rest is plain Git.

### Fail-safe rules of `check/ci_changes.sh`

- Any event other than `pull_request`: `deploy=run`.
- The path list is empty, unreadable, or has an entry with a glob character or pathspec magic:
  exit 1 (the job fails, so `ci-gate` is red).
- The base or head is not a 40-hex commit present in the checkout, or a Git command fails:
  exit 1.
- Base and head share no history (for example a head force-pushed onto an unrelated history):
  `deploy=run`. A head behind `main` is normal (`main` does not require up-to-date branches,
  plan 1zh decision 3), so the base being no ancestor of the head is not by itself a reason to
  run: the diff is taken from their merge base, which is what the pull request itself changes.
- No changed file: `deploy=run`.
- A rename is two paths (`--no-renames`), so a move into or out of a listed path runs.
- `deploy=skip` is written only after the whole list is checked; a crash before that writes
  nothing, and `deploy-offline`'s `if: needs.changes.outputs.deploy != 'skip'` then runs it
  (if `changes` failed, `deploy-offline` is skipped as a dependent and `ci-gate` is red).

## 5. The gate

`ci-gate` runs alls-green with `jobs: ${{ toJSON(needs) }}` and
`allowed-skips: ${{ needs.changes.outputs.deploy == 'skip' && 'deploy-offline' || '' }}`. So:

- a job failed or cancelled: red (a cancel is never an allowed skip);
- `deploy-offline` skipped while `changes` did not answer `skip`: red;
- `changes`, `check`, `docker-smoke` or `fuzz-smoke` skipped: red (only `deploy-offline` can be
  an allowed skip);
- `deploy-offline` skipped after `changes` answered `skip`: green.

The name is `ci-gate`, not plan 1zh's `gate`, because the brief for this part names it so; plan
1zh slice 2's `classify` is this part's `changes`.

Protection. This part changes no branch protection. Today (`gh api repos/rahulgurjar1983/fbx-exchange/branches/main/protection/required_status_checks`): `strict: false`, one check `check` from app 15368 (GitHub Actions). `check` keeps its name and stays the
required check, so merging this pull request blocks or unblocks nothing. After it has merged and
one green run on `main` shows `ci-gate` reporting, the operator switches the required check:

```
gh api -X PATCH repos/rahulgurjar1983/fbx-exchange/branches/main/protection/required_status_checks --input - <<<'{"strict":false,"checks":[{"context":"ci-gate","app_id":15368}]}'
```

Until then a pull request whose `check` is green but whose `deploy-offline` is red can merge;
the switch closes that gap, and `main`'s own run (which always runs `deploy-offline`) catches it
meanwhile.

Edge cases, stated: a re-run of failed jobs also re-runs their dependents, so `ci-gate` reads
the new results. `ci.yml` has no `merge_group` or `workflow_dispatch` trigger; any event that is
not `pull_request` runs everything. A pull request can edit `ci.yml` and so its own decision;
`ci.yml` is in the path list, review is the guard, and `main`'s run uses `main`'s workflow.

## 6. Rules in `check/ci_jobs.py` (tests first, in `check/ci_jobs_selftest.py`)

- T1 (every workflow): every job has a positive whole `timeout-minutes`.
- G1 (a workflow with a `pull_request` trigger): a job `ci-gate` with `if: always()`, `needs`
  equal to every other job, and four steps: the checkout, the slot step (`check/ci_slot.sh`, plan
  1zh rule G4), the `python` link step and alls-green at the pinned commit with exactly the
  `jobs` and `allowed-skips` inputs above.
- G2: only the jobs in `PATH_DECIDED` (`deploy-offline`) have a job-level `if`, which is exactly
  `needs.changes.outputs.deploy != 'skip'`, and they need `changes`; no other job but `ci-gate`
  has a job-level `if`; no job has `continue-on-error`.
- G3: a job `changes` with no `if`, a checkout with `fetch-depth: 0` and
  `persist-credentials: false`, the slot step (plan 1zh rule G4), then one step
  `check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"`
  with `BASE` and `HEAD` from the pull request's base and head SHAs, and the job output `deploy`
  from that step.
- G4: `check/ci_deploy_paths.txt` is not empty, has only literal paths inside the tree,
  and lists `.cargo`, `.github/workflows/ci.yml`, `check`, `crates` and `deploy`; every entry
  but `.cargo` (reserved, absent today) must exist.

## 7. Verification

| # | Claim | Command | Red how (the wrong build) |
|---|---|---|---|
| D1 | The job structure is enforced | `python3 check/ci_jobs_selftest.py` (plants: a job with no time limit; `ci-gate` missing a job in `needs`, without `if: always()`, with a static `allowed-skips`, with an unpinned alls-green; `check` with a job-level `if`; a second path-decided job; `deploy-offline` with `if: always()`; `continue-on-error` on a job; `changes` with a shallow checkout or another command; an empty path list; a list without the workflow file; a list with a glob or a path that does not exist), then `python3 check/ci_jobs.py` on the tree | Today's `ci_jobs.py`, which takes every plant |
| D2 | The path decision is right and fails closed | `check/ci_changes_selftest.sh`, real Git repositories in a temp dir, the real script and list: Rust-only → run; deploy-only → run; docs-only (`specs/`, `README.md`) → skip; workflow → run; empty diff → run; a rename from `deploy/` to `docs/` → run, and from `docs/` to `deploy/` → run; 350 docs files → skip, and 350 docs files plus one `deploy/` file → run; a head force-pushed onto a history unrelated to the base → run; a head behind its base with docs only → skip; a push event → run; a base missing from the clone → exit 1; a malformed SHA → exit 1; an empty list, a glob in the list → exit 1 | A script without the script present (no file); one that diffs `base..head` instead of from the merge base; one that skips on an empty diff or on a Git error |
| D3 | The gate and the split work on GitHub | This pull request's own CI run: `changes` answers `run` (it changes `ci.yml`), `check`, `deploy-offline`, `docker-smoke` and `fuzz-smoke` pass, `ci-gate` is green. Then a docs-only pull request: `deploy-offline` skipped, `ci-gate` green | — (live; the first real proof) |

D3 cannot run locally. The first real proof is this pull request's own run.

## 8. Expected time

Estimates from run 46566681181, not measurements of the split. Each job also waits for one of
the two runners.

- Rust-only, `check/` or `deploy/` pull request: `changes` (under 1 min), then `check` (about
  42 min), `deploy-offline` (about 53 min), `docker-smoke` (about 35 min) and `fuzz-smoke`
  (about 3 min) on two runners: at best about 75 min wall (53 + 3 on one runner, 42 + 35 on the
  other), against 93 min for `check` alone today.
- Plan, docs or fuzz pull request: `deploy-offline` skipped; `check` on one runner and
  `docker-smoke` then `fuzz-smoke` on the other: about 42 min.

## 9. Expected conflict with PR #248

Both change `.github/workflows/ci.yml`. When #248 merges first, this branch is merged with
`main` and: the new `deploy-offline` job takes `check/ci_slot.sh` in place of its "own homes"
step and `check/test_env.sh` in place of its PostgreSQL service and MinIO, as #248 does for
`check`; `changes` and `ci-gate` take the slot step first if #248's rule G4 asks it of every
job; the selftest line this part adds to "spec checks" sits apart from #248's lines.

## 10. Codex review, round 1 (class C), and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/ci-split-codex1.txt` (4 findings, on head
`3fe109e4`). It found no skipped-versus-cancelled confusion in the gate, no path where a failed
or crashed decision gives a green gate with `deploy-offline` skipped, and called the time limits
(about 1.57 and 1.54 times the measurements) plausible first limits, to be measured cold and warm.

1. `.cargo` missing from the path list: a new `.cargo/config.toml` changes the `fbx-exchange`
   build in `check/pilot_custody_tls.py:65` while the decision skips the job. ACCEPTED: `.cargo`
   is listed as a reserved path; `check/ci_jobs.py` requires it and allows it to be absent; the
   selftests gained the case (failing first).
2. `strict: false` lets a pull request that passed against an older `main` merge untested against
   the newer one. REBUTTED for this part: it is owner decision 3 of plan 1zh (2026-11-28), true of
   every check today with `check` required, and not changed by this part; `main`'s full run after
   each merge is the agreed backstop.
3. Fork pull requests run on the persistent self-hosted runners and could tamper with later jobs,
   the gate included. REBUTTED for this part: the repository is private with one owner, and plan
   1zh section 12 and Codex ruling 1 keep disposable runners for when outside contributors arrive.
   This part adds no new exposure: the gate runs on the same runners as `check` today.
4. No `merge_group` trigger, so a merge queue with `ci-gate` required would wait for ever.
   ACCEPTED as a note, no change: no merge queue is enabled; `check/ci_changes.sh` answers `run`
   for `merge_group` (its selftest has the case), so adding the trigger later runs everything.

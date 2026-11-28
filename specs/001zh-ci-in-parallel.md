# Plan 1zh: CI in parallel on the two DL380 servers

Status: draft plan, 2026-11-29. Risk tier C: CI, check scripts and runner setup; no product code
and no change to what any check tests. Source: the owner's decisions of 2026-11-28 (below),
`~/claude/fbx-next/dl380-usb/RUNNERS.md` (runner setup) and
`~/claude/fbx-next/dl380-usb/nightly-suites-proposal.md` (ruling 7: one runner per server, so
fixed ports never collide). This plan replaces ruling 7 for per-push CI, and the first bullet of
plan 1f section 1, once slice 4 lands. Read on `main` 636ba66d.

## 1. Decisions already made (owner, 2026-11-28)

1. The `check` job splits into parallel jobs, and the servers get more runners.
2. Plan-only and docs-only pull requests skip the heavy jobs.
3. `main` no longer requires branches to be up to date. `main`'s own CI run after each merge
   stays, and a red `main` is fixed before any rollout. Already applied:
   `gh api repos/rahulgurjar1983/fbx-exchange/branches/main/protection --jq .required_status_checks`
   gives `strict: false`, contexts `["check"]`.
4. AI builder agents keep their session and every credential on the m93p box. They run heavy
   builds and tests over ssh in a credential-free work area on server 2, with the same isolation
   as CI jobs.

## 2. Goal and the number that proves it

Before: the median wall time of a green CI run since CI moved to the DL380s (#215 merged
2026-11-27T17:21:39Z) is 83.0 minutes over 12 runs (min 72.4, max 117.0). Command: section 8,
V9. The owner's figure on 2026-11-28 was 85 minutes over 11 runs; one more run has landed since.

After: the median of the first 10 green code pull request runs after slice 6 is at most
35 minutes, and a docs-only run is at most 3 minutes. Every one of those runs is attempt 1.

Why it is slow today. Run 46133888529 (PR #237), from
`gh api repos/rahulgurjar1983/fbx-exchange/actions/runs/46133888529/jobs`:

| Job (runner) | Wall | Largest steps, seconds |
|---|---|---|
| `check` (dl380-2) | 5094 s (84.9 min) | pilot AWS records deployment 1446; certification custody instance 1328; spec checks 1053; tests 639; network and custody node 209; lints (`lints_deny.py`) 167; clippy 33 + 18; udeps 27; setup steps 1-11 together 27 |
| `docker-smoke` (dl380-1) | 1656 s (27.6 min) | browser page check 1247; identity resets 218; Kratos stack 109; image smoke 55 |

The steps of `check` run one after another. The run also waits for runners: there are two
fbx-exchange runners and three jobs. In run 46140652504 `fuzz-smoke` (176 s) started at 12:24:22,
48 minutes after the run was created; in run 46144470379 `docker-smoke` waited 30 minutes.

## 3. What collides if two jobs share one server

Today each server has one fbx-exchange runner, so no two of our jobs share a host. Every item
below was read in the files named; "today" means it is safe only because of that.

| # | Resource | Where | What goes wrong with two jobs on one server |
|---|---|---|---|
| C1 | Fixed TCP port 55432 for the test PostgreSQL | `.github/workflows/ci.yml:28-29`, `:37` | The second job's service container fails: the port is taken |
| C2 | Fixed TCP port 9100 for the test MinIO | `ci.yml:38`, `:95`, `:98` | The second MinIO cannot bind; or the second job's tests talk to the first job's MinIO |
| C3 | Fixed MinIO data dir `/dev/shm/minio-data`, and the stopper that matches it | `ci.yml:93`, `:95`; `check/ci_minio_stop.sh:5-8`, `:17`, called by `check/ci_cleanup.sh:59` at the start of every job (`ci.yml:63`, `:205`, `:234`) | A new job's cleanup runs `pkill -u <uid> -f "minio server /dev/shm/minio-data"` and `rm -rf` on it: it kills and wipes the other job's MinIO in the middle of its tests. This is the worst one |
| C4 | One Cargo target dir per box | `check/ci_tools.sh:70` (`~/.cache/fbx-ci/target-pr` or `target-main`), `:83` | Cargo's build lock makes the second job wait. Worse, `ci_tools.sh:72-74` may `rm -rf` the target while the other job builds in it. A shared target between two checkouts also links the other checkout's crates (box note of 2026-11-14) |
| C5 | One `CARGO_HOME` and `RUSTUP_HOME` per box | `ci.yml:59-61`, `:200-203`; `.github/workflows/daily-audit.yml:36-38`; `.github/workflows/fuzz-journal.yml:38-40` | Two `dtolnay/rust-toolchain` steps (`ci.yml:64-70`) run `rustup` at once on one home; rustup is not safe for concurrent use (rust-lang/rustup issue 988, open). Two `taiki-e/install-action` steps (`ci.yml:103-105`) write the same `$CARGO_HOME/bin` |
| C6 | Shared download cache with fixed `.part` names | `check/ci_tools.sh:22`; `check/pilot_node.sh:131`; `check/pilot_cert.sh:271`; `check/bitcoin_install_selftest.py:33-36`; `check/ci_minio_build.sh:46` (`$bin.part`) | Two cold downloads write one `.part` file; one job checks a half-written file. A warm cache writes nothing, so this shows only on a new runner |
| C7 | Host-wide Docker volume `fbx_postgres` | `check/pilot_identity_local.py:408-410`, `:435`, `:444-445` | Run A finds no volume, makes it and removes it at its end. Run B found it present, so B's check L.5 then reports "fbx_postgres gone". A false red |
| C8 | Port picked by bind-to-0, closed, then used | `check/test_env.sh:65`; `check/minio_lock_race.sh:38` | Another process can take the port in between. `test_env.sh` holds `/dev/shm/fbx-test-env.lock` (`:62-63`), so its own users take turns, but Docker's published ports and `minio_lock_race.sh` do not. Rare; a flake source |
| C9 | Docker's address pool for new networks | `/etc/docker/daemon.json` on both servers has only `data-root` (read 2026-11-29); networks from `deploy/compose.yaml:189-191` (2), `deploy/compose.identity.yaml` (3 more), `check/pilot_front.py:138`, `:229` | A full identity stack takes 5 networks. A third-party count puts the stock pool at about 31 networks; server 2 already holds 10 at rest (`docker network ls -q \| wc -l`; 3 are built in). Several stacks at once can hit "all predefined address pools have been fully subnetted" |

Checked and safe with several jobs on one host:

- Compose project names and image tags are random per run: `check/docker_smoke.sh:13`,
  `check/page_e2e.py:153`, `:243`, `:290`, `check/kratos_flows.py:577`,
  `check/pilot_identity_local.py:407`, `check/pilot_play.py:501`, `check/pilot_cert_play.py:494`,
  `check/pilot_front.py:322`; images are `name:${FBX_TAG}` with the tag set to the project
  (`deploy/compose.yaml:35`, `:57`, `:68`, `:122`, `:147`, `:174`).
- Published ports are dynamic: the checks set `FBX_PORT=""` and `FBX_MAIL_PORT=""`, so
  `deploy/compose.yaml:170` and `deploy/compose.identity.yaml:93` publish `127.0.0.1::<port>`;
  `check/kratos.compose.yaml:19-23` and `check/page_e2e.funds.compose.yaml:20-21` are dynamic too.
- The fixed project names `fbx-kratos-config` (`check/kratos_flows.py:158`) and `fbx`
  (`check/pilot_compose.py:84`, `check/pilot_custody_compose.py:56`,
  `check/pilot_invite_switch.py:67`) run `docker compose config` only, which makes nothing.
- The test hosts in `check/pilot_play.py:62` and `check/pilot_cert_play.py:112` run their own
  Docker inside a privileged container, so their `fbx` project and volumes stay inside it.
- `check/test_env.sh:5-10` names its PostgreSQL container and MinIO files from a hash of the
  checkout path; `check/test_env_parallel.sh` proves two checkouts side by side today.
- `check/ci_cleanup.sh:41-50` removes only Compose projects and test databases of its own
  workspace; `check/ci_leftover_stop.sh:61`, `:102-103` stops only processes in its own cgroup.
  Each runner is its own systemd unit, so each has its own cgroup.
- `check/try_page.py:86-87` names containers by process id; temp dirs come from `mktemp` or
  `tempfile`; `check/lints_deny.py:151` builds in its own temp target.
- Not yet proven: `crates/fbx-api/tests/binary.rs:1352-1399` set `FBX_LISTEN` to
  `127.0.0.1:8080`, `:8081` and `:8082` in tests where the binary must refuse its settings. If the
  binary binds before it refuses, two test runs collide. Slice 3's two-at-once run decides it.

Out of this repo but on the same servers: the fbx-custody job uses a fixed
`TEMPDIR_ROOT: /dev/shm/fbx-custody-ci` (its `.github/workflows/ci.yml:23`). It is safe while
custody has one runner per server; its own plan covers it.

## 4. Isolation: options searched (2026-11-29) and the choice

| Option | Verdict |
|---|---|
| Per-runner names and paths on the one host Docker daemon ("slots") | **Chosen.** The repo already does this for test environments (`test_env.sh` names from the checkout path, `test_env_parallel.sh` proves it). It fixes C1-C9 with small script changes, keeps the runner as user `rahul` in group `docker`, and needs no new runtime |
| GitHub service containers with a dynamic host port (`ports: ["5432"]`, then `job.services.postgres.ports['5432']`) | Fixes C1 only. MinIO is the patched host binary (`check/ci_minio_build.sh`), not an image. Not chosen, because `test_env.sh` already fixes C1 and C2 with one mechanism |
| Rootless Docker, one daemon per runner | Rejected. A rootless daemon is per OS user, so each runner needs its own user. Docker lists AppArmor as unsupported in rootless mode. `pilot_play.py` and `pilot_cert_play.py` need privileged containers with systemd and Docker inside; untested under rootless and a large spike |
| Sysbox runner containers, each with its own Docker (nestybox/sysbox v0.7.2, 2026-11-23) | Kept as the fallback. Strong isolation, but a new kernel-level runtime on both servers, every tool home moves into containers, and the privileged test hosts would nest one more level |
| actions-runner-controller (gha-runner-scale-set 0.15.1, 2026-10-23) | Rejected: needs a Kubernetes cluster on two old servers |
| One VM per runner (the E5620s report `vmx`) | Rejected: splits memory, adds images to keep current. The owner asked for no reliance on nesting |
| Network namespaces per job | Rejected: shared Docker objects, `/dev/shm` and caches stay shared |

Hand-rolled part, and why: no tool found assigns name, path and port prefixes to several
tenants of one Docker daemon; the slot is a few lines in the pattern `test_env.sh` already uses.

### The slot design

- Every consumer of a server has a slot name: runners `r1` to `r4`, agent areas `a1` and `a2`.
  A runner's slot is `FBX_SLOT=<slot>` in its runner `.env` file, which the runner already reads
  (RUNNERS.md writes `LANG` there).
- New `check/ci_slot.sh` prints the slot's settings and fails when `FBX_SLOT` is unset, not one
  of the six names, or held by another runner's `.env` on this host:
  - `FBX_CI_TOOLS=$HOME/.cache/fbx-ci/slots/<slot>`, with `CARGO_HOME`, `RUSTUP_HOME`, the
    target dirs, `downloads`, `python`, `uv-cache` and `minio` under it (fixes C4, C5, C6).
    Cost: one cold fill per slot; about 25 GB per slot (target-pr 13 GB + target-main 9.7 GB +
    Cargo 0.7 GB, `du -sh` on server 1, 2026-11-29). Free: 1.5 TB on server 1, 880 GB on server 2
    (`df -h /srv/data`).
  - `FBX_CI_MINIO_DATA=/dev/shm/fbx-<slot>-minio-data`, so `ci_minio_stop.sh` matches only its
    slot's MinIO (fixes C3).
- The `check` job drops its service container and inline MinIO and calls `check/test_env.sh`,
  which gives a per-checkout container name and dynamic ports (fixes C1, C2). The settings the
  CI step checks today stay the same: `fsync`, `synchronous_commit` and `full_page_writes` off
  (already in `test_env.sh:58`), and `log_line_prefix` (added there, checked by the same step).
- C6: every `.part` name gets the process id (`mktemp` in the same directory), and the file moves
  into place with `mv`, as today.
- C7: `pilot_identity_local.py` takes a host-wide `flock` on `/dev/shm/fbx-volume-marker.lock`
  around the life of the marker volume, so two runs take turns for that one step (218 s).
- C8: spike first: MinIO RELEASE.2025-10-15 with `--address 127.0.0.1:0`. If it serves and logs
  its port, `test_env.sh` and `minio_lock_race.sh` read the port from the log. Otherwise each slot
  gets a port block `20000 + 100 × index`, below the kernel's dynamic range
  (`sysctl net.ipv4.ip_local_port_range`, 32768 by default), so Docker never hands it out.
- C9: count the networks at peak in slice 4 (`docker network ls -q | wc -l` every 5 s). If the
  peak passes half the pool, set `default-address-pools` in `daemon.json` to a /16 not on the LAN
  in /24 blocks (256 networks), as a RUNNERS.md machine setting.

## 5. The job split

Times are the steps' own seconds from run 46133888529 plus 27 s of setup (its steps 1-11), on
warm per-slot caches. They assume no slowdown from sharing a server; section 8, V10, measures that.

| Job | Steps (from today's `check` unless named) | Expected |
|---|---|---|
| `classify` | changed files, docs-only or not (section 6) | about 10 s (to measure) |
| `docs` (always runs) | repodocs check 14; `ci_jobs.py` and its selftest; the classifier selftest | 27 + 14 + about 10 = about 51 s |
| `rust` | rustfmt 3, clippy 33 + 18, docs 16, `lints_deny.py` 167, tests 639, leftover databases 1, seal speed 5, cargo-hack 20, cargo-udeps 27, cargo-audit 4, cargo-deny 1, test envs side by side 12, MinIO lock race 43, test database volume 15 | 27 + 1004 = 1031 s (17.2 min) |
| `pilot-records` | `check/pilot_deploy.sh` 1446 | 27 + 1446 = 1473 s (24.6 min) |
| `pilot-cert` | `check/pilot_cert.sh` 1328 | 27 + 1328 = 1355 s (22.6 min) |
| `spec-node` | spec checks 1053, `check/pilot_node.sh` 209 | 27 + 1262 = 1289 s (21.5 min) |
| `page` (from `docker-smoke`) | browser page check 1247 | about 5 + 1247 = 1252 s (20.9 min) |
| `stack-smoke` (from `docker-smoke`) | image smoke 55, Kratos 109, identity resets 218, key page 15 | about 5 + 397 = 402 s (6.7 min) |
| `fuzz-smoke` | unchanged | 176 s (run 46140652504) |
| `gate` | section 7 | about 5 s |

Critical path: `classify` + `pilot-records` + `gate` = 10 + 1473 + 5 = 1488 s, about 25 minutes,
when a runner is free for every job. Runner time per run: 7044 s by the table, against
5094 + 1656 + 176 = 6926 s today; the difference is setup repeated in more jobs.

Build artefacts: none are passed between jobs. Each job builds what it needs in its slot's own
target dir, which persists between runs, so a build is incremental. Jobs that build Rust:
`rust` (all of it), `pilot-cert` (`check/pilot_custody_tls.py:65` builds `fbx-exchange`),
`fuzz-smoke` (its own `fuzz/target`). Uploading artefacts between jobs was not chosen: a
`check/ci_jobs.py` rule forbids cache actions (`:38-39`), and a warm incremental build is faster
than a transfer on this LAN; slice 5 measures the cold case.

Runners: four fbx-exchange runners per server, eight in all. One run's seven heavy jobs then
start at once; a second run at the same time queues for the rest. A runner holds one job at a
time, so a server holds at most four of our heavy jobs.

Headroom:

- Memory: with one `check` job running, MemAvailable never fell below 88 GB of 94 on server 1
  and 136 GB of 141 on server 2 (RUNNERS.md, 570 samples). So one heavy job used at most about
  6 GB. Four jobs: at most about 24 GB, plus `/dev/shm` (each test PostgreSQL is capped at 1 GB
  by `--tmpfs ... size=1g`). This fits both servers.
- CPU: 16 threads per server. `rust` uses all of them while it builds and tests; the pilot and
  spec jobs are mostly one-thread Python and Docker. With one runner, load1 averaged 2.6 and
  peaked at 14.4 on server 1 (RUNNERS.md). If V10 shows any job more than 30 % slower than its
  time alone, the plan drops to three runners per server and records the new median.

## 6. Docs-only pull requests

Docs-only means every changed file of the pull request is in this set, and no code names it:

- `specs/*.md`
- `README.md` at the root
- `docs/workspace.dsl`, `docs/raci.toml`, `docs/pilot-runbook.md`

Never docs-only, whatever they hold: `crates/**` (crate READMEs are compiled in by
`include_str!`, so clippy and rustdoc read them), `check/**` (`check/snapshot_encoding_*.md`
sit beside their checks), `deploy/**`, `fuzz/**`, `.github/**`, and every other path.

"No code names it": the classifier runs `git grep -F <path>` over `check/`, `crates/`, `deploy/`,
`fuzz/` and `.github/`, leaving out `check/repodocs.py` (it runs on docs-only PRs too). A hit makes
the file code. Two such files exist today: `specs/001zb-pilot-custody-deploy.md` (read by
`check/runbook_tfvars.py:9`, run by `check/pilot_deploy.sh:257`) and `docs/pilot-runbook.md` (read
by `crates/fbx-api/tests/recover_at.rs:2599`). A whole-directory reference, such as `ROOT / "specs"`
or a glob over `docs/`, makes every file in that directory code. Nobody keeps a list by hand.

What still runs on a docs-only PR: `classify`, `docs` (repodocs, which parses the README with
markdown-it-py and checks the model in `docs/`; `ci_jobs.py`; the classifier's selftest) and
`gate`. This repo's CI has no readability or Markdown lint step today
(`grep -rnwiE "readability|textstat|markdownlint|mdl" .github check` prints nothing), and this plan adds none.

A pull request that mixes docs with any other file runs everything. A push to `main` runs
everything, always: the classifier answers docs-only only for `pull_request` events.

Fail safe: the classifier writes `docs_only=true` only after it has listed the files and checked
each one. An empty list, an API error, a rename whose old path is code, or any crash gives
`docs_only=false` or a failed `classify` job; a failed `classify` makes `gate` red.

Tool: the changed-file list comes from `dorny/paths-filter` v4.0.3 (2026-08-05, commit
`ceb8a2b8f2d89434be7ff52d3de7ec3738c5cc9d`) with `list-files: json` and
`predicate-quantifier: every`. It reads the pull request's files from the GitHub API, so
`classify` asks for `pull-requests: read`. The "named by code" rule has no existing tool and is
`check/ci_paths.py` (hand-rolled, about 60 lines). Not yet spiked: slice 2 pins the action's real
output on a docs-only PR and on a mixed PR before the classifier relies on it.

Why GitHub path filters (`on.pull_request.paths-ignore`) are not used: a workflow skipped by a
path filter leaves its required check "Pending" for ever, and GitHub's docs advise against it
for required checks. A job skipped by its own `if:` reports success instead, which is why the
gate in section 7 is needed.

## 7. The gate: the one required check

New last job `gate`, on `[self-hosted, dl380]`, `if: always()`, `needs:` every other job in
`ci.yml`. It runs `re-actors/alls-green` v1.3.0 (2026-08-22, commit
`b5b5b37504aa4183270bd3d855c52a67f212be35`) with `jobs: ${{ toJSON(needs) }}` and
`allowed-skips` set to the heavy jobs only when `needs.classify.outputs.docs_only == 'true'`,
otherwise empty. So:

- any needed job failed or cancelled: red;
- a heavy job skipped on a code PR, for any reason: red;
- `classify` or `docs` skipped or failed: red.

Branch protection then requires `gate` alone, in place of `check`. The main session makes that
switch right after slice 1 merges, while the `check` job still exists, so no open PR is stuck.

Changes to `check/ci_jobs.py` (new rows in `check/ci_jobs_selftest.py`), for every workflow with
a `pull_request` trigger:

- G1: a job `gate` exists, with `if: always()`, `needs` equal to the set of every other job, and
  exactly one step, alls-green at the pinned commit, with `jobs: ${{ toJSON(needs) }}`.
- G2: every job other than `classify`, `docs` and `gate` has exactly
  `if: needs.classify.outputs.docs_only != 'true'` and needs `classify`; the jobs named in
  `allowed-skips` are exactly those jobs.
- G3: no service or container maps a fixed host port; no `run` text in the workflow names a
  literal `/dev/shm/` path or a `127.0.0.1:<number>` port other than 0.
- G4: every job's first `run` step after checkout sets the slot (`check/ci_slot.sh`) before any
  step that uses `CARGO_HOME`, `RUSTUP_HOME` or `FBX_CI_TOOLS`.

Today `ci_jobs.py` checks the workflow text only; it does not prove that each job ran. The gate
proves that at run time, and `check/test_inventory.py` still proves every test binary ran.

## 8. Verification

Tests first: each row's failing check is committed before its code, and its red output is kept
beside the slice's PR. No retries: an acceptance run with `run_attempt` above 1 does not count.

| # | Claim | Command | Red how (the wrong build) |
|---|---|---|---|
| V1 | `gate` is red when any needed job fails, is cancelled or is skipped on a code PR, and green on a docs-only PR with the heavy jobs skipped | Static: `python3 check/ci_jobs_selftest.py` (G1, G2 plants). Live: a do-not-merge PR with one planted `exit 1` step in `spec-node`, then one with a planted `if: false` on `rust`; `gh pr checks <n>` shows `gate` fail | `gate` without `if: always()`; a static `allowed-skips` list |
| V2 | The classifier answers docs-only exactly for the cases in section 6 | `python3 -I check/ci_paths_selftest.py`: specs only → true; README only → true; specs + one `check/` file → false; `docs/pilot-runbook.md` → false; `specs/001zb-…` → false; a crate README → false; empty list → false; a planted `ROOT / "specs"` reader → false for every spec; a planted crash → exit 1 and no output | Prefix match only; no code-reference check |
| V3 | Push events never skip | Selftest: `GITHUB_EVENT_NAME=push` with a specs-only list → false | Classify on every event |
| V4 | Two slots on one server run the same environment at once, and both pass | `check/test_env_parallel.sh` extended to two slots: two `test_env.sh` starts, two CI MinIOs, two `ci_minio_stop.sh` runs; each stop leaves the other slot's MinIO serving its bucket | Today's fixed `/dev/shm/minio-data` (C3) |
| V5 | A collision is detected, not masked | Same script: two runners with one `FBX_SLOT` → `ci_slot.sh` exits 1 naming both `.env` files; two MinIOs on one forced port → the second start fails with "address already in use", and nothing retries | A fallback to another port; a retry loop |
| V6 | Two cold downloads of one file at once both end with the checked file | `check/ci_tools_download_selftest.sh` (new): two `verified` calls on one empty cache through a local slow HTTP server | Fixed `.part` name (C6) |
| V7 | Two identity-reset runs at once both pass L.5 | Slice 3 on server 2: `python3 -I check/pilot_identity_local.py` twice at once from two slots | No marker lock (C7) |
| V8 | Every heavy job passes twice at once on one server | A do-not-merge trial PR (as #208 was) pins every job to one server with a per-server label and runs each heavy job twice; job start and end times from the jobs API show the overlap | Any of C1-C9 left in place |
| V9 | Median wall time | `gh api "repos/rahulgurjar1983/fbx-exchange/actions/workflows/ci.yml/runs?status=success&per_page=40"`, then the median of `updated_at − run_started_at` for runs after a given time (scratch script; gave 83.0 min, 12 runs, 2026-11-29) | — |
| V10 | No job is more than 30 % slower beside others than alone | Each job's time in the acceptance runs against section 5's figure, from the jobs API | — |
| V11 | No credential is ever written to the agent area | Section 9 check, run before every agent suite and by the slice 7 test with planted files | A warn-and-continue check |

## 9. The agent work area on server 2

- Directory: `/srv/data/agent-work/<slot>/` for slots `a1` and `a2`, owned by `rahul`, mode 700:
  `repo.git` (bare), `runs/<sha>/` (one clean checkout per suite), and the slot's tool home from
  `check/ci_slot.sh`.
- Sync, from the m93p: `git push ssh://rahul@192.168.68.122/srv/data/agent-work/a1/repo.git
  <sha>:refs/heads/work-<sha>`. Git sends only committed objects, over the m93p's ssh key; the
  server keeps only the public key. No GitHub remote is set up on the server, and nothing there
  fetches from GitHub with a token. Public downloads (crates.io, the pinned tool tarballs) work as
  in CI, which also checks out with `persist-credentials: false`.
- Run: `ssh … /srv/data/agent-work/bin/agent-run <slot> <sha> <suite>`. The script starts with
  `env -i` and a fixed `PATH` and `HOME`, so no variable from the ssh session reaches the suite;
  runs the credential check below; makes `runs/<sha>` with `git worktree add --detach`; sets the
  slot; and runs the suite inside `systemd-run --user --scope --unit fbx-agent-<slot>-<sha>`, so
  every process it starts is in one cgroup. Suites are the same commands CI runs (for example
  `check/pilot_deploy.sh`, or `cargo +1.96.0 test --workspace --locked` after `test_env.sh`).
- Cleanup, always, also after a cut ssh session: `systemctl --user stop` the unit (kills the
  cgroup), `docker compose down -v` for each Compose project whose working dir is under
  `runs/<sha>` (the rule `check/ci_cleanup.sh:41-50` uses), `check/test_env.sh stop`, and
  `rm -rf runs/<sha>`. One suite per slot at a time: the script holds
  `flock /dev/shm/fbx-agent-<slot>.lock` and refuses a second.
- Hard rule: no AWS or GitHub credential is ever written to the server by an agent. Before each
  suite the script fails (no warning mode) if any of these exist: `~/.aws`, `~/.config/gh`,
  `~/.git-credentials`, `~/.config/fbx`, a `~/.docker/config.json` with `auths`; an environment
  variable starting `AWS_`, `GH_` or `GITHUB_TOKEN`; or a secret found by `gitleaks dir` over
  `/srv/data/agent-work` (gitleaks, the maintained secret scanner, pinned by version and
  checksum; to spike in slice 7). The m93p side pushes only commits; it never copies files or
  environment over.
- Isolation from CI: agent slots have their own names, tool homes, MinIO dirs and port blocks,
  exactly as runner slots. The same V4 and V5 tests cover them.

Honest limit: the runners' own registration files (`.credentials` in each runner dir) are on
the server by necessity, and user `rahul` in group `docker` can read anything on the host. The
rule above stops agents adding credentials; it does not wall them off from the runner's. See
question 2.

## 10. Slices, each its own pull request, in build order

1. **Gate.** Add `classify` (it only reports) and `gate`; ci_jobs.py G1; V1 static rows. No job is
   skipped yet. After merge, the required check becomes `gate`. Proves: a red or cancelled job
   turns `gate` red (V1 live).
2. **Docs-only skip.** `check/ci_paths.py`, the `docs` job taken out of `check`, the `if:` on the
   heavy jobs, G2, V2 and V3. This plan's own follow-up PRs are the first docs-only users.
   Proves: a docs-only PR goes green in at most 3 minutes; a mixed PR runs everything.
3. **Slots in the scripts.** `check/ci_slot.sh`, `check` on `test_env.sh`, the C3, C6, C7 and C8
   fixes, G3 and G4, V4-V7. Still one runner per server, so nothing runs in parallel yet. Proves:
   two slots side by side pass, and one slot used twice is refused.
4. **More runners.** Three more fbx-exchange runners per server (RUNNERS.md "Add a runner
   instance", each with its `FBX_SLOT`), the network count and, if needed, the address pool;
   RUNNERS.md and plan 1f section 1 updated. Proves: V8 on each server.
5. **Split `check`.** Into `rust`, `pilot-records`, `pilot-cert` and `spec-node`; ci_jobs.py
   updated for the new job names. Proves: each job's time is within 30 % of section 5 (V10).
6. **Split `docker-smoke`.** Into `page` and `stack-smoke`, after a run of `page` alone shows it
   builds its own images. Proves: the acceptance number (V9) over the next 10 green code PRs.
7. **Agent work area** on server 2 (section 9), with V11. Proves: one agent suite and one CI run
   on server 2 at once both pass, and a planted credential file stops the suite before it starts.

## 11. Risks

- More jobs on one server may slow each job (CPU, disk). V10 measures it; three runners per
  server is the fallback.
- The scheduled `fuzz-journal` job (plan 1zf: three targets with `-fork=4` for 4 hours) may land
  on any `dl380` runner and take 12 threads from per-push jobs. See question 1.
- A first run on a new slot is cold: a full build, about 25 GB written. It happens once per slot.
- A classifier mistake that skips a needed check: limited by the fail-safe rules in section 6 and
  caught by `main`'s own full run after every merge (decision 3).
- Server 2 reset twice under load on 2026-11-27 before its DIMM was reseated (RUNNERS.md).
  More load per server makes a weak part show sooner; `sudo ras-mc-ctl --error-count` is read
  after each slice 4 trial.

## 12. Not in scope

- No change to what any check tests: the same commands, bounds and pins run, only in other jobs.
- Nothing moves to a schedule.
- Other repos (fbx-custody, fbx-workbench, fbx-ccxt) keep one runner per server; their own plans
  come later. The fbx-custody fixed `TEMPDIR_ROOT` is theirs.
- Disposable runners per job (Codex ruling 1 keeps them for when outside contributors arrive).

## 13. Open questions for the owner

1. Should scheduled jobs (`fuzz-journal`, `daily-audit`) run only on one server-2 runner, through
   a label such as `dl380-night`, so they never take per-push capacity? Recommended: yes; it
   needs a ci_jobs.py rule change, done in slice 4.
2. The agent area runs as `rahul` in group `docker`, which can read the runners' registration
   files on the same host. Accept this for now (both repos private, one owner; Codex ruling 1
   precedent), or give agents their own user with rootless Docker (a large spike, section 4)?
   Recommended: accept now, revisit before any outside contributor.

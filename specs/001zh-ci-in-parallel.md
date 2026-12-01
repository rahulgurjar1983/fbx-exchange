# Plan 1zh: CI in parallel on the two DL380 servers

Status: draft plan, 2026-11-29. Risk tier C: CI, check scripts and runner setup; no product code
and no change to what any check tests. Source: the owner's decisions of 2026-11-28 (below),
`~/claude/fbx-next/dl380-usb/RUNNERS.md` (runner setup) and
`~/claude/fbx-next/dl380-usb/nightly-suites-proposal.md` (ruling 7: one runner per server, so
fixed ports never collide). This plan replaces ruling 7 for per-push CI, and the first bullet of
plan 1f section 1, once slice 6 lands. Read on `main` 636ba66d. Revised after Codex review
round 1 (section 14). Slice 1 revised again on 2026-12-01 after merging `main` 3a95a3fe
(section 16).

## 1. Decisions already made (owner, 2026-11-28)

1. The `check` job splits into parallel jobs, and the servers get more runners.
2. Plan-only and docs-only pull requests skip the heavy jobs.
3. `main` no longer requires branches to be up to date. `main`'s own CI run after each merge
   stays, and a red `main` is fixed before any rollout. Already applied:
   `gh api repos/rahulgurjar1983/fbx-exchange/branches/main/protection --jq .required_status_checks`
   gives `strict: false`, contexts `["check"]`.
4. AI builder agents keep their session and every credential on the m93p box. They run heavy
   builds and tests over ssh in a work area on server 2 that is never sent a secret, with the
   same isolation as CI jobs (section 9 states the trust boundary).
5. Scheduled jobs (`daily-audit`, `fuzz-journal`) are pinned to one runner on server 2.

## 2. Goal and the number that proves it

Before: since CI moved to the DL380s (#215 merged 2026-11-27T17:21:39Z), the median wall time of
a green `pull_request` run, attempt 1, is 85.0 minutes over 13 runs (min 72.3, max 119.4). Wall
time is the last job's `completed_at` minus the run's `created_at`, so it includes the queue; the
median of each run's longest job queue (`started_at − created_at`) is 30.3 minutes (max 88.2).
Measured 2026-11-29 with the jobs API, as V9 in section 8 defines it (a scratch script; slice 6
commits it as `check/ci_timing.py`). Every one of those runs ran every job: nothing is skipped
today. Over the same window 23 `pull_request` runs were cancelled, 1 failed and 1 was still running.

Target: the median wall time of the first 10 green code pull request runs after slice 6, attempt
1 only, is at most 35 minutes. Docs-only runs are reported apart, with a target of at most
3 minutes. Both are targets; the times in section 5 are estimates until slices 4 and 5 measure them.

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
below was read in the files named; "today" means it is safe only because of that. The two
scheduled workflows share these runners too: `daily-audit.yml:26`, `:36-40` and
`fuzz-journal.yml:26`, `:38-43` run on `[self-hosted, dl380]`, set the shared `CARGO_HOME` and
`RUSTUP_HOME`, and call `check/ci_cleanup.sh` with no slot, so C3, C4 and C5 apply to them.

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
| C10 | A checkout's `test_env.sh` MinIO is not stopped by CI cleanup | `check/test_env.sh:5-10` names it `/dev/shm/fbx-minio-<tag>`; `check/ci_cleanup.sh:50-57` removes only the checkout's test databases, then `:59` calls `ci_minio_stop.sh`, which matches only `FBX_CI_MINIO_DATA` (`check/ci_minio_stop.sh:5`) | Once `check` uses `test_env.sh` (section 4), a cancelled job leaves its MinIO running and its data in `/dev/shm` |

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
  binary binds before it refuses, two test runs collide. Slice 5's same-job pair for
  `rust` (V8) decides it.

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
  A runner's slot comes from its own name, which the runner sets as `RUNNER_NAME` in every job:
  `fbx-exchange-dl380-<server>` is slot `r1`, `fbx-exchange-dl380-<server>-r<k>` (k 2-4) is slot
  `r<k>`. No `.env` line: the runner reads `.env` only when it starts, so a `.env` slot would need
  a runner restart on both servers before the first slot job; the name needs no server change
  (overseer ruling, 2026-11-29). Slice 5 names its new runners `fbx-exchange-dl380-<server>-r2`
  to `-r4`. `FBX_SLOT` set inside a runner job is refused; outside a runner job (agent areas)
  `FBX_SLOT` must be `a1` or `a2`.
- Every workflow that runs on these runners takes its slot the same way, before any second
  runner is enabled (slice 1): `ci.yml`, `daily-audit.yml` and `fuzz-journal.yml`. Their
  "own Rust, Cargo and tool homes" steps (`ci.yml:59-61`, `:200-203`; `daily-audit.yml:34-38`;
  `fuzz-journal.yml:35-40`) become one call of `check/ci_slot.sh`.
- The scheduled jobs run on one server-2 runner only, slot `r1` on server 2 (today's runner there),
  which carries the extra
  label `dl380-night` (decision 5). This moves to slice 5 (section 16): slice 1 must not ask for a
  label no runner has, and until slice 5 each server has one runner, so a scheduled job shares
  nothing with a per-push job. In slice 1 the scheduled jobs keep `["self-hosted", "dl380"]`. `check/ci_jobs.py` today requires every job to run on exactly
  `["self-hosted", "dl380"]` (`:12`, `:160-161`); the rule becomes: scheduled workflows run on
  `["self-hosted", "dl380-night"]`, all others on `["self-hosted", "dl380"]`. That runner
  also takes per-push jobs, so the overlap tests in section 8 (V8) run both scheduled jobs beside
  per-push jobs on server 2.
- New `check/ci_slot.sh` prints the slot's settings and fails when the runner's name gives no
  slot, the runner is not registered on this host (`~/actions-runner-*/.runner`), or another
  registered runner on this host holds the same slot (the error names both registration files):
  - `FBX_CI_TOOLS`, with `CARGO_HOME`, `RUSTUP_HOME`, the target dirs, `downloads`, `python`,
    `uv-cache` and `minio` under it (fixes C4, C5, C6). Slot `r1` keeps today's box-wide home
    `$HOME/.cache/fbx-ci`, so the merge changes no path on today's runners: no cold run and no
    copy step (section 16). Every other slot gets `$HOME/.cache/fbx-ci-<slot>`, which is not
    inside `r1`'s home. Cost: one cold fill per new slot; about 25 GB per slot (target-pr 13 GB + target-main 9.7 GB +
    Cargo 0.7 GB, `du -sh` on server 1, 2026-11-29). Free: 1.5 TB on server 1, 880 GB on server 2
    (`df -h /srv/data`).
  - `FBX_CI_MINIO_DATA`: `/dev/shm/minio-data` for slot `r1` (today's path), and
    `/dev/shm/fbx-<slot>-minio-data` for every other slot, so `ci_minio_stop.sh` matches only its
    slot's MinIO (fixes C3).
- Cleanup, keyed by slot, at the start and end of every job (C10): `check/ci_cleanup.sh` also runs
  `check/test_env.sh stop` for the job's checkout and `ci_minio_stop.sh` for the slot's
  `FBX_CI_MINIO_DATA`. A slot's runner holds one job at a time, so whatever the slot's paths hold
  at job start was left by an earlier job of that slot and is safe to remove.
  `test_env.sh` finds its MinIO by the PID file and also by an exact argv match read from
  `/proc/<pid>/cmdline` (argv 1 `server`, argv 2 the checkout's own data dir, owned by this
  user; never `pkill -f`), so a job cancelled after MinIO started but before its PID was written
  leaves nothing the next start or stop misses (Codex slice 1 round 1, finding 2).
- One-time migration (C11): a job of `main`'s code before slice 1, cancelled while its MinIO ran,
  leaves `<bin>/minio server /dev/shm/minio-data --address 127.0.0.1:9100` and its data. That
  path is slot `r1`'s own MinIO data, so `r1`'s `ci_minio_stop.sh` stops it and removes it at
  the next job start, as `main`'s cleanup does today; no other slot's cleanup touches it. No
  one-time script is needed (section 16 drops `check/ci_legacy_minio_stop.sh`, which would have
  failed every job once a host had two runners).
- The `check` job drops its service container and inline MinIO and calls `check/test_env.sh`,
  which gives a per-checkout container name and dynamic ports (fixes C1, C2). The settings the
  CI step checks today stay the same: `fsync`, `synchronous_commit` and `full_page_writes` off
  (already in `test_env.sh:58`), and `log_line_prefix` (added there, checked by the same step).
- C6: every `.part` name (also `check/pilot_cert_play.py:86`, found on 2026-12-01) gets the process id (`mktemp` in the same directory), and the file moves
  into place with `mv`, as today.
- C7: `pilot_identity_local.py` takes a host-wide `flock` on `/dev/shm/fbx-volume-marker.lock`
  around the life of the marker volume, so two runs take turns for that one step (218 s).
- C8: spike first: MinIO RELEASE.2025-10-15 with `--address 127.0.0.1:0`. If it serves and logs
  its port, `test_env.sh` and `minio_lock_race.sh` read the port from the log, from a complete
  newline-terminated `API: http://127.0.0.1:<port>` line only, the port 1-65535, read again on
  each poll while the started process lives (Codex slice 1 round 1, finding 1: a line read while
  half written gives a wrong port). Spike result (gurjar, 2026-11-29): it serves and logs
  `API: http://127.0.0.1:33807`, so the port block below is not needed. Otherwise each slot
  gets a port block `20000 + 100 × index`, below the kernel's dynamic range
  (`sysctl net.ipv4.ip_local_port_range`, 32768 by default), so Docker never hands it out.
- C9: count the networks at peak in the slice 5 trials (`docker network ls -q | wc -l` every
  5 s). If the peak passes half the pool, set `default-address-pools` in `daemon.json` to a
  /16 not on the LAN in /24 blocks (256 networks), as a RUNNERS.md machine setting.

## 5. The job split

The times below are estimates, not measurements of the split. Each is a step's own seconds in
run 46133888529, where every step ran alone on a warm cache, plus 27 s of setup (its steps 1-11).
They say nothing about the cost of a cold slot or of jobs sharing a server: `page` and
`stack-smoke` each build their own images (`check/page_e2e.py:177`, `check/docker_smoke.sh:125`),
and today those builds never run at the same time. Slice 4 measures each job alone; slice 5
measures them side by side (benchmark B1 below, V8 and V10 in section 8).

| Job | Steps (from today's `check` unless named) | Estimate |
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

Estimated critical path, if a runner is free for every job and sharing costs nothing:
`classify` + `pilot-records` + `gate` = 10 + 1473 + 5 = 1488 s, about 25 minutes. Runner time
per run by the table: 7044 s, against 5094 + 1656 + 176 = 6926 s today; the difference is setup
repeated in more jobs. Both numbers stay estimates until V9 and V10 measure them.

Build artefacts: open until benchmark B1 decides. Jobs that build Rust: `rust` (all of it),
`pilot-cert` (`check/pilot_custody_tls.py:65` builds `fbx-exchange`), `fuzz-smoke` (its own
`fuzz/target`); jobs that build images: `page`, `stack-smoke`, and the pilot jobs' test hosts.
The two choices are (a) each job builds in its slot's own target dir, which persists between
runs, and (b) one job builds and the others fetch the result with `actions/upload-artifact` and
`actions/download-artifact`. The `check/ci_jobs.py` rule at `:38-39` forbids only actions named
`cache`, so (b) is allowed.

Benchmark B1 (slice 5, on the trial runners, numbers kept with the slice's PR): for each job
that builds, its build time (1) cold, on an empty slot, (2) warm, after one run on the slot,
(3) warm with the other building jobs running at once on the same server, including the `page`,
`stack-smoke` and pilot image builds together, and (4) the upload plus download time of the
artefact choice (b) would pass, for the same files, at the same time of load. Rule: choice (b)
is taken only if it cuts the measured critical path of (3) by more than 2 minutes; otherwise (a).
The runner count also follows from B1 and V10 (below).

Runners: up to four fbx-exchange runners per server, eight in all. A runner holds one job at a
time, so a server holds at most four of our heavy jobs. One run has seven heavy jobs; a second
run at the same time queues for the rest.

Headroom:

- Memory: with one `check` job running, MemAvailable never fell below 88 GB of 94 on server 1
  and 136 GB of 141 on server 2 (RUNNERS.md, 570 samples). So one heavy job used at most about
  6 GB. Four jobs: at most about 24 GB, plus `/dev/shm` (each test PostgreSQL is capped at 1 GB
  by `--tmpfs ... size=1g`). An estimate that fits both servers; slice 5 samples MemAvailable
  every 5 s during the V8 trials.
- CPU: 16 threads per server. `rust` uses all of them while it builds and tests; the pilot and
  spec jobs are mostly one-thread Python and Docker. With one runner, load1 averaged 2.6 and
  peaked at 14.4 on server 1 (RUNNERS.md). If V10 shows any job more than 30 % slower than its
  time alone (slice 4's figure), the plan drops to three runners per server and records the new
  median.

## 6. Docs-only pull requests

Docs-only means every changed file of the pull request matches the allowlist, one file,
`check/ci_docs_only.toml`. Anything not on it runs everything. The list is conservative: an entry
is a document that no check skipped on a docs-only PR reads, and every entry carries its reason.
Its first contents:

- `README.md` at the root, `docs/workspace.dsl`, `docs/raci.toml`: read only by
  `check/repodocs.py` (`:72-73`, `:119`, `:182`), which runs on every PR in the `docs` job.
- `specs/*.md`, except `specs/001zb-pilot-custody-deploy.md`, which `check/runbook_tfvars.py:9`
  (run by `check/pilot_deploy.sh:257`) and `check/plan_w1_kinds.py:7` (run by
  `check/pilot_cert.sh:462`) read.
- Not on the list: `docs/pilot-runbook.md` (read by `crates/fbx-api/tests/recover_at.rs:2599` and
  `check/runbook_tfvars.py:8`), `crates/**` (crate READMEs are compiled in by `include_str!`, so
  clippy and rustdoc read them), `check/**` (`check/snapshot_encoding_*.md` sit beside their
  checks), `deploy/**`, `fuzz/**`, `.github/**`, the allowlist itself, and every other path.

How the list was found, and how it stays right. The reader audit is
`git grep -nE '"specs"|specs/|"docs"|docs/|README|ROOT\.r?glob|os\.walk|rglob\(' -- check crates deploy fuzz .github ':!check/repodocs.py'`
(run 2026-11-29 on this branch). It matches a path built from parts, such as
`ROOT / "specs" / "001zb-…"` (`check/plan_w1_kinds.py:7`), and tree walks, not only a literal
path. Every hit is reviewed and recorded in the allowlist file with what it reads: the two
readers above; prose mentions in doc comments and Markdown (for example
`crates/fbx-journal/src/record.rs:807-809`, `check/snapshot_encoding_3.md:3`); error messages
naming `crates/fbx-io/README.md` (`check/test_env.sh:47`, `check/minio_lock_race.sh:10`); and walks
over other trees (`check/ci_jobs.py:202`, `check/lints_deny.py:80`, `check/fuzz_journal.py:377`,
`check/iam_param_reads.py:327`, `check/pilot_secret_paths.py:110`, `:166`,
`check/pilot_cert_service.py:170`, `check/bitcoin_install_selftest.py:266-267`). The selftest
`check/ci_docs_only_selftest.py` runs the same audit in the `docs` job, which runs on every PR,
and fails when a hit is not in the recorded list or a recorded hit is gone. So the code PR that
adds a new reader is red until its author reviews the hit and, if it reads a listed document,
takes that document off the list in the same PR. Limit, stated plainly: a reader that names no
directory and walks no tree (a path from a variable set outside the repo) escapes the audit;
`main`'s full run after every merge (decision 3) is the backstop.

What still runs on a docs-only PR: `classify`, `docs` (repodocs, which parses the README with
markdown-it-py and checks the model in `docs/`; `ci_jobs.py`; the classifier's selftest) and
`gate`. This repo's CI has no readability or Markdown lint step today
(`grep -rnwiE "readability|textstat|markdownlint|mdl" .github check` prints nothing), and this plan adds none.

A pull request that mixes docs with any other file runs everything. A push to `main` runs
everything, always: the classifier answers docs-only only for `pull_request` events.

Fail safe: the classifier writes `docs_only=true` only after it has listed the files and checked
each one against the allowlist. An empty list, an API error, a rename whose old path is not on
the list, an allowlist that does not parse, or any crash gives
`docs_only=false` or a failed `classify` job; a failed `classify` makes `gate` red.

Tool: the changed-file list comes from `dorny/paths-filter` v4.0.3 (2026-08-05, commit
`ceb8a2b8f2d89434be7ff52d3de7ec3738c5cc9d`) with `list-files: json` and
`predicate-quantifier: every`. It reads the pull request's files from the GitHub API, so
`classify` asks for `pull-requests: read`. The action could match globs itself, but its
filters live in the workflow text, apart from the audit; so the action only lists the files and
`check/ci_paths.py` (hand-rolled, small) matches them against `check/ci_docs_only.toml`, the
one file the selftest also reads. Not yet spiked: slice 3 pins the action's real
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
- `classify` or `docs` skipped or failed: red;
- the heavy jobs skipped on a docs-only PR: green.

Protection, in steps. `check` stays a required status until the gate is proven:

1. Slice 2 adds `gate` while `check` still exists, and proves all four cases above live with the
   jobs that exist then (V1). Only then does the main session add `gate` to the required
   contexts, beside `check`.
2. Slice 3 turns on the skip and proves the allowed-skip case again with the real classifier
   (V2 live). Only then are the required contexts set to `gate` alone. This comes before slice 4
   removes the `check` job, so no open PR waits on a check that no longer exists.

Changes to `check/ci_jobs.py` (new rows in `check/ci_jobs_selftest.py`):

- G1 (`ci.yml`): a job `gate` exists, with `if: always()`, `needs` equal to the set of every
  other job, and exactly one step, alls-green at the pinned commit, with
  `jobs: ${{ toJSON(needs) }}`.
- G2 (`ci.yml`): every job other than `classify`, `docs` and `gate` has exactly
  `if: needs.classify.outputs.docs_only != 'true'` and needs `classify`; the jobs named in
  `allowed-skips` are exactly those jobs.
- G3 (every workflow): no service or container maps a fixed host port; no `run` text names a
  literal `/dev/shm/` path or a `127.0.0.1:<number>` port other than 0. Every port form GitHub
  passes to Docker is parsed (Codex slice 1 round 1, finding 3): `ports` items in Docker's short
  syntax `[ip:][host:]container[/proto]` with a bracketed IPv6 address (`[::1]:55432:5432`), a
  host port range, or a plain number; a mapping item (long syntax) and any item that does not
  parse are refused; `options` is split like a shell line and `-p`, `-pVALUE`, `--publish VALUE`
  and `--publish=VALUE` are parsed the same way, and `--network host` / `--net=host` is refused.
  A host port counts as dynamic only when it is empty (`127.0.0.1::5432`, `"5432"`). The file is
  read with YAML 1.2 integers, as GitHub reads it, so `8080:80` stays a string, not the
  base-60 number PyYAML would make of it.
- G4 (every workflow): every job's first `run` step after checkout sets the slot
  (`check/ci_slot.sh`) before any step that uses `CARGO_HOME`, `RUSTUP_HOME` or `FBX_CI_TOOLS`.
  The slot step runs unconditionally and first in effect (Codex slice 1 round 1, finding 4): its
  only keys are `name`, `run` and a positive integer `timeout-minutes`, so no `if`,
  `continue-on-error`, `env`, zero time limit or other key can skip it or change what it sees;
  only `actions/checkout` steps come before it. The time limit is allowed because plan 1zf's
  check S11 (`check/fuzz_journal_selftest.py`) requires every step of `fuzz-journal` to carry one
  (`main`'s homes step there had `timeout-minutes: 1`; CI run 46618647853 went red without it).
- G5 (every workflow, slice 5): a workflow with a `schedule` trigger runs every job on
  `["self-hosted", "dl380-night"]`; every other job runs on `["self-hosted", "dl380"]`. Until
  slice 5, every job, scheduled or not, runs on `["self-hosted", "dl380"]`, and a job asking for
  `dl380-night` is refused, because no runner has that label yet.

Today `ci_jobs.py` checks the workflow text only; it does not prove that each job ran. The gate
proves that at run time, and `check/test_inventory.py` still proves every test binary ran.

## 8. Verification

Tests first: each row's failing check is committed before its code, and its red output is kept
beside the slice's PR. Every row can go red at its slice with what exists at that slice. No
retries: an acceptance run with `run_attempt` above 1 does not count.

| # | Slice | Claim | Command | Red how (the wrong build) |
|---|---|---|---|---|
| V4 | 1 | Two slots on one server run the same environment at once, and both pass | `check/test_env_parallel.sh` extended to two slots: two `test_env.sh` starts, two CI MinIOs, two `ci_minio_stop.sh` runs; each stop leaves the other slot's MinIO serving its bucket | Today's fixed `/dev/shm/minio-data` (C3) |
| V5 | 1 | A collision is detected, not masked | `check/ci_slot_selftest.sh`: two registered runners whose names give one slot → `ci_slot.sh` exits 1 naming both registration files. No port is forced (C8: every MinIO asks for port 0), so `test_env_parallel.sh` asserts the port-0 request instead of a forced-port clash | A slot from a settable variable; a fixed port |
| V5a | 1 | The MinIO port is read from a whole log line only | `check/minio_lock_race_selftest.sh`: a stand-in MinIO writes its `API:` line in two parts with a pause between; the race check must reach the real port and pass. The same selftest runs `test_env.sh`'s and `minio_lock_race.sh`'s own port reader on a log that ends mid-line (no port), then on the finished line (the port), and on ports 0 and 65536 (no port) | Today's `sed` on the last, half-written line |
| V5b | 1 | A MinIO started but not yet recorded is still stopped | `check/test_env_parallel.sh`: a MinIO with the checkout's exact argv and no PID file (the window between start and PID write); `test_env.sh stop` stops it and removes its data; planted again, `test_env.sh` start stops it before its own MinIO starts | Today's stop by PID file only |
| V12a | 1 | The default slot is today's runner: same paths, so an interrupted old run is cleaned as today; and the cleanup still runs once a host has two runners | `check/ci_slot_selftest.sh`: runner `fbx-exchange-dl380-<n>` gets `FBX_CI_TOOLS`, `CARGO_HOME`, `RUSTUP_HOME`, the `PATH` entry and `FBX_CI_MINIO_DATA` exactly as `main`'s `ci.yml` sets them; `check/ci_cleanup_selftest.sh`: a slot's cleanup on a host with two fbx-exchange runners registered passes and leaves the other slot serving | `r1` on a new home (a cold first run, a migration step); the one-time script that refuses a host with two runners |
| V6 | 1 | Two cold downloads of one file at once both end with the checked file | `check/ci_tools_download_selftest.sh` (new): two `verified` calls on one empty cache through a local slow HTTP server | Fixed `.part` name (C6) |
| V7 | 1 | Two identity-reset runs at once both pass L.5 | On server 2: `python3 -I check/pilot_identity_local.py` twice at once from two slots | No marker lock (C7) |
| V12 | 1 | Cleanup at job start removes what an interrupted job of the same slot left, and nothing of another slot | `check/ci_cleanup_selftest.sh` extended: a planted `test_env.sh` environment (PostgreSQL and MinIO) and a planted slot MinIO for slot A, a live environment for slot B; cleanup as slot A removes all of A's and leaves B serving | Today's `ci_cleanup.sh`, which leaves the `test_env.sh` MinIO (C10) |
| V13 | 1 | Every workflow on these runners uses slots, and no job asks for a label no runner has | `python3 check/ci_jobs_selftest.py` (G3 and G4 plants, including each port form of G3, a skipped, soft-failing or env-changed slot step for G4, and any slot's tool home named in a step; a job on `dl380-night`), then `python3 check/ci_jobs.py` on the tree | Today's `daily-audit.yml:34-40` and `fuzz-journal.yml:35-43` (shared homes) |
| V1 | 2 | `gate` is red when a needed job fails, is cancelled or is skipped unexpectedly, and green on an allowed skip | Static: `python3 check/ci_jobs_selftest.py` (G1, G2 plants). Live, with the jobs of slice 2 (`check`, `docker-smoke`, `fuzz-smoke`, `classify`): do-not-merge PRs with (a) a planted `exit 1` step in `fuzz-smoke`, (b) `gh run cancel` while `check` runs, (c) a planted `if: false` on `fuzz-smoke`, (d) `classify` planted to answer `docs_only=true` with `fuzz-smoke` carrying the G2 `if:`; `gh pr checks <n>` shows `gate` red for (a)-(c) and green for (d) | `gate` without `if: always()` (a skipped required check passes); a static `allowed-skips` list |
| V2 | 3 | The classifier answers docs-only exactly by the allowlist | `python3 -I check/ci_paths_selftest.py`: specs only → true; README only → true; specs + one `check/` file → false; `docs/pilot-runbook.md` → false; `specs/001zb-…` → false; a crate README → false; the allowlist file itself → false; a rename from a code path → false; empty list → false; an allowlist that does not parse → exit 1; a planted crash → exit 1 and no output. Live: one docs-only PR and one mixed PR | A prefix match; a fail-open default |
| V3 | 3 | Push events never skip | Selftest: `GITHUB_EVENT_NAME=push` with a specs-only list → false | Classify on every event |
| V14 | 3 | A new reader of a document is caught | `python3 -I check/ci_docs_only_selftest.py`: the reader audit on the tree equals the list recorded in `check/ci_docs_only.toml`; plants: a new `ROOT / "specs" / "x.md"` reader → fail; a new `rglob` over the root → fail; a recorded hit removed → fail | An audit that matches literal paths only |
| V15 | 4 | Every split job exists in the gate and runs alone within its estimate's order | G1 and G2 selftests with the new job names; then the first runs of the split on the two runners (one per server): each job's own time from the jobs API, recorded as its time alone | `gate` `needs` missing a new job |
| V8 | 5 | Jobs that share a server at the four-runner peak all pass | Do-not-merge trial PRs (as #208 was) on the trial runners, each run pinned to one server by a per-server label, in batches of at most four jobs per server: same-job pairs (each heavy job twice at once: `rust`, `pilot-records`, `pilot-cert`, `spec-node`, `page`, `stack-smoke`, `fuzz-smoke`), mixed sets of four different heavy jobs, and on server 2 `daily-audit` and `fuzz-journal` (`gh workflow run` on `main`) beside three per-push jobs. Job start and end times from the jobs API show each overlap; MemAvailable, the Docker network count and `sudo ras-mc-ctl --error-count` are sampled. The trial PRs change `runs-on`, so their own `ci_jobs.py` step (G5) is red by design; they are closed unmerged | The same matrix on a branch with the C3 fix reverted |
| B1 | 5 | The artefact choice and the runner count follow from measured numbers | Benchmark B1 in section 5: cold, warm, warm under load (with simultaneous image builds), and upload plus download, per building job; numbers kept with the slice's PR | — (a measurement; the rule in section 5 applies it) |
| V10 | 5, 6 | No job is more than 30 % slower beside others than alone | Each job's time in the V8 trials and the acceptance runs against its slice 4 time alone, from the jobs API | — |
| V9 | 6 | The acceptance number | `check/ci_timing.py` (new): for `ci.yml` runs created after slice 6 merged, `event == pull_request` and `run_attempt == 1` only; per run it records event, PR, classification (docs-only if `classify` answered true), each job's queue (`started_at − created_at`) and the run's wall time (last job `completed_at` − run `created_at`). It reports the median wall time and median longest queue of the first 10 green code PR runs, the docs-only runs apart, and every run in that window that was not green, with its failing job. Its selftest over saved jobs-API JSON: a push run, an attempt-2 run and a docs-only run are not counted among the code runs; a failed run is listed | Counting `main` pushes or re-runs; one median over code and docs runs |
| V11 | 7 | Nothing secret is sent to the work area | Section 9 tests: a commit with a planted secret → `check/agent_send.sh` refuses before any transfer and the server's `repo.git` is unchanged; a planted variable in the m93p session → absent from the suite's `env` output on the server; a planted `~/.aws` on the server → `agent-run` refuses before the suite | A sender that scans after the push; a warn-and-continue check |
| V16 | 7 | An interrupted agent run leaves nothing behind | Cut the ssh session mid-suite; kill the suite's unit; let a suite pass its time bound. Each time the next `agent-run` on that slot finds and removes the unit, Compose projects, `test_env.sh` environment and `runs/<sha>`, and then passes; a CI run on server 2 at the same time passes | A cleanup that runs only on a clean exit |

## 9. The agent work area on server 2

Trust boundary, stated plainly. User `rahul` in group `docker` can read anything on server 2,
including the runners' registration files (`.credentials` in each runner dir). A suite run in the
work area can read them too. So the work area is not walled off, and this plan does not claim it
is. The guarantee is narrower: nothing secret is ever sent there from the m93p. It is enforced on
the m93p, before any transfer, by the sender. Accepted residual: the runners' registration files
are on the server by necessity and readable by the work area (both repos private, one owner;
Codex ruling 1 precedent). Question 1 asks the owner to confirm it.

- Directory: `/srv/data/agent-work/<slot>/` for slots `a1` and `a2`, owned by `rahul`, mode 700:
  `repo.git` (bare), `runs/<sha>/` (one clean checkout per suite), and the slot's tool home from
  `check/ci_slot.sh`.
- Sender, on the m93p: `check/agent_send.sh <slot> <sha>`. It first scans, with gitleaks (the
  maintained secret scanner, pinned by version and checksum; its real output is spiked in
  slice 7), every commit the server does not have yet: `gitleaks git` over `<server-head>..<sha>`,
  or the full history on the first send. Any finding stops it, with no warning mode, before
  anything is sent. Then it sends by `git push ssh://rahul@192.168.68.122/srv/data/agent-work/<slot>/repo.git
  <sha>:refs/heads/work-<sha>` (or a `git bundle` of the same range when push is not possible).
  Git sends only committed objects. The sender never copies files, env files or environment; ssh
  runs with no `SendEnv` (pinned in slice 7). The server keeps only the m93p's public key, has no
  GitHub remote and fetches nothing with a token. Public downloads (crates.io, the pinned tool
  tarballs) work as in CI, which also checks out with `persist-credentials: false`.
- Run: `ssh … /srv/data/agent-work/bin/agent-run <slot> <sha> <suite>`, installed from the repo's
  `check/agent_run.sh` at a reviewed commit (a RUNNERS.md step). The script starts with `env -i`
  and a fixed `PATH` and `HOME`, so no variable from the ssh session reaches the suite. It fails
  if `~/.aws`, `~/.config/gh`, `~/.git-credentials`, `~/.config/fbx` or a `~/.docker/config.json`
  with `auths` exists on the server: a tripwire for files a person put there, not a guarantee
  about what a suite writes. It then cleans the slot (below), makes `runs/<sha>` with
  `git worktree add --detach`, sets the slot, and runs the suite as a transient systemd user
  service, `systemd-run --user --unit fbx-agent-<slot>-<sha> -p RuntimeMaxSec=<bound>
  -p ExecStopPost=<slot cleanup>`, so every process is in one cgroup, the suite outlives a cut
  ssh session only until its time bound, and cleanup runs however the unit ends. The user
  manager outlives logout because `rahul` has linger set (RUNNERS.md machine setup). Suites are
  the commands CI runs (for example `check/pilot_deploy.sh`, or `cargo +1.96.0 test --workspace
  --locked` after `test_env.sh`); the bound is that job's `timeout-minutes` in `ci.yml`.
- Cleanup, keyed by slot, at every start and after every run: stop any `fbx-agent-<slot>-*` unit
  (kills its cgroup); `docker compose down -v` for each Compose project whose working dir is under
  `/srv/data/agent-work/<slot>/runs/` (the rule `check/ci_cleanup.sh:41-50` uses); in each
  leftover `runs/<sha>`, `check/test_env.sh stop`; the slot's CI MinIO by `ci_minio_stop.sh`; then
  `rm -rf` the leftover `runs/<sha>` and `git worktree prune`. One suite per slot at a time: the
  script holds `flock /dev/shm/fbx-agent-<slot>.lock` and refuses a second. So the next run of a
  slot is the recovery for any interrupted run of that slot, as a runner's job-start cleanup is
  for CI.
- Isolation from CI: agent slots have their own names, tool homes, MinIO dirs and port blocks,
  exactly as runner slots. The same V4, V5 and V12 tests cover them.

## 10. Slices, each its own pull request, in build order

Each slice's tests can go red, then green, with what exists at that slice.

1. **Slots in every workflow, and cleanup.** `check/ci_slot.sh` used by `ci.yml`,
   `daily-audit.yml` and `fuzz-journal.yml`; `check` on `test_env.sh`; the C3, C6, C7, C8 and C10
   fixes; ci_jobs.py G3, G4; slot `r1` on today's paths, so the merge needs no runner or server
   change. Tests: V4-V7 (with V5a, V5b), V12 (with V12a), V13. Still one per-push runner per
   server, so nothing new runs in parallel. Proves: two slots side by side pass, one slot used
   twice is refused, cleanup removes only its own slot's leftovers, and the default slot
   resolves to `main`'s paths.
2. **Gate, reporting beside `check`.** Add `classify` (it only reports) and `gate`; G1; V1 static
   and live with the jobs of this slice. Nothing is skipped. After V1 passes, `gate` joins `check`
   as a required context.
3. **Docs-only skip.** `check/ci_docs_only.toml`, `check/ci_paths.py`, the `docs` job taken out
   of `check`, the `if:` on the heavy jobs, G2. Tests: V2, V3, V14. Proves: a docs-only PR goes
   green with the heavy jobs skipped (its time reported); a mixed PR runs everything. After that,
   the required contexts become `gate` alone.
4. **Split, with concurrency held at one runner per server.** `check` into `rust`,
   `pilot-records`, `pilot-cert` and `spec-node`; `docker-smoke` into `page` and `stack-smoke`,
   after a run of `page` alone shows it builds its own images; ci_jobs.py updated for the new
   names. Test: V15. Wall time may rise while two runners carry seven jobs; slice 5 follows at
   once. Proves: every split job passes and has a measured time alone.
5. **Trial runners, overlap matrix and benchmark.** Three more fbx-exchange runners per server
   (RUNNERS.md "Add a runner instance", slots `r2`-`r4`, named `fbx-exchange-dl380-<server>-r<k>`),
   registered with the label `dl380-trial` only, so no ordinary job reaches them. Before the first
   one is registered, the operator adds `dl380-night` to server 2's `r1` runner, and a PR moves
   the scheduled workflows to it with G5 (V13's G5 plants). Tests: V8, B1, V10 on the trials; the Docker network
   count and, if needed, the address pool (C9). B1 decides the artefact choice; if it picks (b),
   that change is its own PR (tests first) before slice 6. Proves: every same-job and mixed-job
   overlap at the four-runner peak passes, including both scheduled jobs on server 2.
6. **Open capacity.** The trial runners get the `dl380` label in place of `dl380-trial` (or three
   per server, if V10 says so); RUNNERS.md and plan 1f section 1 updated; `check/ci_timing.py`
   and its selftest first. Proves: the acceptance number (V9) over the first 10 green code PRs,
   docs-only runs and failures reported apart, and V10 on the same runs.
7. **Agent work area** on server 2 (section 9): `check/agent_send.sh`, `check/agent_run.sh`.
   Tests: V11, V16. Proves: one agent suite and one CI run on server 2 at once both pass, a
   planted secret stops the send before anything moves, and an interrupted run is cleaned up by
   the next.

## 11. Risks

- More jobs on one server may slow each job (CPU, disk, simultaneous image builds). V8, B1 and
  V10 measure it before capacity opens; three runners per server is the fallback.
- The scheduled `fuzz-journal` job (plan 1zf: three targets with `-fork=4` for 4 hours) runs on
  the night runner, which also takes per-push jobs; for those hours server 2 has three per-push
  runners free and 12 of its 16 threads go to fuzzing. V8 runs that overlap.
- A first run on a new slot is cold: a full build, about 25 GB written. It happens once per slot;
  B1 measures how long it takes.
- A docs-only mistake that skips a needed check: limited by the allowlist, the reader audit and
  the fail-safe rules in section 6, and caught by `main`'s own full run after every merge
  (decision 3).
- Slice 4 runs seven jobs on two runners until slice 6; the wall time may be worse for those days.
- Server 2 reset twice under load on 2026-11-27 before its DIMM was reseated (RUNNERS.md).
  More load per server makes a weak part show sooner; `sudo ras-mc-ctl --error-count` is read
  after each slice 5 trial.

## 12. Not in scope

- No change to what any check tests: the same commands, bounds and pins run, only in other jobs.
- Nothing moves to a schedule.
- Other repos (fbx-custody, fbx-workbench, fbx-ccxt) keep one runner per server; their own plans
  come later. The fbx-custody fixed `TEMPDIR_ROOT` is theirs.
- Disposable runners per job (Codex ruling 1 keeps them for when outside contributors arrive).
- A separate user, rootless Docker or a VM for the agent area (section 4); see question 1.

## 13. Open questions for the owner

1. The agent area runs as `rahul` in group `docker`, so a suite there can read the runners'
   registration files on the same host (section 9). Confirm this accepted residual for now, or
   give agents their own user with rootless Docker (a large spike, section 4)? Recommended:
   confirm now, revisit before any outside contributor.

## 14. Codex review round 1 and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/plan-1zh-codex1.txt` (8 findings).
Rulings by the overseer; each finding was checked against the code first.

1. Scheduled jobs collide: ACCEPTED (confirmed at `daily-audit.yml:36-40`, `fuzz-journal.yml:38-43`).
   Every workflow moves to slots in slice 1, before any second runner; scheduled jobs pinned to
   one server-2 runner (G5); V8 runs both scheduled jobs beside per-push jobs.
2. Credential-free guarantee unenforceable: ACCEPTED. Section 9 now states the trust boundary;
   the guarantee is "nothing secret is sent", enforced by a gitleaks scan on the m93p before a
   push or bundle; no file or env copy; the server-side `gitleaks dir` scan and the env check after
   `env -i` are dropped; runner registration files are an accepted residual (question 1).
3. "No code names it" is not proof: ACCEPTED (confirmed: `check/plan_w1_kinds.py:7` builds a
   `specs/` path from parts, which `git grep -F` misses). Replaced by the allowlist
   `check/ci_docs_only.toml` with a recorded reader audit, tested in the always-run `docs` job (V14).
4. Gate proven too late: ACCEPTED. Slice 2 proves failure, cancellation, unexpected skip and
   allowed skip with the jobs that exist then; `check` stays required until slice 3's live proof.
5. Concurrency before the split is proven: ACCEPTED. The split lands at one runner per server
   (slice 4); new runners are trial-only until V8's feasible matrix (batches of at most four per
   server, same-job and mixed) passes (slice 5).
6. Cleanup misses `test_env.sh` and agent runs: ACCEPTED (confirmed: `check/ci_cleanup.sh:50-59`
   never stops the `test_env.sh` MinIO named at `check/test_env.sh:8`). Per-slot cleanup at job
   start (C10, V12); agent suites run as a time-bound systemd unit with `ExecStopPost` cleanup,
   and the next run of the slot recovers (V16).
7. Speed claims unsupported: ACCEPTED (confirmed: `check/ci_jobs.py:38-39` forbids only `cache`
   actions). Section 5 times are estimates; benchmark B1 (cold, warm, warm under load with
   simultaneous image builds, transfer) decides the artefact choice and runner count.
8. Acceptance measures the wrong runs: ACCEPTED. V9 counts the first 10 green code PR runs,
   attempt 1 only, recording event, classification, queue and wall time; docs-only and failures
   reported apart. The "before" figure was re-measured that way: 85.0 min over 13 runs.

## 15. Codex review of slice 1, round 1, and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/1zh-s1-codex1.txt` (5 findings on PR #248
head `bf1b4699`). Rulings by the overseer, 2026-11-29: all five ACCEPTED, each fixed with a
failing check first.

1. MinIO port read from a half-written log line (`check/test_env.sh:76`,
   `check/minio_lock_race.sh:46`): whole lines only (C8 above), V5a.
2. A cancel between MinIO's start and its PID write leaves it running (`check/test_env.sh:68-70`):
   exact-argv recovery (section 4, cleanup), V5b.
3. The port rule misses other mapping forms (`check/ci_jobs.py:85`): G3 parses every form, V13.
4. A skipped slot step passes the slot rule (`check/ci_jobs.py:90`): G4 unconditional and first, V13.
5. An old-branch MinIO on `/dev/shm/minio-data` is no longer cleaned: one-time C11 cleanup, V12a.

Also ruled: the slot comes from the runner's name, not a `.env` line (section 4).

## 16. Slice 1 after merging `main` 3a95a3fe (2026-12-01)

The overseer's brief of 2026-12-01: the slice must be safe to merge with today's one runner per
server, ask for no label or runner that does not exist, and the default slot must resolve to
`main`'s paths. Three changes follow, each with its failing check first.

1. Slot `r1` keeps `main`'s paths: `FBX_CI_TOOLS=$HOME/.cache/fbx-ci`, `CARGO_HOME` and
   `RUSTUP_HOME` under it, `$HOME/.cache/fbx-ci/cargo/bin` on `PATH`, MinIO data
   `/dev/shm/minio-data` (from `git show origin/main:.github/workflows/ci.yml`, the steps "this
   repo's own Rust, Cargo and tool homes" and "start MinIO"). Other slots get
   `$HOME/.cache/fbx-ci-<slot>` and `/dev/shm/fbx-<slot>-minio-data`. So the first job after the
   merge is warm, no copy or removal step is needed, and `check/ci_legacy_minio_stop.sh` goes:
   `r1`'s own stop covers the old MinIO. The test ports stay dynamic in every slot, `r1` too:
   `check` uses `test_env.sh` (C1, C2), and the tests read their URLs from the environment.
2. The scheduled workflows stay on `["self-hosted", "dl380"]` until slice 5 (G5 above).
3. `check/pilot_cert_play.py:86` wrote a fixed `.part` name (C6); it now uses `mkstemp`, as
   `check/bitcoin_install_selftest.py` does. V6 covers it.

Checked on `main` 3a95a3fe and slot-safe: `check/caddy_errors.py` (the stand-in exchange binds
port 0; the Caddyfile's admin endpoint is `off`); the funds stack
(`check/page_e2e.funds.compose.yaml`, ports inside its own network); the outage and order-check
stages of the page check (inside the page's own Compose project); the pilot deploy scenarios
added to `check/pilot_play.py` and `check/pilot_compose.py` (inside the privileged test hosts, or
`docker compose config` only); `fuzz-journal.yml`'s `FBX_FUZZ_HOME=/srv/data/fbx-fuzz`, shared by
the server but held by the workflow's own concurrency group `fuzz-journal`, so two runs never
overlap.

Not yet slot-safe, for a later slice (rare; none is a collision of two live jobs on one name):

- Compose projects named from the process id (`check/page_e2e.py:153`, `:255`, `:301`;
  `check/kratos_flows.py:577`): a project left by a cancelled job of one slot keeps its name
  until that slot's next job; a job of another slot whose process gets the same id would adopt it.
  Fix: a random suffix, as `check/docker_smoke.sh:13`.
- `check/caddy_errors.py:138-153` picks Caddy's port by bind-to-0, close, then reuse (C8). Caddy
  also writes its autosaved config under the shared `$HOME/.config/caddy`, which nothing reads.
- Privileged test hosts (`check/pilot_play.py:65`, `:417`; `check/pilot_cert_play.py:112`) and
  `check/pilot_front.py` containers and networks carry no Compose or test-env label, so a
  cancelled job's leftovers are removed by no cleanup. Random names, so no collision, but they
  hold memory and Docker address pool space (C9) until removed by hand.
- `crates/fbx-api/tests/binary.rs:1425-1472` set `FBX_LISTEN` to `127.0.0.1:8080` and the private
  listeners to `:8081` and `:8082` (section 3, not yet proven; slice 5's V8).


### Codex review of the merged slice, round 1 (class C), and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/ci-slots-codex1.txt` (5 findings and one
question, on head 524fb9fb). Rulings, each checked against the code:

1. `check/minio_lock_race_selftest.sh:139`, `:157` compare every `/dev/shm/fbx-minio-race.*` on the
   host before and after; another slot's live race check shows as a leftover. ACCEPTED, for slice
   5 (a false red only once a server has two runners): the check gets its own parent directory.
2. `check/test_db_volume_selftest.sh:22`, `:37` compare every dangling Docker volume on the host.
   ACCEPTED, for slice 5, same reason: select the test's own volumes by label.
3. `check/caddy_errors.py:138-151` port pick by bind-close-reuse. Already listed above; slice 5.
4. `check/ci_cleanup.sh:41` takes down any Compose project under the job's workspace, so a
   checkout nested in another slot's workspace would be taken. REBUTTED: no slot's checkout is
   nested in another's. Runner work dirs are siblings
   (`/srv/data/runners/actions-runner-<repo>[-r<k>]/_work`, RUNNERS.md) and agent runs live under
   `/srv/data/agent-work/<slot>/runs/` (section 9).
5. The host-wide marker lock of `check/pilot_identity_local.py:410` makes identity runs of several
   slots take turns (about 218 s each). ACCEPTED as a cost, not a collision: it is C7's fix by
   design. Slice 5's V8 measures `docker-smoke` beside others against its 50-minute bound.

Question: are today's registrations at `~/actions-runner-*/.runner`? Yes: read on both servers
on 2026-12-01 (`ssh ... 'for r in ~/actions-runner-*/.runner; do ...'`): `fbx-exchange-dl380-1` and
`fbx-exchange-dl380-2` are there, each giving slot `r1`.

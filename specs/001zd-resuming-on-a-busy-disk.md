# Plan 1zd: 503 resuming on a busy disk (issue #198)

Status: draft plan, 2026-11-25, after Codex review round 1 (section 13). Risk tier C: check
stacks only; no product code changes. Measured on
fbx-exchange `main` dc3e265d. Evidence is in `~/claude/fbx-next/design-review-2026-11-18/`:
`issue198-repro.txt` (this plan's reproduction, four runs), `plan1zc-build3-page-e2e-run1.txt`,
`-run2.txt`, `plan1zc-build3-r2-diagnosis.txt`, `plan1zc-build3-r2-funds-page-run2-198.log`,
`-run3-198.log` and `plan1zc-build3-flake-funds-page-run2.log`.

## 1. Goal

The page checks stop failing on 503 `resuming` when other builders load the box. The exchange
answers `resuming` only when its writer is truly behind its schedule. The clock rule (spec 1
Records 7) is not touched.

## 2. What the code does (proven by reading it)

| # | Fact | Where |
|---|---|---|
| C1 | **503 `resuming` is `Refusal::Opening`.** A request gets it when the writer is more than one seal interval behind (`seal(&r, false)` returns `Behind`), or when the request sealed one due time itself and the archive after it ran past the next one (`passed`). Cancels and cancel-all are taken while `Behind` | `crates/fbx-api/src/service.rs:1804-1805`, `:1158-1176`, `:1165`, `:1237`, `:1247`, `:1305`, `:1315`; `http.rs:4419-4423` |
| C2 | Only the 50 ms step catches up: it journals the missed times as `seal_skipped` `late` and seals the latest. The loop steps first in a turn, then takes one request | `service.rs:1098-1108`, `:1793-1830`; `http.rs:2523-2556`; `REQUESTS_PER_TURN` = 1 |
| C3 | One writer turn holds the seal's journal commits (`seal`, `outcome`, often `clock_sample`), the archive's bucket put and, under record format 2, the confirmation commit. A slow disk under the journal database or the bucket makes the turn longer than the interval | `service.rs:1855-1866`, `:1919`; `crates/fbx-server/src/writer.rs:727-775` |
| C4 | Every clock read spawns a process, `chronyc -n -c tracking`, bounded by `fbx_budget::CHRONY_READ_BOUND` (500 ms); past it the read is `chronyc took over 500 ms` | `crates/fbx-api/src/chrony.rs:43-66`, `:84-90`; `crates/fbx-budget/src/lib.rs:68` |
| C5 | In the image `FBX_CHRONYC` is `deploy/fbx-chronyc`, a `sh` script that `exec`s `chronyc`. In the page checks and the smoke it is `check/fixtures/trusted-chronyc`, a `sh` script that `echo`s one fixed line: no chronyd is asked at all | `Dockerfile:15-17`, `deploy/fbx-chronyc`, `check/smoke.compose.yaml`, `check/page_e2e.py:10-11` |
| C6 | A follower task reads every 200 ms (`CHRONY_EVERY`) and logs `chrony_read_failed: <why>` once when reads start failing, `chrony_read_ok` once when they recover | `crates/fbx-api/src/main.rs:970-990` |
| C7 | **The seal also reads, inline, on the writer's turn**: `self.clock.check().await`, which for this clock is one more spawn, bounded by 500 ms | `service.rs:1833`; `clock.rs:258-275`, `:366-373` |
| C8 | A failed read is a fault at once (error bound `u64::MAX`), until a read succeeds; a reading older than 1.5 s (`READING_MAX_AGE`) is a fault too. In a fault, new orders, modifies and withdrawals get 503 `clock` and seals are skipped as `clock` | `clock.rs:299-310`, `:313-327`; `service.rs:1144-1145`, `:1217-1218`, `:1285-1286`, `:1844-1846`; `http.rs:4409-4413` |
| C9 | The journal's clock fault span is set by what the writer observes (`observe`), so a writer stalled during a short fault journals a longer one | `service.rs:1697-1724` |
| C10 | The record format 2 confirmation stamp does not spawn: it takes the follower's cached reading and refuses it if the commit would land more than 500 ms after it | `service.rs:267-270`, `:1499-1502`; `writer.rs:745-770` |
| C11 | The pilot runs a 500 ms seal interval on a `t3.small` by default; its journal database is the `postgres` service of `deploy/compose.yaml` on the host's own disk; the local stacks run 1,000 ms | `deploy/aws/compose.pilot.yaml:28`; `deploy/aws/terraform/pilot/variables.tf:26-29`; `deploy/compose.yaml:19-27`, `:160` |

## 3. Measured (`issue198-repro.txt`)

No browser. `deploy/compose.yaml` with `check/smoke.compose.yaml` (the page checks' stack minus
Kratos and the page), the funds-page images retagged, 1,000 ms seals. A driver sends a signed GTC
order every 0.25 s and a cancel-all every tenth write for 300 s: 60 s as found, 150 s with added
load, then the rest. Added load: `cpu` is four `yes > /dev/null`; `io` is a loop of 1 GiB `dd ...
conv=fsync` on `/`, a 500 GB laptop HDD (`/sys/block/sda/queue/rotational` = 1). The rest of the box
already ran at 24-67% IO pressure (avg10 at each stack-up), and that pressure varied between runs. One
run per arm, not interleaved.

| Run | `resuming` (as found / load / after) | Longest run of `resuming` | `seal_skipped` late / records / clock | `chrony_read_failed` |
|---|---|---|---|---|
| cpu + io, data on disk | 0 / 19 / 12 | 9 writes over 41.4 s | 111 / 12 / 4 | 1, at load start, recovered in 94 ms |
| cpu only, on disk | 4 / 6 / 6 | 3 over 5.0 s | 5 / 0 / 0 | 0 |
| io only, on disk | 4 / 19 / 8 | 9 over 58.5 s | 119 / 19 / 0 | 0 |
| cpu + io, **postgres and MinIO data on tmpfs** | 0 / 0 / 0 | none | 0 / 0 / 0 | 0 |

With the data on tmpfs under the same load, write p90 was 311 ms. The `io` runs also gave 503
`records_unavailable` and `records_unavailable_pending` (the bucket over 5 s behind, the answer
fbx-custody #24 saw). A host-side spawn of the `trusted-chronyc` script never took over 101 ms in
any run.

## 4. Cause

**Proven by code.** A long `resuming` window is a run of writer turns longer than the seal
interval (C1-C3). Anything that slows a turn makes one: a journal commit, a bucket write, or the
seal's inline clock read (C7).

**Strong preliminary evidence (section 3).** On this box the long windows come from disk
contention: the journal database's and the bucket's writes wait behind other writes on the same
HDD. Disk load alone gave 58 s windows with no failed clock read. The same CPU and disk load with
both stores on tmpfs gave none. This is one run per arm, with background pressure that varied, so
it is not a proof.

**What it does not show.** It does not separate the database from MinIO: both moved to tmpfs
together. It does not rule out a contribution from slow but successful inline clock reads (C7):
those are not logged, and the host-side spawn timing is not the timing inside the container. The
one `chrony_read_failed` came at the moment load started; its journaled fault lasted 3.3 s because
the writer was stalled (C9).

**Still a guess.** Whether the pilot host's disk ever stalls this way. Its journal is on its own
EBS volume, which no other builder shares; section 8 lists what the pilot must measure.

## 5. Why the clock check exists (what must not weaken)

- **Spec 1 Records 7** (`specs/001-crypto-batch-demo.md:738-756`): chrony to the Amazon Time
  Sync endpoint alone; "the writer also reads the error before every seal"; an error above 1 ms
  (`CLOCK_BOUND`) or lost sync rejects new orders and modifies and skips seals as `clock`; "No
  batch is sealed on an untrusted clock". The model is MiFID's business-clock rule: every record
  time is traceable to UTC within a stated bound. Seals are time priority between batches (spec
  1 rule 1), so a seal on a wrong clock puts orders in the wrong batch.
- **Spec 1 part 2, Clock** (`specs/001-api-and-accounts.md:477-481`): it reads tracking before
  every seal and journals a sample on every change.
- **Spec 1d section 1**: a read that answers in 500 ms is a reading. A longer one is a fault,
  never trusted.
- **fbx-exchange spec 2, the lease budget** (`fbx-budget` `PATHS`, `op_bound`): every operation on
  a writer path is bounded, so the worst gap between lease renewals fits the lease. The `seal` path
  is `[COMMIT, CHRONY]`.
- **Record format 2, section 2** (C10): a confirmation stamp may be no older than 500 ms at its
  commit.

This plan touches none of these.

## 6. Options

- **A. The page-check stack keeps the journal database and MinIO data on tmpfs (chosen).**
  `check/page_e2e.compose.yaml` overrides `postgres` and `minio`: `volumes: !override []` and a
  1 GiB tmpfs at `/var/lib/postgresql/data` and at `/data`, as `check/test_env.sh:56` keeps the
  cargo tests' database on a 1 GiB tmpfs. MinIO runs as the secrets' owner, so its tmpfs is mode
  1777 (measured: it starts and serves in section 3's tmpfs run). Kratos's database lives in the
  same `postgres` service (`deploy/compose.identity.yaml:2-7`), so it moves too.
- **B. Leave the stacks, make the checks wait longer.** Rejected. The page already resends
  `resuming` (plan 1zc S25). A check that waits out 58 s windows hides a slow writer instead of
  testing the page.

**Coverage boundary of A.** No page check needs PostgreSQL or MinIO data to survive a container
restart, or asserts real fsync durability: `recovery_and_throttling`
(`check/page_e2e/browser.py:585`) injects an `off_chain` HTTP answer, and the harness takes the
stack down at its end (`check/page_e2e.py:86`). So tmpfs keeps every page check's purpose. It does
remove the page checks' incidental coverage of disk latency, full disks and persistence faults.
`check/docker_smoke.sh` stays on disk volumes, but it does not cover every such fault either; a
disk-backed restart or fault-injection check is its own plan if those faults are wanted.

**Not done, and why: the seal's inline clock read.** A first draft moved the seal's clock read off
the writer's turn onto the follower's cached reading, aged at most 700 ms. Review round 1 showed
that this weakens Records 7 (finding 1: a reading near the 1 ms bound, a lost sync or a leap
announcement can begin after the cached read, which the per-seal read would catch). It showed too
that 700 ms does not hold when two healthy reads are slow in a row (finding 2), and that the lease
paths were not fully audited (finding 6: the `request` path holds `CHRONY` too). The per-seal check
stays as it is. Reading chronyd's socket in-process, a larger read bound and `adjtimex(2)` are not
taken up either.

## 7. Recommendation

Option A only. It ends the repeated page-check failures with a check-stack change, and the
reproduction is strong preliminary evidence that it does. The load experiment is kept as a
repeatable script (`~/claude/fbx-next/design-review-2026-11-18/issue198-experiment/`, with a README): an
experiment, not a gate.

## 8. What the pilot must measure (follow-up for the go-live slice, not built here)

The pilot runs 500 ms seals on a burstable `t3.small` with its journal on the host's EBS volume
(C11). Before its result is used to judge any writer change, it should record:

| What | How | Pages when (proposed, from `fbx-budget`) |
|---|---|---|
| Writer turn duration | per seal, or the max per minute | a turn over the seal interval (500 ms) more than 5 times in a minute |
| Journal commit duration | per commit, max per minute | over `STATEMENT_BOUND` / 2 (1,250 ms) |
| Bucket write duration | per put, max per minute | over half of `bucket_put(lease)` |
| Clock read duration and failures | inline and follower, max per minute | over `CHRONY_READ_BOUND` / 2 (250 ms), or any `chrony_read_failed` |
| Skipped seals by reason | `seal_skipped` `late`, `records`, `clock` per minute | any `records` or `clock`; `late` above 1 a minute |
| EBS | CloudWatch `VolumeQueueLength`, `VolumeTotalWriteTime` / `VolumeWriteOps`, `BurstBalance` or the instance's `EBSIOBalance%` (names to be confirmed in that slice) | queue length above 1 for 5 minutes; write latency above 50 ms |
| CPU credits | `CPUCreditBalance`, `CPUSurplusCreditsCharged` | balance under 20% of its maximum |
| Disk space | host `df` of the journal's volume | under 20% free |

The thresholds are proposals, to be set in that slice with a baseline under representative load.

## 9. Build or buy (searched 2026-11-25)

- Option A uses Compose's own `tmpfs` and `!override`, already used in this repo
  (`deploy/aws/compose.pilot.yaml:40`; `deploy/compose.yaml` `tmpfs: [/tmp]`). Nothing to buy.
- For the clock read (not done, section 6): `chrony-candm` (crates.io, from Amazon, 0.1.2) is a
  Rust client for chronyd's command protocol, but it is GPL-2.0, which `deny.toml`'s
  `[licenses] allow` refuses. `chronyc -c tracking` stays chrony's documented interface.

## 10. Slices, checks first (each red before its code)

Slice 1 is this plan only. Slice 2 commits its failing check, then the change.

| # | Check | Red today because |
|---|---|---|
| 10.1 | `check/page_e2e.py`, once the stack is up and before the browser runs: from inside the running `postgres` and `minio` containers it reads `/proc/mounts` and requires a `tmpfs` mount at `/var/lib/postgresql/data` and at `/data`. It fails by name if the container or `cat` is missing, and prints `PASS: the page check's journal database and MinIO keep their data in memory (tmpfs)` | both directories are named volumes on the disk, so the mount lines say `ext4` |

The README's existing row for the page check (`python3 -I check/page_e2e.py ...`, every line
`PASS`) covers it; no new row.

## 11. Owner questions, with defaults

1. Page checks keep the journal and MinIO data on tmpfs, while `docker_smoke.sh` keeps disk?
   Default: yes, as `test_env.sh` already does for cargo tests.
2. Should the go-live slice add section 8's measurements and alarms? Default: yes.

## 12. Out of scope

The seal's inline clock read and any other writer change (section 6); the funds page check's
stack, which is not on `main` yet and inherits this overlay if it uses page_e2e's files; issue #196
(the cancel check); fbx-custody #24's harness (its `records_unavailable` is the same disk stall,
and option A's pattern may fit its stack too); the `resuming` message text ("journaling the
scheduled times missed while down"), which reads as a restart while the writer is only behind.

## 13. Done when

Slice 2's check is red on `main` and green after it; a whole `check/page_e2e.py` run is green;
CI is green.

## 14. Review round 1 (Codex, `plan1zd-review1-codex.txt`; rulings `plan1zd-answers.md`)

| # | Finding | Ruling |
|---|---|---|
| 1 | A cached clock reading weakens Records 7 | Accepted: the clock change is dropped (section 6) |
| 2 | 700 ms does not hold with two slow reads | Accepted: dropped with it |
| 3 | The experiment is preliminary, not proof | Accepted: section 4 reworded, with what it does not show |
| 4 | The tmpfs trade-off is narrower than stated | Accepted: coverage boundary in section 6 |
| 5 | The checks proved shape, not outcome | Accepted: the check reads the running containers' mounts (10.1); the load run is an experiment |
| 6 | The lease paths were not fully audited | Accepted: dropped with the clock change |
| 7 | The pilot has no measurement plan | Accepted in a small form: section 8, a follow-up |

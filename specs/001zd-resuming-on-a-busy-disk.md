# Plan 1zd: 503 resuming on a busy disk (issue #198)

Status: draft plan, 2026-11-25, not yet reviewed. Risk tier: A for part 2 (the clock check guards
every seal's time and the lease budget), C for part 1 (check stacks only). Measured on
fbx-exchange `main` dc3e265d. Evidence is in `~/claude/fbx-next/design-review-2026-11-18/`:
`issue198-repro.txt` (this plan's reproduction, four runs), `plan1zc-build3-page-e2e-run1.txt`,
`-run2.txt`, `plan1zc-build3-r2-diagnosis.txt`, `plan1zc-build3-r2-funds-page-run2-198.log`,
`-run3-198.log` and `plan1zc-build3-flake-funds-page-run2.log`.

## 1. Goal

The page checks stop failing on 503 `resuming` when other builders load the box. The exchange
answers `resuming` only when its writer is truly behind its schedule. The clock rule (spec 1
Records 7) keeps its full strength.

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
already ran at 24-67% IO pressure. One run per arm.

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

**Proven (code plus measurement).** The long `resuming` windows are writer turns longer than the
seal interval (C1-C3). They come from the journal database's and the bucket's writes waiting
behind other writes on the same disk: disk load alone gives them, and moving that data to tmpfs
removes them under the same CPU and disk load. On this box the other builders' Docker stacks and
builds supply that disk load.

**Proven not the cause here.** The clock read. With disk load alone there were 58 s windows and
no clock read failed. The one `chrony_read_failed` came at the moment load started. It was the
same stall hitting a spawn inside the container. Its journaled fault lasted 3.3 s only because the
writer was stalled (C9).

**Proven by code, but not measured as a cause.** The seal's inline spawn (C7) is on the writer's
turn. On a 500 ms interval (the pilot, C11) one slow spawn uses up the interval. It is a real
cause of `resuming`, but a second-order one.

**Still a guess.** Whether the pilot host's disk ever stalls this way. Its journal is on its own
EBS volume, which no other builder shares. It gets stalls only from the host itself: image pulls,
logs, a full disk.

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

Part 1 does not touch any of these. Part 2 keeps them all, with one stated change of wording.

## 6. Options

**Part 1: the checks' stacks.**

- **A. The page-check stack keeps the journal database and MinIO data on tmpfs (recommended).**
  `check/page_e2e.compose.yaml` overrides `postgres` and `minio`: `volumes: !override []` and a
  tmpfs at `/var/lib/postgresql/data` and `/data` (sized, as `check/test_env.sh:56` sizes the test
  database's at 1 GiB). This is what `check/test_env.sh` already does for the cargo test database
  (`check/test_db_volume_selftest.sh` holds it there). Measured: 0 `resuming` under the load that
  gave 58 s windows. `check/docker_smoke.sh` keeps disk volumes: it is the prod-like smoke, and its
  restart and install steps need a database that outlives a container.
- **B. Leave the stacks, make the checks wait longer.** Rejected. The page already resends
  `resuming` (plan 1zc S25). A check that waits out 58 s windows hides a slow writer instead of
  testing the page.

**Part 2: the clock read on the writer's turn.**

- **C. The seal decides on the follower's reading, with a stated age (recommended, after part
  1).** The seal stops spawning and takes `clock.reading()`. It trusts the reading only if its read
  began no more than `SEAL_READING_AGE` before the seal's decision. That is `CHRONY_EVERY +
  CHRONY_READ_BOUND` = 700 ms, in `fbx-budget`: a healthy follower always has a reading that young.
  An older reading skips the seal as `clock`, as a failed read does today. The seal path's budget
  becomes `[COMMIT]`. Records 7's "reads the error before every seal" becomes "decides on a reading
  begun at most 700 ms before the seal". Why this keeps the rule: chrony's error bound grows only
  by its dispersion rate between updates, microseconds a second for a disciplined clock, so 0.7 s
  is far inside the 1 ms bound. The confirmation stamp (C10) already trusts the cached reading in
  the same way.
- **D. Read chronyd's command port in-process instead of spawning `chronyc`.** One UDP `tracking`
  request and reply, under the same 500 ms bound, with no `exec`. This makes the follower cheap, but
  it needs a fake command server in place of `trusted-chronyc` in every stack and test. Later, and
  only if the pilot shows follower faults.
- **E. A larger read bound.** Rejected. It lengthens the lease budget's seal path and every
  stamp's age. With the read still inline it makes the writer later, not earlier.
- **F. A request that finds the writer `Behind` catches up itself.** Not in this plan. Issue #147
  kept `resuming` as honest back-pressure. Catching up would turn it into silent `late` skips while
  requests keep coming.
- **G. Read the kernel's time status (`adjtimex(2)`, no modes).** chronyd sets `maxerror`,
  `esterror` and `STA_UNSYNC` when it disciplines the clock (Linux clears `STA_UNSYNC` only with
  `rtcsync`, which the pilot host sets). The local chronyd runs with `-x` and never touches the
  kernel, and `maxerror` is not chrony's tracking bound. It needs a spike before any plan uses it.

**What a pilot host on t3/t3a sees.** Both are burstable. When CPU credits run out, each vCPU drops
to its baseline share. Then every spawn, and every commit's CPU, slows. The journal is on the
host's own EBS volume, so other builders cannot stall it, but the host's own image pulls and logs
can. With a 500 ms interval, C7's inline spawn alone can make one seal late. After C, a slow
follower shows as 503 `clock` and `seal_skipped` `clock`, which the page and the on-call page
already handle. Measuring the pilot's own turn times is the pilot smoke's job (section 10, question
3).

## 7. Recommendation

1. Part 1, option A now: it ends the repeated page-check failures with a check-stack change only,
   and the reproduction shows it does.
2. Part 2, option C as the next slice, after review: it takes the only spawn off the writer's
   turn, matters most at the pilot's 500 ms interval, and keeps every guarantee in section 5, with a
   stated age.
3. D waits on pilot evidence. E and B are rejected. F stays out. G waits on a spike.

## 8. Build or buy (searched 2026-11-25)

- **Part 1** uses Compose's own `tmpfs` and `!override`, already used in this repo
  (`deploy/aws/compose.pilot.yaml:40`, `deploy/compose.yaml` `tmpfs: [/tmp]`). Nothing to buy.
- **`chrony-candm`** (crates.io, from Amazon; 0.1.2, Feb 2024, docs.rs shows 0.1.3) is a Rust client
  for chronyd's command protocol, with `RequestBody::Tracking` and an async client. It fits D
  exactly, but it is **GPL-2.0**, and `deny.toml`'s `[licenses] allow` lists only permissive
  licences, so `cargo deny` refuses it.
- **chrony's packet format** is defined in `candm.h` (default port 323). A hand-written client for
  one request and one reply would have to work from the documented layout, not from copied GPL
  code.
- **`chronyc -c tracking`** is chrony's documented machine-readable output. C keeps it.
- **Kernel `adjtimex(2)`** is standard and needs only `libc`/`nix`; see G.
- Monitoring agents (Telegraf's chrony input, the Go `chrony_exporter`) either run `chronyc` or
  speak the same socket. None is a Rust library.

## 9. Slices, checks first (each red before its code)

Slice 1 is this plan only. Each later slice commits its failing checks first, then the change.

**Slice 2 (part 1).**

| # | Check | Red today because |
|---|---|---|
| 9.1 | `check/page_e2e_volumes_selftest.sh`: `docker compose ... config --format json` for page_e2e's files gives `postgres` a tmpfs at `/var/lib/postgresql/data` and `minio` one at `/data`, and neither a named volume. It runs with no Docker daemon needed (`config` only) and is added to CI's selftest step | both services mount named volumes |
| 9.2 | The proof run (not CI): `issue198-repro.txt`'s `run.sh`, moved to `check/resuming_under_disk_load.sh`, run with `LOAD=both` on the page_e2e files. Phase B shows 0 `resuming`, 0 `seal_skipped` `late` and 0 `records`. It fails hard if `yes`, `dd` or Docker is missing | on `main` the same run gave 19 `resuming` and 111 `late` |

**Slice 3 (part 2, option C).**

| # | Check | Red today because |
|---|---|---|
| 9.3 | `a_seal_takes_no_clock_read_on_the_writer_turn` (`crates/fbx-api/tests/service.rs`): a chronyc-fed `SystemClock` whose stub counts its runs, tokio's paused clock, no follower, ten seals due: 0 runs during the service's turns | `seal` spawns once per seal (C7): 10 |
| 9.4 | `a_seal_on_a_reading_older_than_its_age_is_skipped_as_clock`: one synchronised reading, then the paused clock moved by `SEAL_READING_AGE` + 1 ms; the due time is journaled `seal_skipped` `clock`, with no `seal` | `SEAL_READING_AGE` does not exist (does not compile) |
| 9.5 | `a_seal_on_a_reading_inside_its_age_seals`: the same at `SEAL_READING_AGE` - 1 ms; a `seal` is written | does not compile |
| 9.6 | `a_slow_clock_read_never_makes_a_write_resuming` (`tests/binary.rs`): the stub `chronyc` sleeps 450 ms (inside the bound), 500 ms seals; 20 faucet claims over 10 s answer 200, none `resuming`. Load can only add `clock` faults, which are counted, not failed on | each seal's turn spends 450 ms in the spawn |
| 9.7 | `the_seal_path_budget_has_no_chrony_read` (`fbx-budget`): `PATHS`' `seal` is `[COMMIT]` | it is `[COMMIT, CHRONY]` |

## 10. Owner questions, with defaults

1. Page checks keep the journal and MinIO data on tmpfs, while `docker_smoke.sh` keeps disk?
   Default: yes, as `test_env.sh` already does for cargo tests.
2. May a seal decide on a clock reading begun up to 700 ms before it, instead of a read at the
   seal? Default: yes, with the age in `fbx-budget` and spec 1 Records 7 reworded.
3. Should the pilot smoke journal the writer's turn times so the pilot's own `resuming` risk is
   measured, not guessed? Default: yes, in plan 1x's smoke.
4. May the exchange take a GPL-2.0 dependency (`chrony-candm`) if option D is ever needed?
   Default: no.

## 11. Out of scope

The writer's own speed on a slow disk (a product question only if the pilot shows it); issue #196
(the cancel check); fbx-custody #24's harness (its `records_unavailable` is the same disk stall,
and option A's pattern may fit its stack too); the `resuming` message text ("journaling the
scheduled times missed while down"), which reads as a restart while the writer is only behind.

## 12. Done when

Slice 2's selftest is red on `main` and green after it. The proof run shows 0 `resuming` in phase
B. Slice 3's checks are red on `main` and green after it. CI is green. Spec 1 Records 7 names the
age.

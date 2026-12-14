# Plan 1zg: failover and reconnection

Status: draft plan 4, 2026-11-29: draft 3 after Codex review round 1 (section 17), with the
slices renumbered so each can go red then green in order (section 8). Draft 3 was draft 2 after
one review round (section 16), plus section 15 (time to restore service, per failure class) and
the owner's decisions of 2026-11-28 (10.1). Plan only; nothing here is built. Risk tier A
(records, the writer lease, money) for slices 2, 4, 5, 7 and 8; tier B for slices 1, 3 and 6;
tier C for slice 9. Slice numbers in sections 16 and 16.1 are draft 3's.
Measured on fbx-exchange `main` 63852798, plan 1j draft 6 (PR #233, branch
`plan/1j-bounded-start`) and fbx-custody `main` 7febc6b. Codex is out until 2026-11-29; this
draft had fresh read-only review agents instead (section 16).

## 1. The requirement

The owner, 2026-11-28, verbatim: "Consider user expectations, if exchange goes down and needs to
auto fail over, fail over exchange needs to be ready within 60 seconds, need auto fail over or
reconnect for all clients and stakeholders."

On the same day he approved, for plan 1j: the full records check moves to the background after
serving; a 60 s start target; a recorded breach blocks later starts.

This plan reads the requirement as two rules.

- **R1.** After the serving exchange dies, hangs or loses its host, an exchange is serving again
  within the time section 15.4 sets for that failure class: 60 s when the exchange process
  fails, longer where an AWS part (host, disk, zone, database) is in the path. No acknowledged
  order or record is lost. Two writers never write (fencing).
- **R2.** Every client and stakeholder reconnects without a human: the web page, API users with
  keys (and the future ccxt adapter), the custody service, the verifier, operators and alerts.
  Each learns the truth (starting, standby, resuming, serving, paused, stopped) and resumes
  safely. No retry places an order twice.

**The clock** (every class in 15.4). It starts at the last moment the old writer could act: its last lease
renewal before it died. It stops when a client, through the public address, gets an order
accepted (200 on `POST /v1/orders`), not merely a 200 on `GET /v1/markets`: `markets` answers
while orders still get 503 `resuming` during the catch-up of missed seals (`http.rs:5176-5183`;
`crates/fbx-api/src/service.rs:1191`, `:1201`). Detection, lease expiry, start, the catch-up,
the traffic move and the client's retry all fall inside it.

## 2. What exists today (read from the code)

| # | Fact | Proof |
|---|---|---|
| E1 | **The lease is in the journal database, on the database's clock.** `fbx_acquire` takes it only once `expires_at` has passed, at epoch + 1. Every write function first calls `fbx_check_lease`, which reads the lease row `FOR SHARE` and refuses a stale epoch (`FB002`, fenced) | `crates/fbx-io/migrations/V18__lease_clock_and_release.sql:8-40`; `PERFORM public.fbx_check_lease` in V1, V10, V11, V13, V14, V15 |
| E2 | A takeover ends a stalled old session after `BLOCKER_GRACE` 5 s; writer transactions time out at 2 s | `crates/fbx-io/src/db.rs:20-27`, `:228-250`; `crates/fbx-budget/src/lib.rs:147`; spec 1 Records 3 (`specs/001-crypto-batch-demo.md:594-602`) |
| E3 | **The lease is 15 s** (`DEFAULT_LEASE` = `MIN_LEASE`). The pilot does not set `FBX_LEASE_MS`, so it runs 15 s | `crates/fbx-budget/src/lib.rs:96-98`; no `FBX_LEASE_MS` under `deploy/` (`grep -rn FBX_LEASE_MS deploy/`: no match) |
| E4 | **A clean stop gives the lease back.** On TERM or INT the next process starts at once. A killed process keeps the lease until it expires | `db.rs:401-418` (`release`); tests `a_terminated_exchange_releases_its_lease_and_the_next_starts_at_once` and `a_killed_exchange_keeps_its_lease_until_the_lease_clock_passes_it` (`crates/fbx-api/tests/binary.rs:1143-1162`) |
| E5 | **A second process does not wait for the lease. It exits.** `fbx_acquire` raises `held by` at once if the lease is live, and `leased()` returns the error. The killed-writer test asserts exactly this | `V18:24-27`; `crates/fbx-api/src/main.rs:1261-1272`; `binary.rs:1157-1160` (`stderr.contains("held by")`) |
| E6 | The binary binds its listeners, then takes the lease, starts the writer and the app, and only then serves. Until then connections are accepted and never answered | `main.rs:1362` (bind), `:1377` (lease), `:1411` (serve); plan 1j P5 |
| E7 | A writer that lost its lease answers 503 `stopped`, by its own monotonic clock, even before a statement fails | `crates/fbx-api/src/http.rs:2385-2398` (`Gate::Open if now >= lease_until`) |
| E8 | A stopped writer ends the process | `main.rs:1473` (`cause = app.stopped()`) |
| E9 | **Records are acknowledged only in the bucket.** A reply waits for its segment. A put is create-only; a second object under one key is an integrity breach | spec 1 Records 3 (`specs/001-crypto-batch-demo.md:516-621`); plan 1j section 2 |
| E10 | **Client order ids are the only write idempotency.** A repeated `client_id` returns the first answer and places nothing. The answers are engine state, so a restart keeps them | `crates/fbx-core/src/engine.rs:663-667`; `crates/fbx-server/src/book.rs:1947-1949`; spec 1 rule 2 (`specs/001-crypto-batch-demo.md:52-53`, `:619-621`) |
| E11 | **Modify, cancel and cancel-all have no id.** A client that lost the answer must read open orders and history, never resend blind. A request with `op` is refused 400 | `specs/001-api-and-accounts.md:426-436` |
| E12 | Withdrawals carry `client_id`; a repeat with the same terms answers the first id. Custody writes are "repeats are calls, not records" | `specs/001o-custody-routes-and-internal-api.md:84`, `:142-144`; `book.rs:1110-1150` |
| E13 | **No 503 carries `Retry-After`.** The 503 codes are `stopped`, `unavailable`, `clock`, `records_unavailable`, `records_unavailable_pending`, `resuming`, `paused`, `opening`, `records` and (internal) `price`. `unavailable` is already sent after the exchange may have acted | `http.rs:4394-4449`, `:4461-4465`, `:5017`, `:5224`, `:5245`, `:5680`, `:4795`; `crates/fbx-api/src/internal.rs:735`; `crates/fbx-api/src/auth.rs:347`; `grep -rni retry.after crates deploy/front/site` (no match outside tests) |
| E14 | **The custody lease survives an exchange restart for the same holder.** The new writer treats the row's holder as live for one custody lease (30 s) and renews it with the same token | `specs/001o-custody-routes-and-internal-api.md:474-478`; test `lease_takeover_and_restart_are_visible_over_http` (`crates/fbx-api/tests/http.rs:9363-9420`); `CUSTODY_LEASE` (`lib.rs:383`) |
| E15 | The custody service renews and runs one pass every 5 s; a call without a lease is bounded at 30 s. It calls the exchange; the exchange never calls custody | fbx-custody `crates/fbx-custody-service/src/lib.rs:28`, `:32`; plan 1p ports table (`specs/001p-pilot-host-and-operations.md`, section 4: pilot host to custody instance, every port refused) |
| E16 | The exchange's internal TLS certificate names one private IP | `deploy/pilot-cert/cert-ca.sh:67` (`subjectAltName=IP:$server_ip,IP:127.0.0.1`) |
| E17 | **One host holds everything.** PostgreSQL (journal, key store, Kratos) is a container with a named volume on the exchange host's 20 GB root disk | `deploy/compose.yaml:19-32`, `:193-195`; `deploy/aws/terraform/pilot/main.tf:788-815`; `aws ec2 describe-volumes` (`i-0b91afa53bb1e7aa7` has one 20 GB gp3) |
| E18 | **The exchange container restarts when it exits, never when it hangs.** `restart: unless-stopped`, no health check. The systemd unit is `Type=oneshot` around `compose up -d`, so it never restarts on an exchange exit; Docker alone does | `deploy/compose.yaml:146-171`; `deploy/aws/fbx-pilot.service:8-16`; D10 |
| E19 | Caddy proxies `/v1/*` and `/auth*` to one upstream, with no retry and no error page | `deploy/aws/Caddyfile.pilot.j2:17-20`; D11 |
| E20 | DNS: one A record to the Elastic IP, TTL 300 s | `deploy/aws/terraform/pilot/stack.tf:264-271` |
| E21 | **No snapshot or backup of the host's disk.** `aws ec2 describe-snapshots --owner-ids self`: 0; `aws dlm get-lifecycle-policies`: none; `aws backup list-backup-plans`: 0 (all `--profile fbx-pilot`, 2026-11-28) | commands left |
| E22 | **No alarm watches the exchange.** `aws cloudwatch describe-alarms` lists 11 alarms: custody, node, replication and SES. The nearest is `fbx-pilot-cert-health`: no healthy custody line for 5 min. Alarms mail through SNS | `describe-alarms` (2026-11-28); `deploy/pilot-cert/terraform/alarms.tf:133-146`; `deploy/aws/terraform/pilot/main.tf:621-624` |
| E23 | EC2 simplified automatic recovery is on: `MaintenanceOptions.AutoRecovery` is `default` on the exchange host (`t3.small`, `us-east-1d`) | `aws ec2 describe-instances` (2026-11-28); D5 |
| E24 | **The page.** Every fetch has a 15 s timeout. Only 429 backs off; other errors retry at the poll interval (max of 1 s and the seal). A failed poll shows "the exchange is not answering; retrying" | `deploy/front/site/app.js:228`, `:560-576`, `:617`, `:731`, `:1643-1655` |
| E25 | **The page loses the session view on a 5xx at load.** `boot()` shows the sign-in screen for any `whoami` answer that is not 200 or 403 `aal`, and on a network error. While the exchange is down, Caddy answers 502 for `/auth` | `app.js:328-348`; E19 |
| E26 | **The page can drop an unknown order outcome.** `guarded` treats only a network error and 503 `records_unavailable_pending` as "unknown". A 502 or 504 from Caddy, or 503 `stopped`, deletes the pending order. A 502 or 504 says "the request was refused"; a 503 `stopped` says "the exchange is not answering". The next order then draws a new `client_id` | `app.js:1797-1812`, `:1815-1822`, `:46`, `:1763-1770` |
| E27 | The page keeps a retry of an unknown order on the same `client_id`, never resends a cancel, and keeps withdrawal intents in local storage | `app.js:1782-1806`, `:1950-1955`, `:1420-1440` |
| E28 | Spec 1 sets production's database: "Amazon RDS for PostgreSQL Multi-AZ, which commits each write to a synchronous standby in a second availability zone". Hot standby is spec 4 | `specs/001-crypto-batch-demo.md:519-521`, `:809`; `specs/prod-requirements.md:72` ("A hot standby and a business continuity plan", MiCA Art. 76(7)(f), spec 4) |
| E29 | Losing the primary region is a manual runbook: trading stops; a new generation starts in the backup region behind one CloudFront front | `specs/001-crypto-batch-demo.md:622-660` |

The old stopped repo's HA drills (`fbatchex/artifacts/phase-39-ha-drills`) drove a Redpanda
quorum. That stack is gone; nothing is reused.

**Answer to "what idempotency exists today":** orders by `client_id` (E10), withdrawals by
`client_id` with term comparison (E12), custody writes by their own keys (E12), the faucet by
409 `faucet_used`. Modify, cancel and cancel-all have none (E11).

## 3. Gaps against R1 and R2

| # | Gap | From |
|---|---|---|
| G1 | A successor exits on a live lease; Docker's backoff then doubles (0.1 s, 0.2 s, ... up to 60 s). Attempts land near 12.7 s and 25.5 s after the kill, so the take comes about 10 s after a 15 s lease frees, plus each attempt's own start | E4, E5, D10 |
| G2 | A hung or frozen exchange is never restarted | E18 |
| G3 | The start is linear in the journal's age (29.5 min seen) | plan 1j P1 |
| G4 | A host loss is minutes at best (auto-recovery), and a disk loss is a rebuild that loses every identity | E17, E21, E23 |
| G5 | No 503 says when to retry; a dead process gives an untyped 502 | E13, E19 |
| G6 | The page shows "sign in" during an outage and can drop an unknown order | E25, E26 |
| G7 | Nobody is told the exchange is down | E22 |
| G8 | A second exchange address breaks custody's TLS and address | E15, E16 |
| G9 | Every process uses the holder name `fbx-exchange` unless `FBX_HOLDER` is set, and nothing under `deploy/` sets it, so a takeover cannot name who it took from | `main.rs:481` |
| G10 | Rule 3 below is not true today: `/auth`, `backup-position` and `rails` answer without the gate | `main.rs:1452-1455`; review finding 11 |

## 4. Rules this plan keeps

1. **One writer.** Only the database lease decides who writes and who serves. No health check,
   load balancer or operator decides it. Traffic follows the lease, never the other way.
2. **Acknowledged means in the bucket.** Failover changes nothing in Records 3. A record not in
   the bucket was never acknowledged, and its client retries by `client_id`.
3. **No answer without the lease.** A process without a live lease answers only 503 (E7).
   Slice 1 makes this true for `/auth`, `backup-position` and `rails` too (G10). The one
   exception is `GET /v1/live` (5.4): it carries only the process's state name, no exchange data.
4. **The clock rule stands.** No process writes before chrony is trusted.
5. **Every objective in 15.4 and every part of its budget is a constant in `fbx-budget`**, and a
   check measures the real outcome (an order accepted through the public address), not a proxy.

## 5. Design, in tiers

### 5.1 Tier 0: one host, the pilot today

**What it adds.**

- **The successor waits for the lease** (slice 2). On a live lease the binary stays up, answers
  503 `standby` (5.4), and asks again every 250 ms (a new retry loop; today `ACQUIRE_POLL`,
  `lib.rs:149`, paces only the blocker sweep, `db.rs:244`). This needs plan 1j slice 2's holding
  router. It replaces the exit of E5. Each process gets a unique `FBX_HOLDER` (G9): when the
  setting is unset, the default is `fbx-exchange-<pid>-<8 random hex digits>`, drawn once at
  start. On the take it prints `takeover: epoch <n> from <old holder> by <holder> after <ms> ms`,
  the old holder being the one the last `FB001` named (or `an unknown holder` if no try saw one).
- **What a standby asks again, and what ends it.** Each try for the lease is one bounded
  connect and `fbx_acquire`. Three typed answers mean "ask again": `FB001` (another holds a live
  lease); a take that ended fenced, which from `fbx_acquire` can only be `25P04`, its
  `LEASE_ACQUIRE_BOUND` spent waiting on the lease row (`fbx_acquire` never raises `FB002`, and a
  standby holds no lease to be fenced from); and a lost or refused connection, `IoError::is_connection`:
  no SQLSTATE at all (the socket failed or closed), class `08`, `57P01` to `57P03` (a shutdown, a
  crash, a start) or `53300` (too many connections). Every other error, `57P04` (the database
  was dropped), a refused password or a missing schema among them, ends the start. The class is
  read from the error's type and SQLSTATE, never from its text.
- **After the take, the standby re-runs every check it made before the lease whose answer can
  change while it waits**, before the writer starts. Re-run: the launch record and terms
  (`leased`), `check_backup_position` on that record, the clock trust (`check_trust` and the
  chrony health), 1j's `archive_walk` breach row (`Writer::start`), the pilot buckets' identity,
  location, versioning, object lock and replication (`check_archive`: an owner can turn
  replication off or change a bucket in AWS at any time), and the API journal and key store
  connections, opened again with the key store's schema installed only then, all within the new
  `TAKEOVER_CONNECT_BOUND` (7.5 s, half of `MIN_LEASE`, so the writer's first renewal still comes
  inside the lease it took). The bound is one deadline, taken on the process's monotonic clock
  just before the statement that takes the lease (`fbx_acquire`) is sent
  (`JournalDb::connect_asked`): the lease cannot have been acquired earlier than that instant, so
  the deadline never overstates the time left. The database's own acquisition time is not used:
  it is read on another clock, and a gap between the two clocks could overstate it. The session
  statement the connect sends after the acquisition (its `transaction_timeout`) counts against
  the deadline too. Each step after the take gets only the time left. The rule at the deadline
  is one for every outcome: an outcome reached after the deadline, a refusal among them, ends
  the start without a release call and leaves the lease to lapse; a refusal reached within the
  deadline (the launch terms, an archive check whose sibling steps also ended in time) releases
  the lease, and that release runs only in the time left, so a release still running at the
  deadline is dropped and the lease lapses. Either way the process exits at once. Lapsing is
  safe: the release is a call on the same connection that may be the late one, the process has
  started no writer and written nothing under its epoch, it exits with its sessions, and a
  successor takes only after expiry, at the next epoch. Not re-run, because nothing can change them while the process
  lives: the settings read from the environment (`FBX_BACKUP_POSITION` among them), the
  `FBX_LAUNCH_TERMS` file's content (read once and judged again against the journal under the
  lease), the bound listeners (held open by the standby, `try_clone`), the feed and chrony
  followers (they run all the time and the clock is checked again above), and the master key
  file (read into memory at start). The standby holds no database connection while it waits, so
  none can die. The service, and so the custody grace of E14, is built only after the take
  (`service.rs:296-300`).
- **A warm standby on the same host** (slice 4). A second exchange container runs the same image
  in standby mode on other ports. Caddy has both as upstreams, with an active health check on
  `GET /v1/status` (5.4), so traffic goes to the one that serves. A crash, a hang or a freeze of
  the writer stops its renewals; its lease expires; the standby takes it. The lease is the
  detector, so a frozen process (SIGSTOP, a stuck disk) is covered too, which a health check
  inside the process cannot do.
- **A watchdog in the binary** (slice 4). A plain OS thread, not a Tokio task, aborts the process
  when the server loop's beat (`WEDGED`, 5 s, `http.rs:51`, `:2395`) is older than a new budget
  `WATCHDOG_ABORT` (recommended 10 s). Docker then restarts it as the new standby. Without it, a
  wedged old writer keeps its container, and the host is left with no standby.
- **A self-probe on liveness, not on serving.** A process can hang where it still renews its
  lease: a stuck accept loop or `/auth` proxy. The lease then never lapses and no health check
  may move the writer (rule 1). So the writer probes its own `GET /v1/live` (5.4), dialled on
  the public listener's loopback address (`FBX_LISTEN`, `127.0.0.1:8080` in the pilot,
  `deploy/compose.yaml:160`), so the probe goes through the same accept loop and router as a
  client. `/v1/live` answers 200 in every state: `starting`, `standby`, `resuming`, `paused`,
  `stopped` and `serving` are all **responsive**. Only a refused or timed-out dial, no answer
  within the probe's own timeout, or a malformed body counts as a failure. After
  `SELF_PROBE_FAILS` (recommended 5 s of failures) it releases the lease and exits, and the
  standby takes it. So a long archive outage (`paused`), a slow catch-up (`resuming`) or a long
  clock wait never churns writers; draft 3 probed `/v1/status`, which answers 503 for those
  states, and would have.
- **A warm restore in Tier 0 too** (slice 4, if slice 2's measurement C4m needs it). The standby
  restores the snapshot and replays read-only while it waits, then after the take replays only
  the rows after its position and runs 1j's probe. Plan 1j's read-only reader has only `segment`
  and `segments_page` (1j section 4.2); this needs snapshot reads and a row page on it too.
- **Deploys without a gap.** Restart the standby on the new image first, then TERM the writer;
  its clean release (E4) hands over at once.

**Covered:** a crash, a kill, a wedged loop, a frozen process, a hang that still renews (by the
self-probe), a deploy. An out-of-memory kill is covered only if the kernel picks an exchange
process; on 2 GiB it may pick PostgreSQL (**OPEN**). **Not covered:** the host, its disk, its AZ, a PostgreSQL that does not come back after Docker restarts it (a PostgreSQL crash itself is F7-0 in 15.3, O4; the one
database container), Docker itself.

**Time budget (writer process fails, host fine):**

| Part | Bound | Source |
|---|---|---|
| Lease expiry, from the last renewal | 15 s | E3 |
| Standby notices | 0.25 s | `ACQUIRE_POLL` |
| Takeover: lease taken to orders accepted, re-checks and catch-up of missed seals included | 25 s, **a target, unmeasured** | new `TAKEOVER_BOUND`; slice 2 measures (C4m, 5.5); slice 4 asserts it (C4b) |
| Caddy moves traffic | 3 s: health interval 1 s, 2 fails, plus its health timeout; **OPEN until measured** | Caddy active health checks (D11) |
| The client's next try | 2 s: the page's status poll is capped at 2 s, whatever its write backoff | `app.js:617`; 5.4 |
| **Total** | **45.25 s** | |

Without the same-host standby (slices 1 to 3 only) a crash still fits if the container had run
over 10 s, so Docker's delay is back at 100 ms (D10), and the new process waits on the lease
(slice 2). A freeze does not fit: it is never detected.

**A host loss in Tier 0, honestly.** EC2 recovers the instance onto new hardware when the system
status check fails, keeping its IP, Elastic IP and EBS volumes (D5). Status checks run every
minute (D6); AWS states no recovery time. Then the host boots, Docker starts the stack in its
order (PostgreSQL with its health check, the setup jobs, Kratos, the exchange; unit timeout
900 s, `fbx-pilot.service:14`), and the exchange starts. **Estimate: 5 to 15 minutes, not
measured.** A stop and start of the instance in a rehearsal measures the boot-to-first-200 part
(drill T0-D5). An OS hang that fails only the instance check is not auto-recovered (D5); a
CloudWatch reboot alarm (three 1-minute periods, D5) adds at least 3 minutes. **A lost root
disk is worse:** no snapshot exists (E21), so the journal database, the key store and every
Kratos identity and session are gone. The records survive in the locked bucket. **No tool
rebuilds a journal from them today.** `fbx-recover-at` is a test fixture: its own header says
"a test fixture, not a recovery procedure", "it refuses every mainnet journal and is built only
with the `test-util` feature", and it works on an existing journal, deleting rows past a cut
(`crates/fbx-api/src/bin/fbx-recover-at.rs:1-5`, `:13-15`; `required-features = ["test-util"]`,
`crates/fbx-api/Cargo.toml:19`). It cannot fill an empty journal from the bucket. So slice 7
builds a production tool, `fbx-rebuild` (name a recommendation): it reads every segment from the
bucket into an **empty** journal database, checks each segment's hash chain and lock as the
archive walk does, rebuilds engine state by replay, and refuses a journal that is not empty.
Its drill (T0-D7) restores into an empty journal and compares balances, open orders and
`client_id` answers with what clients were told (C17). **The disk-loss restore target (O3,
lost disk) is not claimed until slice 7 is built and T0-D7 has passed.** After it, every tester
signs up again (the page already warns that sign-in details "cannot be rebuilt from the trading
records"). Hours, and a reset of accounts. A daily snapshot of the disk (slice 6, an estimate of a few US$ a month)
keeps the identities and keys, **and only those**: a day-old journal database is behind the
bucket, and a writer on it would define segments under existing keys with other bytes, an
integrity breach (`specs/001-crypto-batch-demo.md:605-618`); it would also roll back the key
store's `last_nonce` (`crates/fbx-api/src/keys.rs:1464`) and key fence. So a restore takes the
`identity` database and the key store from the snapshot (fencing keys again), and the journal
from the bucket with slice 7's `fbx-rebuild`. Slice 6 takes the snapshots; slice 7 writes the
runbook and drills it; neither restores the journal database from a snapshot.

**Cost:** compute none (same host). RAM on the `t3.small` (2 GiB) for a second exchange
process: **OPEN**, measured on the test env first; if it does not fit, the instance grows one
size (decision 10, 10.2). Alarms and snapshots: section 9.

### 5.2 Tier 1: a warm standby on a second host in the same region

**The crux is the database.** Both hosts must reach one journal database, and it must outlive
either host. Today it is a container on the writer's own disk (E17).

| Option | Durability | Database failover time | Monthly (us-east-1, 730 h) | Verdict |
|---|---|---|---|---|
| (a) RDS PostgreSQL Multi-AZ instance, `db.t4g.small` | synchronous standby in a second AZ (D1) | "typically 60-120 seconds" (D1) | US$47.45 + 20 GB gp3 Multi-AZ US$4.60 = **US$52.05** | spec 1's choice (E28); misses 60 s when the database itself fails |
| (a') same, `db.t4g.micro` (1 GiB) | same | same | US$23.36 + US$4.60 = **US$27.96** | RAM for journal + Kratos + key store **OPEN** |
| (b) RDS Multi-AZ DB cluster, 2 readable standbys, smallest `db.c6gd.medium` | semisynchronous: a commit needs one reader's ack (D2) | "typically under 35 seconds" (D2) | US$174.11 + 20 GB × US$0.345 = **US$181.01** | meets 60 s; no burstable class exists for it (D2); over budget |
| (c) Aurora PostgreSQL, writer + 1 replica, `db.t4g.medium` | storage across 3 AZs | "less than 60 seconds, and often less than 30 seconds" (D3) | 2 × US$53.29 + 20 GB × US$0.10 = **US$108.58** + I/O at US$0.20 a million (volume **OPEN**) | meets 60 s often, not as a bound |
| (d) Our own primary and replica with Patroni | synchronous mode keeps acknowledged commits (D15) | depends on its setup (etcd or Consul, 3 nodes) | 2 to 3 more hosts | hand-run; rejected, a managed option exists |
| (e) A separate single database host | one disk | a host loss again | about US$17 | moves the single point; rejected |

Prices: `aws pricing get-products --service-code AmazonRDS` (2026-11-28), section 13.

**Database, decided 2026-11-28 (10.1):** for the pilot, none of these now. Before mainnet, (a),
spec 1's choice: the 60 s objective does not have to cover a database failure, so Aurora is not
needed for that reason; a database failure has its own objective, 5 min (15.4, O4). A managed
failover is preferred over our own replication.

**What decides and fences.** Only the lease (rule 1). The standby waits in standby mode
(slice 2) on its own host. When the writer's host goes, the lease expires and the standby takes
it. **The same-host standby goes first:** a standby on another host asks for the lease only
`REMOTE_STANDBY_DELAY` (recommended 5 s) after it expires, so while the writer's host is healthy
a process failure stays on one host and needs no EIP move (O1 holds in Tier 1 too). When the
database fails over, the writer's statements fail, its lease lapses by its own
clock (E7), it stops (E8), and whichever process reconnects first takes the lease. A partitioned
old writer answers 503 `stopped` once its lease time passes (E7) and cannot commit (E1).

**Two caveats on fencing (OPEN, drills T1-D1 and T1-D3 pin them).** The process gate counts from
its monotonic clock before the renewal was sent (`db.rs:227`, `:262`); the database counts on
`clock_timestamp()` (`V18:1-4`). If the database fails over to a host whose clock runs ahead, or
the guest's monotonic clock skips a VM pause, an old writer can serve reads past the database's
expiry until its own `lease_until`. Writes stay fenced (E1). And during a database failover each
start exits fast, so Docker's delay never resets and climbs toward 60 s (D10): standby mode must
retry its connections itself rather than exit, and the drill measures it.

**How the standby stays inside the host objective (15.4, O3).** It runs with chrony trusted, its listeners bound, and its
database connection open. If slice 2's C4m measures a takeover over `TAKEOVER_BOUND`, slice 4
adds a warm restore (5.1) and slice 8 runs it on the standby host too: the standby restores the snapshot and replays, read-only, while it waits (on plan
1j's read-only reader, 1j section 4.2). After the take it replays only the rows after its
position and runs 1j's probe. Every row it replayed is on the chain the new writer then extends,
so no rule of spec 1 changes.

**How traffic moves.**

| Option | Time | Monthly | Verdict |
|---|---|---|---|
| The new lease holder moves the Elastic IP to itself (`ec2:AssociateAddress` with reassociation) once after the take. While it holds the lease it reads the association (`ec2:DescribeAddresses`, a read) every 2 s and calls `AssociateAddress` again **only when the address is on another instance**, so a delayed call by an old holder is undone within one read interval plus one call | not documented (D7): **OPEN**, measured in drill T1-D2, with the instance credentials and the EC2 API reachable; budget 10 s | the EIP exists; **remap charge unverified**: AWS says repeated calls "may be charged" (D16), and the EC2 and VPC pricing pages it points to list no remap price (read 2026-11-29); draft 3's "none" was wrong | **recommended, if** T1-D2 and T1-D5 pass and the remap cost is confirmed; else the NLB row |
| Route 53 failover records with a health check | 10 s checks (D8) × threshold (1 to 10) + TTL + browser DNS caches we cannot bound | US$0.50 + US$1.00 for 10 s checks (D8) | rejected: not bounded |
| A Network or Application Load Balancer with health checks | 5 s interval × 2 fails = 10 s to mark unhealthy (D9); time to stop routing not documented | US$16.43 + capacity units (D9) | alternative if the owner prefers no AWS write from the hosts |

An EIP is regional, so it moves between AZs. The hosts' role gains only the right to associate
that one address.

**The stale-holder race, and how it is bounded.** An old holder can send `AssociateAddress`
before it is fenced, and AWS can apply that call after the new holder's own call. The address
then points at the old host until the new holder's next read finds it there: at most 2 s plus
one call. Meanwhile the old host answers only 503 `stopped` once its lease time has passed (E7)
and cannot commit (E1), so a client is delayed, never given a wrong answer. Two rules keep the
window short: a process calls `AssociateAddress` only while its own lease has at least half its
time left (7.5 s of 15 s, E3), and never retries a failed call after that; and a process that
reads the address on another instance while it holds no lease never moves it. Drill T1-D5 holds
a stale holder's call back with a test hook and releases it after the takeover, then measures
how long the address stays wrong. Before slice 8 picks the mechanism, it records the EIP's
measured move time, the race window and the confirmed remap cost beside the NLB's (US$16.43 a
month plus capacity units, D9); owner decision 3 (10.2) chooses on those numbers.

**Identity and custody on failover.**

- **Kratos** runs on both hosts against the shared `identity` database, with the same secrets,
  so a session cookie stays valid on either. The standby also needs the master key and the CSRF
  key files (`main.rs:262-325`). Only the lease holder proxies `/auth` (the proxy is
  in the exchange, `main.rs:1452-1455`).
- **Custody** (slice 5, fbx-custody) lists every exchange address and calls the one that answers
  `POST lease` 200; 503 `standby` sends it to the next. The internal certificate names every
  exchange IP (E16 widened). The same change serves Tier 0's two ports. The custody lease carries
  over (E14). The verifier and the operator tool follow the same rule.
- **TLS for the public name.** The standby needs the certificate before it holds the EIP. Copy
  Caddy's data from the writer's host in the play, or let both hosts get their own by DNS-01
  (Let's Encrypt allows 5 duplicates a week, D13). **OPEN**, chosen in slice 8.

**Covered:** everything in Tier 0, plus the loss of the writer's host, disk or AZ (with the
standby in another AZ). **Not covered within 60 s:** a database failover under (a) (60 to 120 s
by itself, its own objective O4, 5 min), a region loss.

**Time budget (writer's host lost, database up):**

| Part | Bound | Source |
|---|---|---|
| Lease expiry | 15 s | E3 |
| Standby notices | 0.25 s | `ACQUIRE_POLL` |
| Takeover | 25 s target | `TAKEOVER_BOUND` |
| The other host's extra wait | 5 s | new `REMOTE_STANDBY_DELAY` |
| EIP move | 10 s, **OPEN**; it is an EC2 API call, with no SLA, and may be slow or refused during an AWS event | D7; drill T1-D2 |
| The client's next try | 2 s, if its fetch to the dead host is cut short; a fetch already sent there hangs up to the page's 15 s timeout (`app.js:228`), so the page aborts in-flight reads when `/v1/status` changes | 5.4 |
| **Total** | **57.25 s** (57.25 − 2 + 15 = 70.25 s for a client whose fetch was in flight to the dead host, unless the page aborts it; 5.4 page item 5 aborts it on the serving transition, so the design figure is 57.25 s; **OPEN** until C10b and T1-D2 measure it) | |

With a database failover the sum is the database's time plus a takeover: (a) 60 to 120 s + 25 s;
(b) under 35 s + 25 s; (c) often under 30 s + 25 s; each plus Docker's grown restart delay unless
standby mode keeps the process up (above). Only (b) is near a bound, at about US$181 a
month for the database alone.

**Cost of Tier 1 for the pilot**, line items a month at 730 h:

| Item | Price | Month |
|---|---|---|
| Standby `t3.small` | US$0.0208 an hour | US$15.18 |
| Its root disk, 20 GB gp3 | US$0.08 a GB-month | US$1.60 |
| Its public IPv4, unless it reaches AWS through endpoints or the NAT | US$0.005 an hour | US$3.65 |
| Database (a), `db.t4g.small` Multi-AZ | US$0.065 an hour | US$47.45 |
| Its storage, 20 GB gp3 Multi-AZ | US$0.23 a GB-month | US$4.60 |
| Cross-AZ traffic | **OPEN** (price not returned by the pricing query; volume unmeasured) | small |
| RDS backup storage beyond the free amount; S3 gets for a warm restore | **OPEN** | small |
| **Total** | | **about US$72.48** |

With (a') the total is about US$48.39; with (c) about US$129.01 plus I/O. The pilot account's
budget is US$200 a month and it had spent US$102.97 from 11-01 to 11-28
(`aws budgets describe-budgets --account-id 688090942172`). Plans 1x and 1zb have more spend
queued. Any of these is an owner decision.

### 5.3 Tier 2: across regions

Spec 1 already says what happens (E29): trading stops, the on-call runs a recorded runbook, a new
generation starts in the backup region behind one CloudFront front, and records after the
backup's last verified record may be lost (`specs/prod-requirements.md`, Operator row 2). That
is not a 60 s failover, and this plan does not change it. Tier 1 must not block it. So: the lease
stays in the database (a new region gets a new database and a new generation); clients reach
one hostname and never an address; the 503 protocol (5.4) is the same in every region; and the
traffic move stays a replaceable step (EIP now, CloudFront origins later).

### 5.4 Clients and stakeholders, all tiers

**One protocol for "not serving right now".**

- Every 503 carries `Retry-After` in whole seconds and a typed `code` (RFC 9110, D14).
- New codes: `starting` (plan 1j slice 2) and `standby` (this plan: a process without the lease).
  Existing codes keep their meaning (E13).
- A new `GET /v1/status`, on every listener, never waiting for the archive: 200
  `{"state":"serving", ...}` only while this process holds the lease and serves; otherwise 503
  with `state` one of `starting`, `standby`, `resuming`, `paused`, `stopped`. It is what Caddy's
  health check, the page, the gates and the alarms read.
- A new `GET /v1/live`, on every listener: 200 `{"state":"<state>"}` in **every** state, so it
  says only "this process answers". It is what the self-probe (5.1) reads, never Caddy or a
  client. It is kept apart from `/v1/status` so a valid non-serving state never counts as a
  hang.
- Caddy answers for a dead process, and splits its errors by **when** they happened. Today
  Caddy proxies with no error handling at all (`deploy/aws/Caddyfile.pilot.j2:17-20`). Slice 1
  adds a `handle_errors` block with two paths:
  - **A failed dial** (connection refused, or the dial's own timeout, before any request byte is
    written): JSON 503 `unreachable` with `Retry-After: 2`. Only this path is "surely not
    applied". Caddy retries it for up to 2 s (`lb_try_duration 2s`); D11 says a failed
    connection may always be retried, because the exchange never saw the request.
  - **Anything after the request was sent** (the upstream closed the connection, reset it, or
    did not answer within the response timeout): JSON 502 `upstream_lost` with `Retry-After: 2`.
    Its outcome is **unknown**: the exchange may have applied the write. Caddy never retries it.
  Which field of Caddy's error tells the two apart is **not stated** in D11 (`{err.status_code}`
  is 502 for both, as far as the docs say). So slice 1 starts with a spike: run the pinned Caddy
  version against a fixture upstream for four cases (port closed; dial timeout; close after the
  request is read; no answer) and record the error placeholders each sets. If no field
  separates a dial failure from a lost response for certain, **every** Caddy error becomes
  `upstream_lost` (unknown) and `unreachable` is dropped. A guess never decides "safe to retry".

**Which answers mean "not done".** A write is surely not applied only when its answer is 503
with `starting`, `standby` or `unreachable` (no writer saw it), `resuming` or
`records_unavailable` (refused by the service task, `service.rs:1168-1201`), `clock` or `paused`
(refused by the writer, which writes nothing for them: `http.rs:3914-3926`, `book.rs:1126-1131`),
or a 4xx. Every other outcome (a timeout, a dropped connection, 502 `upstream_lost`, any other
502 or 504, 503 `stopped`, `unavailable`, `records_unavailable_pending`) is **unknown**. Slice 1
pins the list with a check per code (C5b), and C7 tests both Caddy paths with a
non-idempotent write: an order, and a cancel.

**The page** (slice 3).

1. Keeps the session. A 5xx or a network error at load shows "the exchange is restarting; you
   stay signed in" and retries; it shows the sign-in screen only on 401 (fixes E25).
2. Shows the true state from `/v1/status` in its status line.
3. Waits `Retry-After` (or doubles from 1 s, with jitter, to 60 s) before resending reads and
   writes on any 5xx and network error, not only 429 (fixes E24's gap). Its `/v1/status` poll is
   apart and never waits over 2 s, so it sees the return within the budget. When the status
   changes, it aborts reads still in flight.
4. Never resends a write whose outcome is unknown without its id. An unknown order stays
   pending and is retried on the same `client_id`; a cancel is never resent (keeps E27, fixes
   E26).
5. **A serving transition wakes a pending order.** The status poll keeps the last state it saw.
   When it changes from any other state to `serving`, the page at once:
   - aborts an order request still in flight to the old process (its outcome becomes unknown;
     safe, because the retry carries the same `client_id`, E10);
   - cancels the backoff timer of every pending order whose last answer was "not applied" or
     "unknown", and resends each now, on its own `client_id`, with the same terms;
   - drops any `Retry-After` wait taken from a 5xx: a `Retry-After` is the server's estimate of
     how long it is unavailable (D14), and a `serving` answer from the same public name ends that
     estimate. A 429's `Retry-After` is a rate limit, not an outage, and is always kept: for
     the reads, and for each pending order whose last resend was answered 429, which the
     wake-up leaves to its own wait (C10c).
   A cancel is still never resent. So the page's part of the budget is the poll's 2 s plus one
   request, whatever the write's backoff had grown to. C10b tests it end to end.
6. **Nothing but an answer drops a pending order.** A pending order leaves the page only on 200,
   a typed 409 or 401. In particular it stays, and is resent on its own `client_id` once the
   exchange serves, when a write's 403 `aal` starts a second-factor step-up whose session read
   gets a 5xx (the page shows "the exchange is restarting; you stay signed in" and then returns
   to trading with the order, C10d), and when a history read answers 409 `off_chain` (the page
   reads its records again from the recovery point; the order, whose record may have been in
   the lost tail, is resent on its `client_id`, C10e). A pending order belongs to the account
   that placed it: when a session read names another account (another tab signed in as
   someone else on the shared browser session), the page sends none of them and drops them with
   "order not sent: you are now signed in as a different account" (C10g). The Retry button keeps
   a 429's wait too: inside it, it says when the order is sent by itself and sends nothing
   (C10h).
7. **The second-factor screen keeps the session too.** A 5xx on the settings flow that opens
   the second-factor screen shows "the exchange is restarting; you stay signed in", as item 1
   does at load, and returns to that screen by itself; never the sign-in screen (C10f).

**API users, and the future ccxt adapter** (slice 1 writes the guidance in the API reference).

- Retry reads with `Retry-After`, then backoff with jitter.
- Poll `GET /v1/status` while waiting; on `serving`, end a 5xx's `Retry-After` wait and resend
  a pending order on its own `client_id` at once (the page's item 5).
- Retry `POST /v1/orders` only with the same `client_id`; re-sign it with a fresh timestamp
  (the window is 5 s, `SIGNED_REQUEST_WINDOW`, `lib.rs:63`).
- After an unknown modify, cancel or cancel-all, read `GET /v1/orders/open` and history first
  (E11).
- On a new generation (a region recovery only), read `/v1/markets` again before signing.
- The ccxt adapter maps the 503 codes to ccxt's exchange-unavailable errors (**OPEN**, its plan).

**Custody** (slice 5, fbx-custody). Keep its 5 s tick and its holder id across exchange
restarts (E14, E15). New: honour `Retry-After`, try every listed exchange address, treat
`standby` as "next address", and never treat `starting` or `standby` as a lease loss.

**Operators and alerts** (slice 6). Who is told, and how fast:

| Event | Signal | Who | How fast |
|---|---|---|---|
| The public status is not `serving` | Route 53 health check on `https://<domain>/v1/status` (30 s, 3 fails), its CloudWatch alarm to the SNS alerts topic | the operator, by mail | about 2 to 3 minutes (**estimate**) |
| A takeover happened | the exchange's log line `takeover: epoch <n> from <holder>` | the operator, next log review; a page once logs ship to CloudWatch (**OPEN**: no agent on the exchange host) | |
| The host failed a status check | CloudWatch `StatusCheckFailed_System` with the recover action; `StatusCheckFailed_Instance` with the reboot action (D5) | AWS acts; the operator is mailed | 2 to 3 minutes |
| Testers | the page's status line | everyone on the page | at the next poll |

### 5.5 Where the 25 s takeover comes from

Plan 1j's `START_BOUND` (target 60 s, its owner decision 2) runs from the container's start and
includes up to 15 s of lease wait. A failover cannot spend 60 s on the start alone. So this plan
adds `TAKEOVER_BOUND`: from the lease taken to an order accepted inside the host, target 25 s. It
holds 1j's probe (about 0.1 s), the snapshot restore and up to an hour of replay
(`SNAPSHOT_EVERY`, `lib.rs:34`). Slice 2 measures it with the 1j fixture (C4m). If it is
over 25 s, slice 4's warm restore is required, not optional, and it lands in slice 4 before the
bounded-takeover acceptance check C4b.

**C4m, measured** (slice 2, PR #249, commit 0b318b48, 2026-11-29, server 2 with a CI job
beside it, 20 runs of
`cargo test -p fbx-api --test binary a_takeover_over_an_old_journal_accepts_an_order_within_the_takeover_bound -- --nocapture`
over 1j's old journal of 5,000 segments): from the lease row's new epoch to an order accepted on
the standby's own listener, **min 4733 ms, median 5066 ms, max 6868 ms**
(`design-review-2026-11-18/1zg-s2-20-runs.txt`). That is under `TAKEOVER_BOUND` (25 s) by more
than 3.6 times at its worst, so this number does not make slice 4's warm restore required.
The test fails past `TAKEOVER_BOUND`, as 1j's start test fails past `START_BOUND`. Slice 2's
review fixes add the pilot bucket checks and the key store install inside the take; the 20 runs
after them are recorded in `1zg-s2-20-runs-r2.txt`.

### 5.6 The availability alarm as built (class B, 2026-12-14)

The pilot exchange refused to start for 13 hours on 2026-12-13 (2,396 restarts) and no page
reached the owner: every alarm in `deploy/aws/terraform/pilot` is fed by the stack itself.
`availability.tf` adds the outside probe C15 needs: an `aws_route53_health_check` of type
`HTTPS` on `https://pilot.fbatchex.com/v1/markets`, port 443, every 30 s, failure threshold 3,
and an `aws_cloudwatch_metric_alarm` on `AWS/Route53` `HealthCheckStatus` on the stack's primary
provider (us-east-1), where Route 53 publishes health-check metrics only, statistic `Minimum`,
period 60, threshold 1, `treat_missing_data = "breaching"`, paging `fbx-pilot-alerts` on ALARM
and on OK. The path is the route the reverse proxy sends to the exchange and that needs no
session, the route W8 and plan 1p's external check use; it answers 200 only while the exchange
serves. This is the crash-loop detector; 5.4's `/v1/status` check remains the serving-state
signal. C15 remains the live proof: this section builds the resources and their offline plan
test only.

Build or buy (searched 2026-12-14): the managed Route 53 health check, not a hand-rolled
prober. A prober on the host or in this stack dies with the failure it must report; Route 53
checks from outside the account, and its metric feeds the existing alarm and topic.

Cost, a month: Route 53 health check US$0.50 for an AWS endpoint plus US$1.00 for HTTPS
(published Route 53 pricing, read 2026-12-14); one CloudWatch alarm US$0.10. **About
US$1.60, to be confirmed at apply.** The "up to 50 health checks for AWS endpoints" free
offer (D8, A47) may apply to this endpoint; if it does, the check is US$0.00 and the total is
US$0.10.

## 6. Build or buy (searched 2026-11-28)

- **Database failover:** RDS Multi-AZ instance, Multi-AZ DB cluster, Aurora, Patroni (D1-D3,
  D15). Managed options are preferred. None replaces the lease: they keep the data, not the
  writer's uniqueness.
- **Process supervision:** Docker restarts on exit only (D10); systemd's `WatchdogSec` needs
  `sd_notify` from the process (D12), which a container does not pass by default. Tools that
  restart "unhealthy" containers need the Docker socket, which is root on the host. A warm
  standby on the lease needs none of these and also covers a frozen process. The in-process
  abort is a few lines on the existing beat.
- **Traffic:** EIP, Route 53 failover, NLB and ALB (D7-D9). Caddy's own active health checks
  route between two local upstreams (D11).
- **Journal rebuild from the bucket (slice 7):** the bucket holds our own segment format with
  its own hash chain (spec 1 Records 3), so no outside tool can read it; PostgreSQL's own
  backups (`pg_basebackup`, RDS point-in-time restore, A36) restore a database, not our
  segments, and a database restored to an older point is the integrity breach of 5.1. So the
  tool is hand-rolled on the existing replay and archive-walk code (`crates/fbx-server/src/replay.rs`,
  `crates/fbx-io/src/archive.rs`). Recorded here as the build-vs-buy answer; slice 7 searches
  again before it starts.
- **Retry semantics:** RFC 9110 `Retry-After` (D14). The IETF draft "The Idempotency-Key HTTP
  Header Field" (draft-09, D14) is the standard to adopt when modify and cancel get ids (owner
  decision 6); today's `client_id` already does the same job for orders.

## 7. Checks (each red without its slice)

Each check is red on the tree before its slice and green after it, in slice order (section 8).
No check uses a part a later slice builds. C4m is a measurement, recorded in 5.5; its failure
line is the target `TAKEOVER_BOUND`, the way 1j's start test fails past `START_BOUND`.

| # | Check | Red how | Slice |
|---|---|---|---|
| C5 | `every_503_carries_retry_after` (every refusal path in `http.rs` tests) | no header (E13) | 1 |
| C5b | `each_503_code_is_classed_applied_or_unknown` (one case per code in 5.4's list; a write refused with a "not applied" code leaves no record, checked in the journal) | no list exists | 1 |
| C6 | `status_answers_the_true_state` (starting, resuming, paused, stopped, serving; `standby` is added by C3 in slice 2) | no route | 1 |
| C6b | `live_answers_in_every_state` (`/v1/live` is 200 while `/v1/status` is 503 `starting`, `resuming`, `paused` and `stopped`) | no route | 1 |
| C7 | `caddy_splits_a_failed_dial_from_a_lost_answer` (docker smoke, the real Caddy image. (a) the exchange stopped: `/v1/markets`, `/auth/sessions/whoami` and `POST /v1/orders` get JSON 503 `unreachable` with `Retry-After`. (b) an `FBX_TEST_PAUSE` point after the commit and before the reply, the exchange killed there: `POST /v1/orders` and `POST` cancel get 502 `upstream_lost`, never `unreachable`, and history shows the order applied exactly once. If slice 1's spike finds no field that separates the two, (a) also expects `upstream_lost`) | today an empty 502 for both (E19) | 1 |
| C1 | `a_successor_waits_for_a_killed_writers_lease_and_serves` (binary: kill -9 the writer; a second process started at once answers 503 `standby`, then serves within lease + `TAKEOVER_BOUND`; its stderr says `takeover: epoch <n> from <the killed writer's holder>`) | today the second process exits `held by` (`binary.rs:1157-1160`) | 2 |
| C2 | `an_old_writer_is_fenced_at_commit` (binary, deterministic: the writer opens a write transaction and holds it at an `FBX_TEST_PAUSE` point; its lease row is forced expired by `fbx_test_db::advance_lease_clock`; a standby asks for the lease at epoch + 1. Case (a): the old transaction still holds the lease row `FOR SHARE` (E1), so the take waits; after `BLOCKER_GRACE` the takeover ends the old session (`db.rs:230-246`); the old writer, released, finds its `COMMIT` failed, never applied. Case (b): the old writer's lease check ran before the take and its next statement runs after it: refused `FB002` (`V18__lease_clock_and_release.sql:15`). In both, the new holder commits an order and the journal holds no record of the old epoch after the take. A second case runs three processes, each its own `FBX_HOLDER`, and reads from the database that each take is epoch + 1 and no record carries a stale epoch) | no standby mode; draft 3's 50 ms sampling could miss an overlap | 2 |
| C2b | `a_standby_reruns_its_checks_after_the_take` (a breach row in `archive_walk` written while the standby waits; the take refuses. `FBX_BACKUP_POSITION` is a setting and cannot change while the process waits, 5.1) | the pre-lease checks run once | 2 |
| C2b' | `a_standby_asks_each_pilot_bucket_check_again_after_the_take` (binary, production settings: the pilot clients reach a test stand-in for the two AWS buckets through `FBX_TEST_PILOT_S3_ENDPOINT`, a `test-util` endpoint, so the real `check_pilot_bucket` and `check_pilot_replication` calls run; five cases each change one answer while the standby waits: the primary's owner, the backup's location, the primary's versioning, the backup's object lock, the replication rule. The take refuses naming that check, the stand-in's log shows every call up to it asked again after the take, the lease is released at the next epoch, no record is written, and a new start refuses before the lease) | the archive checks run once, before the lease | 2 |
| C2g | `a_take_whose_steps_run_late_ends_at_the_bound_from_the_acquisition` (binary: test stop points hold the launch record read after the take for half of `TAKEOVER_CONNECT_BOUND`, then the connections; the start ends at `TAKEOVER_CONNECT_BOUND` from the acquisition, within a quarter of it, writes nothing under its epoch, leaves the lease to lapse, and the next start takes the next epoch) | the bound starts after the launch record read and the checks | 2 |
| C2h | `a_take_whose_connect_answers_late_after_the_acquisition_ends_at_the_bound_from_the_acquisition` (binary: a test stop point inside the lease connect, between `fbx_acquire`'s answer and the session statement after it, holds the connect for half of `TAKEOVER_CONNECT_BOUND`, then the launch record read is held; the start ends at `TAKEOVER_CONNECT_BOUND` from the acquisition, within a quarter of it, names the launch record read as late, writes nothing and leaves the lease to lapse) | the bound starts when the connect returns | 2 |
| C2i | `an_archive_refusal_releases_the_lease_only_within_the_bound` (binary, the C2b' stand-in refusing the primary's owner after the take. (a) the connections after the take held past the deadline: the start ends at `TAKEOVER_CONNECT_BOUND` from the take, within a quarter of it, names the late step and leaves the lease unreleased; (b) nothing held: the lease is released, and a new writer takes the next epoch at once, with no lease clock moved; (c) the release held at a test stop point past the deadline: the start ends within a quarter of the bound around it, names the release as late, and the lease is left to lapse) | a refusal is released after the deadline, and the release is not bounded | 2 |
| C2d | `a_standby_whose_take_times_out_asks_again` (binary: a superuser session holds the lease row `FOR SHARE`, which the take's blocker sweep does not end; the standby's `fbx_acquire` runs out its `LEASE_ACQUIRE_BOUND`; the test sees a second acquire from the standby waiting on the row, then lets the row go; the standby takes the next epoch and serves) | a timed-out take (`25P04`) ends the standby | 2 |
| C2e | `only_a_lost_or_refused_connection_is_a_connection_error` (fbx-io, a real error per SQLSTATE raised in PostgreSQL: none, `08006`, `57P01`, `57P02`, `57P03`, `53300` are; `57P04`, `57P05`, `28P01`, `42P01`, `40001` are not) | all of `57P` counts | 2 |
| C2f | `a_key_store_that_falls_silent_after_the_take_ends_the_start_inside_the_lease` (binary: the standby reaches its key store through a test proxy that answers the connect and its session limits, then nothing; after the take the start ends naming `FBX_KEYS_URL` sooner than `MIN_LEASE` after the lease row's new epoch. A locked table is not enough: the session's own `lock_timeout`, `SESSION_BOUND` 5 s, ends that wait already) | the install waits `INSTALL_BOUND`, 15 s | 2 |
| G9 | `each_process_takes_the_lease_under_its_own_default_holder` (binary: two processes with no `FBX_HOLDER`, one after the other; the lease row names two different holders, each `fbx-exchange-...`) | both are `fbx-exchange` | 2 |
| C2c | `a_standby_survives_dead_connections` (every session of its databases ended while the standby waits; it keeps answering `standby` and later takes the lease) and `a_standby_survives_a_database_outage_and_takes_over` (the test env's PostgreSQL is shared by every test, so it cannot be restarted: the standby reaches the journal through a test proxy that first cuts every connection it accepts and then answers as PostgreSQL does while it starts, `FATAL 57P03`; each phase lasts until the proxy has counted two refused connections, so at least one try for the lease failed in each; the lease expires during the outage; then the proxy forwards again and the standby takes the next epoch and serves) | a dead watched connection ends the process (`main.rs:1474`); a try whose connection fails ends the standby | 2 |
| C3 | `a_standby_answers_standby_on_every_listener` (public, custody, operator, verifier; `/v1/status` says `standby`; every method but `GET` and `HEAD` on `/v1/live`, and every method on `/v1/status` and on an ordinary route, gets the typed 503 `standby` with `Retry-After`, never a bare 405. `HEAD /v1/live` answers as `GET` does, 200 with no body, as RFC 9110 section 9.3.2 asks of `HEAD`) | no standby mode; a method the route does not hold gets 405 | 2 |
| C4 | `a_takeover_reads_no_more_than_the_tail` (trace count, deterministic: the take's statements and gets do not grow from 20 to 2,000 segments before the snapshot) | a successor that exits (E5) | 2, **not in PR #249**: it needs the take's statement trace from the binary; a later PR of slice 2 or slice 4 adds it |
| C4m | **measurement only**: the real binary on 1j's fixture, writer killed, time from the take to an order accepted on the standby's own listener; the number is written in 5.5 and decides whether slice 4 must add the warm restore | none (a measurement) | 2 |
| C8 | `the_page_keeps_the_session_through_a_restart` (page e2e: signed in; the exchange stops and starts; the page never shows the sign-in screen and returns to trading by itself) | E25 | 3 |
| C9 | `an_order_whose_answer_is_lost_stays_pending_on_its_id` (page e2e, deterministic: an `FBX_TEST_PAUSE` point after the commit and before the reply; the exchange is killed there; the page keeps the order pending, shows "outcome unknown", and its retry carries the same `client_id`; history then shows exactly one `order_accepted`) | E26: the 502 drops the pending order and the next order draws a new id | 3 |
| C10 | `the_page_backs_off_on_5xx_and_honours_retry_after` (fixture answers 503 with `Retry-After: 3`; no request within 3 s) | only 429 backs off | 3 |
| C10b | `a_serving_transition_wakes_a_pending_order` (page e2e: a pending order backed off to 32 s and a second order in flight to a process that never answers; the fixture's `/v1/status` turns `serving`; both orders are resent on their own `client_id`s within 2 s plus one request, by the test's clock; a 429 `Retry-After` is still kept) | the page waits out its backoff (E24) | 3 |
| C10c | `an_order_answered_429_keeps_its_wait_across_a_serving_transition` (page e2e: a pending order's resend in an outage answered 429 `Retry-After: 10`; `/v1/status` turns `serving` within 2 s; no resend of that order until the 10 s have passed, by the test's clock) | the wake-up resends it at once | 3 |
| C10a | `an_unknown_order_answered_429_on_its_resend_stays_pending_on_its_id` (page e2e, from review round 1; now also: every resend sent after a 429 arrived comes at least 2 s (its `Retry-After`) after the resend before it; the only earlier one allowed is a resend already sent before that 429 arrived, which the serving wake-up sends again by design) | (already met by the slice's code; a wrong build that resends after 1 s turns it red) | 3 |
| C10d | `a_step_up_whose_session_read_fails_keeps_the_pending_order` (page e2e: a pending order's resend answered 403 `aal` while `/v1/session` answers 503 `stopped`; the page shows the restarting screen, never sign-in; once serving, the order is accepted on its `client_id`, once in history) | the restart re-boots the page and drops the order | 3 |
| C10e | `an_off_chain_answer_keeps_the_pending_order` (page e2e: a pending order waiting out a 429 when a history read answers 409 `off_chain`; it is still pending after the page reads from the recovery point, and is then accepted on its `client_id`) | `off_chain` clears pending orders | 3 |
| C10f | `the_second_factor_screen_keeps_the_session_through_a_restart` (page e2e: an account signed in at AAL1 reloads while the settings flow answers 503 and `/v1/status` says `stopped`; the restarting screen, never sign-in; once serving, the second-factor screen) | a 5xx there shows sign-in | 3 |
| C10g | `an_account_switch_in_an_outage_sends_no_pending_order` (page e2e: a pending order in an outage; another tab signs out and in as a second account; a step-up restart returns to trading; no order request reaches the exchange, the page says the order was not sent, and the second account's history holds no such order) | the order is sent as the second account | 3 |
| C10h | `retry_inside_a_429_wait_sends_nothing` (page e2e: an unknown order's resend answered 429 `Retry-After: 10`; a new order's form shows Retry; clicking it sends nothing before the 10 s have passed) | Retry posts at once | 3 |
| C11 | `a_frozen_writer_is_replaced_within_the_failover_bound` (local stack: SIGSTOP the writer container's process; through Caddy, an order accepted within O1's bound (60 s) of its last renewal; after SIGCONT the old process is fenced and exits) | no same-host standby, no Caddy health check | 4 |
| C4b | `a_takeover_through_caddy_meets_the_takeover_bound` (local stack, the real binary on 1j's fixture, writer killed; through Caddy, an order accepted within lease + `TAKEOVER_BOUND`, with the warm restore if C4m required it) | no same-host standby behind Caddy | 4 |
| C12 | `a_wedged_writer_aborts` (test hook stalls the server loop; the process exits within `WATCHDOG_ABORT`) | no watchdog | 4 |
| C12b | `a_writer_that_renews_but_does_not_answer_hands_over` (test hook stops the public accept loop only; `/v1/live` fails; the writer releases and exits within `SELF_PROBE_FAILS`; the standby serves) | no self-probe | 4 |
| C12c | `a_paused_or_resuming_writer_keeps_its_lease` (the bucket made unreachable for 3 × `SELF_PROBE_FAILS`, so the writer is `paused`; then a catch-up held `resuming` for as long; the lease epoch never changes and the standby never takes) | a self-probe on `/v1/status` releases the lease (draft 3) | 4 |
| C13 | `a_deploy_hands_over_within_the_takeover_bound` (local stack: new image as standby, TERM the writer; through Caddy, an order accepted within O2's bound, 35 s; with the warm restore, within 5 s, Caddy's 3 s move included) | today the restart is a full start | 4 |
| C14 | `custody_follows_the_lease_holder` (fbx-custody, two exchange processes; the writer is killed; custody's next write lands on the new one with the same token) | custody knows one address | 5 |
| C15 | `the_exchange_down_alarm_fires` (rehearsal on the pilot: stop the exchange for 5 min; the alarm mail arrives; times recorded) | no alarm (E22) | 6 |
| C17 | `a_rebuild_from_the_bucket_matches_what_clients_were_told` (test env: a fixture runs orders, fills, deposits and withdrawals, and records every acknowledged answer a client got, `client_id` included; the journal database is dropped; `fbx-rebuild` fills an **empty** journal from the bucket; then every balance, every open order and every `client_id` answer equals the recorded ones, and resending each recorded `client_id` returns its first answer and places nothing. A non-empty journal is refused) | no production rebuild tool (`fbx-recover-at` is a test fixture, `fbx-recover-at.rs:1-5`) | 7 |
| C16 | `the_host_failover_drill_meets_its_objective` (pilot rehearsal, Tier 1 only: force-stop the writer's host; an order accepted through the public name within O3's bound, 2 min, the time recorded against 15.3's design figure, 57 s; then C17's comparison is run against the new writer: balances, open orders and `client_id` answers equal what clients were told before the stop) | no standby host | 8 |

Every timing check measures the real outcome (an order accepted through the public address) and uses the
budget constants, so the timing literals gate (`check/timing_literals.py`) holds.

**Drills** (rehearsed, recorded, each with a pass line):

- T0-D1 kill the writer process (C1, C11); T0-D2 freeze it (C11); T0-D3 wedge it (C12);
  T0-D4 a stale writer held across a takeover, its commit refused (C2); T0-D5 stop and start the
  instance, time to an accepted order (rehearsal, an AWS write the owner approves).
- T1-D1 cut the database: on the local stack, `docker network disconnect` PostgreSQL for 20 s
  (CI); on the pilot, a forced RDS failover (rehearsal). T1-D2 kill the writer's host (C16).
  T1-D3 partition the old writer from the database while it keeps its EIP: it answers 503
  `stopped` after its lease time and the new holder takes the EIP. T1-D5 a delayed stale
  `AssociateAddress`: a test hook holds the old holder's call and sends it after the takeover;
  the time the address stays on the old host is recorded, and must be under 2 s plus one call
  (5.2).
- Added by section 15.6: T0-D6 a reboot from inside the OS, time to an accepted order; T0-D7 on
  the test env, a rebuild from a disk snapshot (identities, keys) and from the bucket with
  `fbx-rebuild` (the journal), timed, ending with C17's comparison; T1-D4 stop the writer host
  and force an RDS failover at the same moment (an AZ loss).

## 8. Slices, in build order

Each slice: plan-only commit, then failing checks only, then code. Draft 4 reorders them so no
check needs a later slice: the protocol (`/v1/status`, `Retry-After`, Caddy's typed errors)
comes first, because standby mode's checks read `/v1/status`; the bounded takeover through Caddy
(C4b) moves to slice 4, where the same-host standby and Caddy's health checks exist; and the
production rebuild is its own slice. Draft 3's slices 1 and 2 are swapped; its 7 and 8 are now
8 and 9.

| # | Slice | Tier | Risk, rounds | Checks | Depends on |
|---|---|---|---|---|---|
| 1 | The protocol: `Retry-After` on every 503, `GET /v1/status`, `GET /v1/live`, Caddy's spike and its two error paths, the "not applied" list, API guidance | 0 | B, 2 | C5, C5b, C6, C6b, C7 | 1j slice 2 (`starting`) |
| 2 | Standby mode: wait for the lease, answer 503 `standby`, fencing at commit, the takeover measured (C4m) | 0 | A, up to 4 | C1-C4, C4m | 1; 1j slices 1-3 (probe, holding router, gates) |
| 3 | The page: keep the session, true status, backoff, unknown outcomes, the serving wake-up | 0 | B, 2 | C8-C10h | 1 |
| 4 | Same-host standby, Caddy health checks, the watchdog, the liveness self-probe, gapless deploys (W8 changes); the warm restore **first**, if C4m is over `TAKEOVER_BOUND`; then `TAKEOVER_BOUND` set and asserted | 0 | A, up to 4 | C11, C4b, C12-C13 | 1, 2; RAM measured |
| 5 | Custody (fbx-custody): every address, `standby`, `Retry-After`; certificate names every address | 0 and 1 | A (money), up to 4 | C14 | plan 1zb's custody rollout (PR #229) live first; 4 |
| 6 | Alarms and snapshots: Route 53 HTTPS health check and its alarm, EC2 recover and reboot alarms, a daily DLM snapshot of the exchange disk, the A record's TTL cut to 60 s | 0 | B, 2 | C15 | 1; AWS writes (owner) |
| 7 | Rebuild from the bucket: the production tool `fbx-rebuild` (empty journal only), the disk-loss runbook (identities and keys from the snapshot, the journal from the bucket), drill T0-D7 | 0 | A (records), up to 4 | C17, T0-D7 | 6 (snapshots); **the disk-loss restore target (O3, lost disk) depends on it and is not claimed until T0-D7 passes** |
| 8 | Tier 1: the database moved, the standby host, the traffic move (EIP or NLB, decision 3, on T1-D2 and T1-D5's numbers), Caddy's certificate on both, warm restore on the standby host if C4m needs it | 1 | A, up to 4 | C16, T1 drills | decisions 10.1, items 3 and 4; 1-7; best at a relaunch (plan 1zb's W10 wipe), so no live data moves |
| 9 | The runbook: each drill as a recorded operator step with its pass line | all | C, 1 | the drills | 1-8 as built |

Slice 2's PR #249 leaves two parts for later: C4 (above), and the `starting` answer between
the take and serving, which needs plan 1j slice 2's state (5.4); until then requests wait in the
held sockets after the take (E6).

Slice 1 must not be deployed to the pilot without slice 3 (the page keeps a pending order and its
client_id on every unknown outcome).

**Wrong builds the slices must refuse:**

- A health check, load balancer or operator that decides who writes (rule 1).
- A standby that serves a read before it holds the lease.
- A takeover that shortens the lease below `MIN_LEASE` to look fast; `MIN_LEASE` is what every
  path's worst gap was proven against (`lib.rs:94-96`).
- A page or client that retries an order with a new `client_id`, or resends a cancel.
- Caddy retrying a request that reached the exchange, or calling an error "unreachable"
  (surely not applied) on a guess rather than on slice 1's pinned dial-failure field.
- A self-probe that counts a valid non-serving state (`paused`, `resuming`, `starting`) as a
  failure.
- A page that waits out a grown backoff after `/v1/status` says `serving`.
- A page that resends an order inside its 429's `Retry-After`, or drops a pending order on
  anything but 200, a typed 409 or 401 (a step-up, `off_chain`), or shows sign-in on a 5xx.
- A page that sends a pending order after a session read names another account, or whose
  Retry button posts inside a 429's wait.
- An `AssociateAddress` loop that calls every few seconds whatever the association is.
- A rebuild that writes into a non-empty journal, or `fbx-recover-at` used as a recovery tool.
- A timing check that measures inside the process instead of through the public address.
- An EIP move by anything other than the new lease holder, or before its lease is taken.
- A watchdog on a Tokio task (it stalls with the runtime it watches).
- A standby that builds the service before the take (the custody grace counts from the take,
  `service.rs:296-300`), or skips re-running its pre-lease checks after it.
- A disk-snapshot restore of the journal database (5.1).
- Processes sharing one `FBX_HOLDER`.

## 9. Costs, all line items

| Item | Month | Tier | Source |
|---|---|---|---|
| Same-host standby | US$0 (RAM **OPEN**; one size up, `t3.medium`, if needed: next row) | 0 | |
| Route 53 health check, 30 s, AWS endpoint, HTTPS | US$0.00 basic (first 50 free) + US$1.00 for HTTPS (15.4) | 0 | D8; A47 |
| CloudWatch alarms: status down, system check, instance check | 3 × US$0.10 = US$0.30 | 0 | `aws pricing get-products --service-code AmazonCloudWatch` |
| DLM daily snapshot, 20 GB disk, kept 7 days | **estimate**: the first full copy is up to 20 GB × US$0.05 = US$1.00; each day adds its changed blocks, unmeasured on a busy PostgreSQL volume, so a few US$ | 0 | `--service-code AmazonEC2`, `EBS:SnapshotUsage` |
| One size up for RAM, `t3.medium`, only if needed | US$0.0416 an hour (pricing API, 2026-11-28) = US$30.37, US$15.19 more (decision 10, 10.2) | 0 | |
| Elastic IP remaps (Tier 1 only) | **unverified**: AWS says repeated `AssociateAddress` calls "may be charged" (D16); the EC2 and VPC pricing pages list no remap price (read 2026-11-29). With 5.2's rule (call only on a mismatch) a month has one call per takeover | 1 | D16 |
| **Tier 0 total** | **about US$2.30 plus the snapshots' growth** (US$1.80 approved; the US$0.50 difference is owner decision 7b) | 0 | |
| Tier 1 with database (a) | about US$72.48 (5.2) | 1 | |
| Tier 1 with (a') | about US$48.39 | 1 | |
| Tier 1 with (c) | about US$129.01 + I/O | 1 | |
| Tier 1 with (b) | about US$201.44 | 1 | |

Also found: an idle Elastic IP, 3.226.151.234, associated with nothing (`aws ec2
describe-addresses`), at US$0.005 an hour, US$3.65 a month. Its purpose is unknown to this plan
(decision 7, 10.2).

## 10. Owner decisions

### 10.1 Decisions taken

All on 2026-11-28. The quote in item 1 is the owner's own; items 2 to 5 are his decisions as the
main session relayed them to this draft (his exact words for those are not in hand).

1. **The objective is per class, not one 60 s.** "Maybe 60s is too tight, analyze what AWS
   offers, and propose time to restore service slo." Answered by section 15; the statements in
   15.4 await his acceptance (10.2, decision 8).
2. **Tier 0 (same-host warm standby) for the pilot now** (slices 1-6 when decided; draft 4's
   slices 1-7, the same work plus the rebuild tool). Was decision 1.
3. **Tier 1 (a standby host in a second zone and a managed database) before mainnet**, at a
   relaunch (slice 7 when decided; draft 4's slice 8). Was decision 1.
4. **The 60 s does not have to cover a database failure, so no Aurora for that reason alone.**
   Tier 1 takes database (a), RDS for PostgreSQL Multi-AZ, spec 1's choice; spec 1 Records 3's
   database line stands. A database failure gets its own objective (15.4, O4). Was decision 2.
5. **About US$1.80 a month for alarms and disk snapshots approved** (slice 6's AWS writes). Was
   decision 7, first half.

### 10.2 Still open

3. **Traffic move in Tier 1:** the new lease holder moves the Elastic IP, or an NLB.
   **Recommended: the EIP, only if** T1-D2 measures its move within 10 s, T1-D5 bounds the
   stale-holder window under 2 s plus one call, and the remap cost (unverified, D16) is
   confirmed; else the NLB (US$16.43 a month plus capacity units, D9).
4. **`TAKEOVER_BOUND` = 25 s**, beside plan 1j's `START_BOUND`; each objective of 15.4 is a
   `fbx-budget` constant with its parts (5.1, 5.2, 15.3). **Recommended: yes.**
5. **The protocol:** `standby`, `GET /v1/status`, `Retry-After` on every 503, Caddy's typed 503.
   **Recommended: yes.**
6. **Ids for modify, cancel and cancel-all** stay deferred to the record format that carries
   `op` (E11); the page and the guidance say "read, never resend blind". **Recommended: defer;
   adopt the Idempotency-Key header (D14) then.**
7. **Whether to release the idle Elastic IP.** **Recommended: only after naming its owner.**
7b. **The extra US$0.50 a month** for an HTTPS health check (15.4): the approved US$1.80 missed
   that HTTPS is a US$1.00 option. **Recommended: yes**; a plain HTTP check would pass on Caddy's
   redirect and so prove nothing.
8. **The objective (15.4):** O1 to O11 as written, the pilot publishing no availability figure
   and mainnet publishing 99.5%. **Recommended: accept the recommended set**; the cheaper and
   stricter sets are in 15.5. Public wording for the page and the API reference, used only once
   each drill has passed (15.6): "If the exchange process fails, trading resumes within
   60 seconds. If its server fails, we restore it as fast as AWS allows; no time is promised"
   (Tier 0), changed when Tier 1 is live. A real hardware failure cannot be forced, so O3 in
   Tier 0 rests on T0-D5 and T0-D6, which time only the boot.
9. **A notice period before matching resumes after a long outage** (15.4, O11): a new
   `cancel_only` state, at least 15 minutes' notice, after an outage over 15 minutes or any
   rebuild; and that a short automatic failover (O10) needs no notice. **Recommended: yes to
   both, the state as its own plan after this one.**
10. **One size up, `t3.medium`, if slice 4's measurement shows the second exchange process does
   not fit in 2 GiB:** US$15.19 a month more (section 9). O1 in the pilot depends on it.
   **Recommended: yes, only if measured.**

## 11. What this does not cover

- A region loss (E29, 5.3).
- Load: a takeover under heavy traffic is not measured here.
- The verifier's own failover (it runs in the backup region, plan 1n; production only).

## 12. Dependencies

- **Plan 1j (PR #233):** slice 1 needs 1j's `starting` (1j slice 2); slice 2 needs 1j's holding
  router (1j slice 2) to answer `standby`, its probe (1j slice 1) for a bounded start, and its
  gates (1j slice 3). `TAKEOVER_BOUND` sits next
  to `START_BOUND`.
- **Plan 1zb (PR #229):** slice 5 changes the custody service, so it follows 1zb's custody
  rollout. Slice 8 is cheapest at 1zb's W10 relaunch, when no live data has to move.
- **Plan 1zd:** `resuming` keeps its meaning.

## 13. AWS, Docker, Caddy and standards facts quoted

- D1, RDS Multi-AZ instance (https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/Concepts.MultiAZ.Failover.html):
  "Failover times are typically 60–120 seconds. However, large transactions or a lengthy
  recovery process can increase failover time." And
  (https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/Concepts.MultiAZSingleStandby.html):
  "Amazon RDS automatically provisions and maintains a synchronous standby replica in a different
  Availability Zone." The same failover page: "The failover mechanism automatically changes the
  Domain Name System (DNS) record of the DB instance to point to the standby DB instance."
- D4, the client side of D1 (same page): "we recommend that you configure your JVM with a TTL
  value of no more than 60 seconds." The endpoint's own DNS TTL is not stated (**OPEN**).
- D2, Multi-AZ DB cluster (https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/multi-az-db-clusters-concepts-failover.html):
  "Failover times are typically under 35 seconds." Classes
  (https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/multi-az-db-clusters-concepts.html):
  "db.c6gd, db.m5d, db.m6gd, db.m6id, db.m6idn, db.m8gd, db.r5d, db.r6gd, db.r6id, db.r6idn,
  db.r8gd, and db.x2iedn"; replication "requires acknowledgment from at least one reader DB
  instance in order for a change to be committed."
- D3, Aurora (https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/Concepts.AuroraHighAvailability.html):
  "service is typically restored in less than 60 seconds, and often less than 30 seconds."
  Without a replica, "the primary database host is automatically recovered in the same AZ…
  which typically takes less than 10 minutes."
- D5, EC2 recovery (https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/instance-configuration-recovery.html):
  "Simplified automatic recovery is enabled by default on all supported instances during
  instance launch" (T3 listed). (https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/ec2-instance-recover.html):
  "If a system status check fails, AWS initiates automatic instance recovery… does not operate
  if only the instance status check fails"; kept: "Instance ID; Public, private, and Elastic IP
  addresses; ... Attached EBS volumes; Availability Zone." No recovery time is stated. Alarms
  (https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/UsingAlarmActions.html): "We
  recommend that you set recover alarms to two evaluation periods of one minute each and reboot
  alarms to three evaluation periods of one minute each."
- D6, status checks (https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/monitoring-system-instance-status-check.html):
  "Status checks are performed every minute".
- D7, Elastic IP (https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/working-with-eips.html):
  an address can be disassociated and associated with a new resource; no time is stated.
- D8, Route 53 (https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/dns-failover-determining-health-of-endpoints.html):
  "every 10 seconds or every 30 seconds"; failure threshold default 3, range 1 to 10
  (https://docs.aws.amazon.com/Route53/latest/APIReference/API_HealthCheckConfig.html). Price
  (https://aws.amazon.com/route53/pricing/): US$0.50 a health check a month for AWS endpoints,
  US$1.00 for each optional feature such as HTTPS or the 10 s interval; "up to 50 health checks
  for AWS endpoints" free under an offer whose term is **OPEN** (page read 2026-11-28, A47).
- D9, load balancers (https://docs.aws.amazon.com/elasticloadbalancing/latest/network/target-group-health-checks.html):
  interval "The range is 5–300 seconds"; unhealthy threshold 2 to 10, default 2. ALB the same
  (https://docs.aws.amazon.com/elasticloadbalancing/latest/application/target-group-health-checks.html).
  NLB US$0.0225 an hour (`aws pricing get-products --service-code AWSELB`).
- D10, Docker restart policy (https://docs.docker.com/reference/cli/docker/container/run/): "An
  increasing delay (double the previous delay, starting at 100 milliseconds)" up to "the maximum
  delay of 1 minute", reset after the container runs 10 s. The Dockerfile reference
  (https://docs.docker.com/reference/dockerfile/) marks a container `unhealthy` and says nothing
  of a restart.
- D11, Caddy `reverse_proxy` (https://caddyserver.com/docs/caddyfile/directives/reverse_proxy):
  retries are off by default (`lb_try_duration` zero), `lb_try_interval` 250 ms; "By default,
  only `GET` requests are retried" and "If the connection to the upstream failed, a retry is
  always allowed." The 502 for an upstream that cannot be dialled is not stated there (**OPEN**,
  slice 1's spike and C7 pin it). Nor does that page say which error placeholder separates a
  failed dial from a response lost after the request was sent (**OPEN**, slice 1's spike).
  Active health checks are on the same page.
- D12, systemd (https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html):
  the service "must call sd_notify(3) regularly with "WATCHDOG=1"" or it is terminated.
- D13, Let's Encrypt (https://letsencrypt.org/docs/rate-limits/): "Up to 5 certificates can be
  issued per exact same set of identifiers every 7 days."
- D14, RFC 9110 section 10.2.3 (https://www.rfc-editor.org/rfc/rfc9110.html#name-retry-after):
  "When sent with a 503 (Service Unavailable) response, Retry-After indicates how long the
  service is expected to be unavailable to the client." The Idempotency-Key draft
  (https://datatracker.ietf.org/doc/draft-ietf-httpapi-idempotency-key-header/, draft-09):
  "can be used to make non-idempotent HTTP methods such as POST or PATCH fault-tolerant."
- D16, EC2 `AssociateAddress` (https://docs.aws.amazon.com/AWSEC2/latest/APIReference/API_AssociateAddress.html,
  read 2026-11-29): "This is an idempotent operation. If you perform the operation more than
  once, Amazon EC2 doesn't return an error, and you may be charged for each time the Elastic IP
  address is remapped to the same instance." And: "If the Elastic IP address is already
  associated with a different instance, it is disassociated from that instance and associated
  with the specified instance." The page it points to (https://aws.amazon.com/ec2/pricing/on-demand/,
  Elastic IP section) and the VPC pricing page (https://aws.amazon.com/vpc/pricing/) list no
  remap price (both read 2026-11-29). The pricing API has remap usage types only for carrier IPs
  (`*-CarrierIP:Remap`) and none for an Elastic IP (`aws --profile fbx-pilot pricing
  get-attribute-values --region us-east-1 --service-code AmazonEC2 --attribute-name usagetype`,
  2026-11-29, filtered for `ElasticIP`: no match). So the remap cost is **unverified**.
- D15, Patroni (https://patroni.readthedocs.io/en/latest/replication_modes.html): with
  `synchronous_mode` it "will not promote a standby unless it is certain that the standby
  contains all transactions that may have been reported as committed to a client."

Prices, `aws --profile fbx-pilot pricing get-products --region us-east-1` on 2026-11-28:
EC2 `t3.small` US$0.0208 an hour; gp3 US$0.08 a GB-month; snapshots US$0.05 a GB-month; RDS
PostgreSQL `db.t4g.micro` Multi-AZ US$0.032, `db.t4g.small` Multi-AZ US$0.065, `db.c6gd.medium`
Multi-AZ (readable standbys) US$0.2385 an hour; RDS gp3 Multi-AZ US$0.23 and readable-standbys
US$0.345 a GB-month; Aurora PostgreSQL `db.t4g.medium` US$0.073 an hour, storage US$0.10 a
GB-month, I/O US$0.20 a million; public IPv4 US$0.005 an hour; CloudWatch alarm US$0.10 a month.

## 14. OPEN (not verified)

- The takeover time: snapshot restore and up to an hour of replay on the CI runner and the host
  (slice 2, C4m). The 25 s target rests on it.
- The cost of an Elastic IP remap (D16: "may be charged", no price found), and the stale-holder
  window (T1-D5).
- Which Caddy error field marks a failed dial (slice 1's spike); until pinned, no Caddy error is
  "surely not applied".
- The time to rebuild a journal from the bucket with `fbx-rebuild` (slice 7, T0-D7); the tool
  does not exist yet.
- Caddy's health-check move time between two local upstreams (slice 4).
- The EIP move time (Tier 1 drill T1-D2).
- RAM for a second exchange process on the `t3.small` (slice 4, on the test env first).
- The host-loss time in Tier 0 (drill T0-D5 measures the boot part only; a real hardware
  failure cannot be forced).
- How the writer behaves when the database fails over under it: that it stops and the next
  process connects through the new DNS answer (T1-D1).
- Aurora I/O volume and cross-AZ traffic volume and price.
- That the custody instance's `fbx-pilot-cert-health` alarm fires when only the exchange is down.
- ccxt's error mapping (the adapter's own plan).
- Fencing of reads under a database clock jump or a VM pause (5.2).
- Whether a frozen process's kernel backlog accepts Caddy's dial, so a POST counts as sent
  (C11 pins it).
- Whether an out-of-memory kill on 2 GiB picks the exchange or PostgreSQL.
- The load balancer price was read through a page summary (D9). The Route 53 free offer's term.
- From section 15: EC2's recovery time; the EIP and ENI move time, and whether the EC2 API answers during an AZ event at all (T1-D2, T1-D4; an NLB, on AWS's data plane, is the fallback for O5 if not); Route 53's whole failover
  time; the RDS endpoint's DNS TTL; RDS's real failover time on our load and with RDS Proxy;
  the time to rebuild from a snapshot and the bucket (T0-D7); SNS mail delay; Caddy's renewal
  lead time and a certificate-expiry alarm; the region-loss objective (spec 4). Items in 15.1
  marked "read through a search summary" need their page read before anything is published.

## 15. Time to restore service: what AWS offers and the proposed objective

The owner, 2026-11-28, verbatim: "Maybe 60s is too tight, analyze what AWS offers, and propose
time to restore service slo". This section answers him. Short answer: **60 s stays only where our
own code is the whole path** (a failure of the exchange process, a deploy). Wherever an AWS part
is in the path (a host, a disk, a zone, the database), AWS publishes typical times but **no bound
and no guarantee**, so the objective there is set above AWS's typical time, and a drill turns it
into a measured number before anyone outside sees it.

### 15.1 What AWS states, part by part

Kinds: **G** a guarantee (an SLA; its only remedy is a service credit); **T** a documented
typical value ("typically", "in most cases"); **S** a documented setting or limit; **3P** a
third-party measurement; **OPEN** not found. All AWS pages are undated doc pages read 2026-11-28
unless a date is given. Sources are listed in 15.6 as A1, A2, ...

| Part | What AWS (or others) say | Kind | Source |
|---|---|---|---|
| EC2 reboot | "In most cases, it takes only a few minutes"; a hard reboot follows if it "does not cleanly shut down within a few minutes" | T | A1 |
| EC2 status checks | "performed every minute"; recover alarm "two evaluation periods of one minute", reboot alarm "three" | S | A2, A3 |
| EC2 simplified automatic recovery | starts when the system status check fails; "does not operate if only the instance status check fails", nor "during service events in the AWS Health Dashboard"; can fail on "Insufficient capacity"; keeps instance ID, IPs, EBS volumes and the AZ. **Recovery duration: OPEN** (AWS states none) | S | A4, A5 |
| Auto Scaling replacement | grace period 300 s in the console, 0 s by API; on a failed status check it "waits a few minutes for AWS to fix the issue". Replacement time **OPEN** | S, T | A6, A7 |
| Boot of a new instance | RunInstances about 1.5 s, pending to running 6.9 s, running to SSH 10-12 s (c5.xlarge, 2021, not t3) | 3P | A8 |
| EBS attach to another instance | "same Availability Zone only"; time **OPEN** | S | A9 |
| EBS Multi-Attach | io1/io2 only, up to 16 Nitro instances in one AZ, needs a cluster file system, not a boot volume. **Not usable** for our gp3 PostgreSQL disk | S | A10 |
| EBS durability | gp3: "99.8%-99.9% durability", annual failure rate 0.1%-0.2% | S (design target) | A11 |
| Volume from a snapshot | usable at once, but "increased I/O latency" until every block is read; reading it through "may take several minutes up to several hours"; a provisioned rate of 100-300 MiB/s can be bought (10 GiB at 300 MiB/s: "approximately 34.1 seconds") | T, S | A12 |
| Fast snapshot restore | US$0.75 an hour per snapshot per AZ (about US$540 a month): **rejected** | S | A13; pricing API `EBS:FastSnapshotRestore` |
| Instance store | data "does not persist if the instance is stopped, hibernated, or terminated": irrelevant, we use none | S | A14 |
| Elastic IP move | "rapidly remapping"; no number. One measurement: "5 to 6 seconds" (NGINX guide, 2017) | 3P | A15, A16 |
| ENI move | same AZ only; "a brief loss of connectivity"; no number | S | A17 |
| Route 53 health checks | every 10 s or 30 s; default threshold 3; healthy if over 18% of checkers say so; HTTP connect within 4 s, answer within 2 s. A full failover time is **OPEN** (AWS gives only parts) | S | A18 |
| Route 53 TTL | failover records: "a TTL of 60 seconds or less"; changes reach all its servers "typically" in under a minute | S, T | A19, A20 |
| Browser and resolver caches | Chromium caches for 60 s whatever the TTL (2018; 2022: "a minimum of 60 seconds"); Firefox 1-2 min; 4%-9% of resolvers stretch TTLs | 3P | A21, A22 |
| ALB and NLB health checks | interval 5-300 s, unhealthy threshold 2-10 (default 2); deregistration delay 300 s by default; NLB cross-zone off by default; both "fail open" when every target is unhealthy. Time to stop routing **OPEN** | S | A23, A24, A25 |
| Global Accelerator | takes an endpoint "out of service in less than one minute"; health checks 10 or 30 s, threshold 1-10; US$0.025 an hour | T, S | A26, A27 |
| RDS PostgreSQL Multi-AZ instance | "Failover times are typically 60–120 seconds. However, large transactions or a lengthy recovery process can increase failover time." Synchronous standby. Failover moves a DNS name; the endpoint's TTL is **OPEN** | T | D1 |
| RDS Multi-AZ DB cluster | "typically under 35 seconds" (an AWS blog: "typically 20 seconds"); a commit needs one reader's ack; no burstable classes (smallest `db.c6gd.medium`) | T | D2, A28 |
| Aurora PostgreSQL | "typically restored in less than 60 seconds, and often less than 30 seconds"; its DNS TTL for Aurora PostgreSQL is **OPEN** (5 s is stated only in the Aurora MySQL handbook, A29) | T | D3, A29 |
| RDS Proxy | keeps client connections through a failover; "reduces failover times ... by up to 66%"; "typically under 1 second" with a Multi-AZ DB cluster; for an RDS PostgreSQL Multi-AZ instance, an AWS blog says planned failover downtime was "reduced by up to 1.5 times" (absolute seconds **OPEN**, unplanned **OPEN**). US$0.015 a vCPU-hour | T | A30, A31, A32; pricing API `RDS:ProxyUsage` |
| Patroni (our own) | defaults `ttl` 30 s, `loop_wait` 10 s, so an unplanned failover takes about 30-40 s by its own settings (our derivation); GitLab says detection takes "at most 40 seconds"; its store (etcd) needs 3 members | S, 3P | A33, A34, A35 |
| RDS point-in-time restore | logs reach S3 "every five minutes"; a restore loads blocks in the background "up to 4 TiB per hour". Time to a usable instance **OPEN** | S, T | A36 |
| DLM snapshots | every 1, 2, 3, 4, 6, 8, 12 or 24 hours | S | A37 |
| S3 Standard | "stores data redundantly across a minimum of 3 Availability Zones", designed for 99.99%: **an AZ loss does not stop the records archive**. SLA 99.9% | S, G | A38, A39 |
| KMS, SES, SNS, Route 53 | regional or global services; KMS SLA 99.999%; SES 99.9%; Route 53's credits start "Below 100%" | G | A40, A41, A42 |

**AWS's own SLAs, in minutes a month** (730 h = 43,800 min; credits are the "sole and exclusive
remedy", so an SLA is a ceiling for an honest promise, not a promise AWS keeps for us):

| SLA | Level | Allows a month | Source |
|---|---|---|---|
| EC2, one instance | 99.5% | 219 min | A43 (updated 2022-05-25) |
| EC2, instances in two or more AZs | 99.99% | 4.4 min | A43 |
| RDS Multi-AZ | 99.95% | 21.9 min | A44 (updated 2024-01-22) |
| RDS Single-AZ | 99.5% | 219 min | A44 |
| Aurora Multi-AZ | 99.99% (the top credit band) | 4.4 min | A45 (updated 2025-03-12) |
| S3 Standard | 99.9% | 43.8 min | A39 (updated 2023-11-28) |
| Elastic Load Balancing, Multi-AZ | 99.99% | 4.4 min | A46 (updated 2026-11-25) |

An SLA is the level below which AWS pays a credit; it is not a cap on what a service achieves,
and S3's is measured as an error rate per 5-minute interval, not minutes down. Still, it is the
most AWS commits to. The exchange needs its host, its database and the records bucket all at
once (it pauses without the bucket, Records 3). Multiplying the commitments (which assumes the
failures are independent) gives what AWS's commitments can back:

- Tier 0: 99.5% (one instance) x 99.9% (S3) = **99.40%**, about 263 min a month.
- Tier 1 with RDS Multi-AZ: 99.99% x 99.95% x 99.9% = **99.84%**, about 70 min.
- Tier 1 with Aurora: 99.99% x 99.99% x 99.9% = **99.88%**, about 53 min.

AWS's commitments cannot back 99.9% for any tier, because of the bucket's 99.9%. Our own faults come on top.
(`python3 -c "print(0.995*0.999, 0.9999*0.9995*0.999, 0.9999*0.9999*0.999)"`)

### 15.2 How comparable venues word it

| Venue or rule | Wording | Kind | Source |
|---|---|---|---|
| Kraken API | `cancel_only`: "Resting (open) orders can be cancelled but no new orders may be submitted. No trades will occur." `post_only`: "Only post-only limit orders can be submitted." No times | the venue's own docs | V1 |
| Kraken support | post-only "will be employed after downtime while platform checks are being performed ... Once the platform checks have been completed, post-only will be removed" (updated 2026-02-13) | the venue's own docs | V2 |
| Coinbase Exchange | "All of our markets are currently in "Cancel Only" mode ... Each market will then be placed in auction mode for a minimum of 10 minutes during which no matches will occur." (planned upgrade, 2024-10-26) | the venue's incident log | V3 |
| EU MiFID II RTS 7, Art. 15(2) | "trading can be resumed within or close to two hours of a disruptive incident and ... the maximum amount of data that may be lost ... is close to zero" | binding for EU (and UK) trading venues | V4 |
| AFME, EFAMA, FIA EPTA (2025-10-08) | "Any planned reopening times should be communicated clearly to the market, at least 15 minutes in advance"; status updates "at least every 15 minutes" | industry recommendation | V5 |
| IOSCO (FSB compendium, 2024-06-05) | "ensuring an adequate period of notice before the resumption of trading" | international good practice | V6 |
| MiCA RTS, Delegated Reg. (EU) 2025/299, Art. 4(2)(b) | plans must state "recovery point objectives" and "the maximum time to resume services" | binding for crypto platforms; the firm sets the numbers | V7 |

What users expect, from these: nobody publishes a seconds-level recovery promise. Venues publish
**states** (cancel-only, post-only, auction) and **notice before matching resumes** (10 to
15 minutes). The one binding number is two hours, with data loss "close to zero". A 60 s
automatic recovery is far inside what the market expects; a promise we then miss is worse than
a modest one we keep.

### 15.3 Budget per failure class

Times run from the failure (for a process that stops renewing, from its last lease renewal, as
in section 1) to an order accepted through the public name. Parts: lease 15 s (E3); standby
notices 0.25 s; takeover `TAKEOVER_BOUND` 25 s target, about 2 s with the warm restore
(**OPEN**, C4); Caddy moves 3 s (**OPEN**); the client's next try 2 s (5.4); EIP move 10 s budget
(**OPEN**; 3P 5-6 s). "Tier 1" means a standby host in a second AZ plus database (a), RDS Multi-AZ
instance, unless a row names another option.

| # | Class | Detected by, and how long | Restored by | Best | Expected | Worst | Covered by |
|---|---|---|---|---|---|---|---|
| F1 | Exchange process crash or kill | its renewals stop; lease lapses 15 s after the last one | same-host standby takes the lease (slices 2, 4) | 15 + 0.25 + 2 + 1 + 0 ≈ **18 s** | ≈ **30 s** (OPEN: takeover unmeasured) | 15 + 0.25 + 25 + 3 + 2 = **45 s** | Tier 0 and 1 |
| F2a | Process frozen (SIGSTOP, stuck disk) | as F1 | as F1 | 18 s | 30 s | **45 s** | Tier 0 and 1 |
| F2b | Server loop wedged, lease still renewed | watchdog aborts at 10 s, then as F1 | as F1 | 28 s | 40 s | 10 + 45 = **55 s** | Tier 0 and 1 |
| F2c | Renews but does not answer | self-probe: 5 s of failures, then a clean release | standby takes at once | 5 + 0.25 + 2 + 1 ≈ 8 s | 20 s | 5 + 1 (probe interval) + 0.25 + 25 + 3 + 2 ≈ **36 s** | Tier 0 and 1 |
| F3 | Planned deploy | (planned) | new image as standby, TERM the writer, clean release (E4) | ≈ 3 s (warm) | ≈ 10 s | 0.25 + 25 + 3 + 2 ≈ **30 s** | Tier 0 and 1 |
| F4 | Host OS reboot or kernel hang | a planned reboot: none needed; a hang: instance check, reboot alarm 3 x 1 min (A3) | Tier 0: reboot "a few minutes" (A1) plus the stack start (PostgreSQL, Kratos, exchange within 1j's `START_BOUND` 60 s). Tier 1: the standby host takes the lease | Tier 0: ≈ 2 min. Tier 1: 15 + 5 + 0.25 + 2 + 6 + 0 ≈ 28 s | Tier 0: 3-5 min (reboot), 6-8 min (hang) (**estimates**). Tier 1: ≈ 40 s | Tier 0: ≈ 20 min (3 min alarm, a hard reboot, the unit's 900 s timeout). Tier 1: 15 + 5 + 0.25 + 25 + 10 + 2 = **57 s**, 70 s for a fetch in flight (**OPEN**) | Tier 0 slowly (slice 6's alarms); Tier 1 |
| F5 | Instance hardware failure | system status check, every minute; recover alarm 2 x 1 min (A2, A3) | Tier 0: AWS recovery onto new hardware (time **OPEN**), boot, stack start. Tier 1: as F4 | Tier 0: ≈ 5 min. Tier 1: 28 s | Tier 0: 5-15 min (**estimate**). Tier 1: ≈ 40 s | Tier 0: **unbounded** (recovery can fail on capacity or in an AWS event, A5; then a manual rebuild, hours). Tier 1: 57 s (70 s OPEN) | Tier 0 slowly; Tier 1 |
| F6 | EBS volume loss or corruption | I/O errors stop PostgreSQL or the exchange; the alarm of 5.4 (about 3 min) | Tier 0: a new volume, identities and keys from the last snapshot, the journal rebuilt from the bucket into an empty database with slice 7's `fbx-rebuild` (5.1; not built yet; `fbx-recover-at` is a test fixture and cannot do it). Tier 1: the database is not on the host disk, so this is a host loss (F5); RDS storage failure is an RDS failover (F7) | Tier 0: ≈ 1 h | Tier 0: hours (**OPEN**, never rehearsed: drill T0-D7). Tier 1: 40 s | Tier 0: a day. Tier 1: 57 s | Tier 0 by a rebuild only; Tier 1 |
| F7-0 | Database failure, Tier 0 (the PostgreSQL container) | the exchange's connections die; a process crash restarts in Docker | PostgreSQL restarts and replays its WAL (seconds, **OPEN**); the standby reconnects (C2c) and takes the lease after it lapses | ≈ 45 s | ≈ 1-2 min (**estimate**) | ≈ 5 min (Docker's grown backoff, D10) | Tier 0 for a process failure; a lost disk is F6 |
| F7a | Database failure, RDS Multi-AZ instance (a) | RDS's own detection (time not stated) | RDS fails over (D1) and moves its DNS name; the writer's lease lapses meanwhile; a process reconnects, takes the lease, catches up | 60 + 25 + 2 ≈ **87 s** | 90 + 25 + 2 ≈ **2 min** | 120 + 25 + 10 (EIP, if the other host's process wins) + 2 + DNS ≈ **2.6 min** at AWS's typical edge; **no AWS bound** beyond it | Tier 1 (a) |
| F7b | Same, Multi-AZ DB cluster (b) | as above | as above | ≈ 22 + 25 + 2 ≈ 49 s | ≈ 50 s | 35 + 25 + 2 ≈ **62 s** typical edge; no bound | Tier 1 (b) |
| F7c | Same, Aurora (c) | as above | as above | ≈ 30 + 25 + 2 ≈ 57 s | ≈ 1 min | 60 + 25 + 2 ≈ **87 s** typical edge; no bound | Tier 1 (c), not chosen (10.1, item 4) |
| F7d | Same, our own Patroni pair | Patroni's leader key (`ttl` 30 s) | Patroni promotes; then as above | ≈ 30 + 25 + 2 ≈ 57 s | ≈ 65 s | 40 + 25 + 2 ≈ **67 s**, plus our own on-call for 3 extra nodes | rejected (section 6) |
| F8 | AZ loss (us-east-1d) | everything in it stops; the alarm of 5.4 | Tier 0: none automatic. EC2 recovery keeps the AZ and does not act during an AWS event (A5); a manual rebuild in another AZ from the snapshot and the bucket. Tier 1: the lease moves to the standby host; if the zone also held the database primary, RDS fails over at the same time | Tier 1: no outage if neither the writer nor the RDS primary was in the zone; else 28 s | Tier 0: AWS's outage, or hours. Tier 1: ≈ 2 min | Tier 0: **unbounded**. Tier 1: max(15 + 5, 120) + 25 + 10 + 2 ≈ **2.6 min** at AWS's typical edge, if the EC2 API answers (**OPEN**) | Tier 1 |
| F9 | Region loss | everything | the manual runbook of E29 | hours | hours | **OPEN** (spec 4) | neither |
| F10 | A bad release | CI before it ships; after: the alarm (if `/v1/status` fails, about 3 min) or a person | deploy the previous image, as F3 | 30.25 s after the decision | 5-15 min with the human decision (**estimate**) | **OPEN**: a release that wrote wrong records is not a rollback but a records incident under spec 1 | Tier 0 and 1 (the switch); a person decides |
| F11 | Certificate or DNS failure | Caddy renews before expiry (lead time **OPEN**); an expired or wrong certificate breaks every client; a wrong DNS record sends clients away | re-issue (minutes; blocked up to 7 days by the duplicate limit, D13); fix the record, then wait its TTL (300 s today, E20) plus browser caches (60 s minimum, A21) | minutes | 10-15 min | a week (rate limit); DNS 300 s + resolvers that stretch TTLs (A22) | neither; slice 6 cuts the record's TTL from 300 s to 60 s (A19); a certificate-expiry alarm is **OPEN** |
| F12 | Records archive unreachable | the oldest record not in the bucket is over 5 s old (`specs/001-api-and-accounts.md:484-488`) | by design the exchange **pauses**: new requests get 503 `records_unavailable`, seals are skipped, the page says "trading paused: records unavailable". **Restored means** the backlog is in the bucket, requests are taken again, and the next scheduled seal runs | the archive's outage + 0.25 s tick + one seal interval | same | **OPEN**: S3's SLA (A39) bounds a monthly error rate, not one outage | neither, and no tier should: a second host uses the same bucket. An AZ loss does not cause it (A38) |

F7b and F7c add 10 s (the EIP) when the other host's process wins after a database failover.
Each Tier 0 time from F4 on is an estimate. Everything AWS does inside F4 to F8 is "typical",
never bounded.

### 15.4 The proposed objective

Plain statements the owner can accept or change. "Pilot" is Tier 0, decided today. "Mainnet" is
Tier 1 with database (a), decided today. Each time is from the failure to an order accepted
through the public name. Each is a constant in `fbx-budget` (rule 5) and a check or drill.

**Time to restore service (RTO), the recommended set:**

| # | Statement | Pilot (Tier 0) | Mainnet (Tier 1, a) | Design figure (15.3) |
|---|---|---|---|---|
| O1 | If the exchange process fails (crash, kill, freeze, hang), trading resumes within | **60 s**, once slice 4's same-host standby fits in RAM (decision 10); without it a freeze is never detected (5.1) | **60 s** | 36-55 s |
| O2 | A planned deploy or a rollback interrupts trading for at most | **35 s** | **35 s** | 30.25 s |
| O3 | If the exchange's server fails (OS, hardware, its disk), trading resumes within | **no time promised** (internal target 30 min); a lost disk is a rebuild, **not claimed until slice 7's tool is built and T0-D7 has passed** | **2 min** | Tier 0 5-20 min; Tier 1 57 s (70 s OPEN) |
| O4 | If the database fails, trading resumes within | **5 min** for a database crash; a lost disk as O3 | **5 min** | ≈ 2 min (AWS typical 60-120 s, no bound) |
| O5 | If an AWS availability zone fails, trading resumes within | no time promised | **5 min** | ≈ 2.6 min |
| O6 | If the AWS region fails | no automatic recovery; the runbook (E29); a target set by spec 4 (RTS 7 says about two hours, V4) | same | hours |
| O7 | If the records archive cannot be reached | trading pauses by design and resumes at the next seal after it answers; no time beyond AWS's | same | |

**Data loss (RPO):**

- **O8. No acknowledged order or record is ever lost**, in every class but a region loss and a
  bad release that wrote wrong records (F10, a records incident under spec 1). Whether a Tier 0
  rebuild (F6) keeps resting orders, balances and `client_id` answers is **OPEN** until C17
  proves it with slice 7's tool; no such tool exists today (5.1). This
  holds in both tiers because "acknowledged" means "in the bucket" (E9, rule 2), and S3 keeps
  each object in at least 3 AZs (A38). A region loss loses records after the backup's last
  verified record (E29).
- **Where Tier 0 breaks it for other data.** A lost host disk (F6) loses every sign-in identity,
  session, API key and key-store change made since the last snapshot: up to 24 h with the
  approved daily snapshot (1 h is the shortest DLM interval, A37). Testers then sign in again
  and re-create keys. A PostgreSQL crash without a disk loss loses nothing committed (fsync and
  `synchronous_commit` are at their defaults: no override in `deploy/compose.yaml`;
  `grep -n "fsync\|synchronous_commit" deploy/compose.yaml`: no match).
- **Mainnet (a):** zero for committed database writes too: the standby is synchronous (D1).

**Availability a month, honest against AWS's SLAs (15.1):**

| | Publish | Internal target | What AWS's commitments back |
|---|---|---|---|
| Pilot (Tier 0) | none ("a test service") | 99% (438 min) | 99.40% (263 min) |
| Mainnet (Tier 1, a) | **99.5%** (219 min) | 99.8% (87.6 min) | 99.84% (70 min) |

AWS's commitments cannot back 99.9% for any tier: the records bucket's SLA alone is 99.9%, and
trading pauses without it. The pilot's 99% excludes a lost disk (F6), a failed AWS recovery
(F5) and a zone loss (F8): any one of those alone can exceed 438 min.

**Operators told (detection to notification):**

- **O9. An operator mail within 5 minutes** of the public status leaving `serving`. Expected
  about 2.5 to 3 min: Route 53 HTTPS check every 30 s x 3 failures (90 s, A18), a 1-minute alarm
  period, SNS mail (delivery time **OPEN**). C15 measures it.

**Re-opening rule for clients:**

- **O10. After an automatic failover of 15 minutes or less (O1, O2, and O3 to O5 in Tier 1)
  the exchange resumes by itself.** It answers 503 `starting`, `standby` or `resuming` with
  `Retry-After` (5.4), then serves. Resting orders stand and no acknowledged order is lost.
  That no notice is needed after a short gap is **our proposal, not sourced**: the venues in
  15.2 add a state or a notice after downtime. Owner decision 9.
- **O11. After an outage over 15 minutes, or any rebuild (F6, F8 in Tier 0, F9)**, matching
  resumes only after notice: `/v1/status` and the page show a new state `cancel_only` with the
  time of the first seal, at least 15 minutes ahead (V5); cancels are taken meanwhile, as V1 and
  V3 do. **No such state exists today** (the 503 `opening` is about account opening,
  `specs/001-api-and-accounts.md:130-133`): it needs its own plan, decision 9 (10.2). **Until it
  is built, a long outage reopens without notice**, and the page and the API reference say so.
  In the pilot that covers O3 to O5, which can run past 15 minutes.

**Cost, us-east-1, a month at 730 h** (pricing API, `aws --profile fbx-pilot pricing get-products
--region us-east-1`, 2026-11-28):

| Line | Price | Pilot (Tier 0) | Mainnet (Tier 1, a) |
|---|---|---|---|
| Route 53 health check, AWS endpoint | US$0.50; "up to 50 ... for free" (A47); the account has 0 (`aws route53 list-health-checks`: none) | US$0.00 | US$0.00 |
| HTTPS on that check (an optional feature) | US$1.00 (`Health-Check-Option-AWS`) | US$1.00 | US$1.00 |
| CloudWatch alarms: status down, system check, instance check | 3 x US$0.10 | US$0.30 | US$0.30 |
| DLM daily snapshot, 20 GB, 7 kept | US$0.05 a GB-month; first copy at most US$1.00, growth unmeasured | ≈ US$1.00 | ≈ US$1.00 |
| Standby `t3.small` + 20 GB gp3 + public IPv4 | US$15.18 + US$1.60 + US$3.65 | | US$20.43 |
| RDS PostgreSQL `db.t4g.small` Multi-AZ + 20 GB gp3 Multi-AZ | US$47.45 + US$4.60 | | US$52.05 |
| Cross-AZ traffic | US$0.01 a GB each way (`DataTransfer-Regional-Bytes`); volume **OPEN** | | small |
| **Total** | | **≈ US$2.30** + snapshot growth | **≈ US$74.78** + traffic |

**A correction to the approved US$1.80.** The approval priced the health check at US$0.50 and
missed that an HTTPS check is an optional feature at US$1.00. The basic check is free (first 50),
so the pilot total is about US$2.30, US$0.50 over the approval (decision 7b, 10.2).

### 15.5 Two alternatives

| | Cheaper: Tier 0 plus a managed database, no standby host | Recommended (15.4) | Stricter: Tier 1 with database (b), fast checks, hourly snapshots |
|---|---|---|---|
| O1, O2 | 60 s, 30 s | 60 s, 30 s | 60 s, 30 s |
| O3 server | 30 min (AWS recovery; the disk no longer holds the data, so no rebuild) | 2 min | 90 s |
| O4 database | 5 min (a) | 5 min | **90 s** (D2 typical 35 s + 27 s) |
| O5 zone | no promise for the host's zone | 5 min | **90 s** if the database's zone is lost alone; 2 min for both |
| O8 data | zero for committed writes (identities kept) | zero | zero (semisynchronous, D2) |
| O9 told | 5 min | 5 min | **3 min** (10 s checks: 30 s + 1 min alarm) |
| Publish | 99% | 99.5% | 99.5% (the SLA ceiling is the same 99.84%) |
| Month | (a) US$52.05 + US$2.30 = **≈ US$54.35**; with (a') `db.t4g.micro` **≈ US$30.26** | **≈ US$74.78** | US$201.44 (section 9) + US$1.00 fast interval + US$2.30 = **≈ US$204.74** |
| Gives up | a host or zone loss is minutes to hours; (a') RAM is **OPEN** | | money: over the pilot's whole US$200 budget; no burstable class |

RDS Proxy (US$0.015 a vCPU-hour, 2 vCPUs on `db.t4g.small`: US$21.90) is in none of these: its
gain for an unplanned failover of a Multi-AZ instance is not published (A32). Measure it in T1-D1
before buying.

### 15.6 Measured, documented or OPEN, and the drills that close it

Nothing in 15.3 is measured yet. Documented (T or S): every AWS part. OPEN: the takeover, Caddy's
move, the EIP move, every Tier 0 host time, RDS's real failover on our load, the restore time,
SNS mail delay, Caddy's renewal lead time. **No statement in 15.4 goes on the page or in the API
reference until its drill has passed on the pilot and its number is written here.** Until then
the page says "target".

| Statement | Turned into a measured number by |
|---|---|
| O1 | C1, C4, C4b, C11, C12, C12b, C12c; T0-D1, T0-D2, T0-D3 |
| O2 | C13 |
| O3, Tier 0 | T0-D5 (stop and start), new T0-D6 (a reboot from inside the OS) |
| O3, lost disk | new T0-D7 (needs slice 7's `fbx-rebuild`): on the test env, a rebuild from a snapshot and the bucket into an empty journal, timed, with C17's comparison |
| O3, Tier 1 | T1-D2 (C16) |
| O4 | T1-D1 (a forced RDS failover, "Reboot with failover", D1) |
| O5 | new T1-D4: stop the writer host and force an RDS failover at the same moment |
| O8 | C2 (fencing at commit), C9, C17 (rebuild into an empty journal, state compared with client answers), C16 |
| O9 | C15 |
| O10, O11 | C6 (states), C8; O11's own plan |

Sources (all read 2026-11-28; AWS doc pages are undated):

- A1 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/ec2-instance-reboot.html
- A2 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/monitoring-system-instance-status-check.html
- A3 https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/UsingAlarmActions.html
- A4 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/ec2-instance-recover.html
- A5 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/instance-configuration-recovery.html
- A6 https://docs.aws.amazon.com/autoscaling/ec2/userguide/health-check-grace-period.html
- A7 https://docs.aws.amazon.com/autoscaling/ec2/userguide/health-checks-overview.html
- A8 Colin Percival, 2021-08-12, http://www.daemonology.net/blog/2021-08-12-EC2-boot-time-benchmarking.html
- A9 https://docs.aws.amazon.com/ebs/latest/userguide/ebs-attaching-volume.html
- A10 https://docs.aws.amazon.com/ebs/latest/userguide/ebs-volumes-multi.html
- A11 https://aws.amazon.com/ebs/features/
- A12 https://docs.aws.amazon.com/ebs/latest/userguide/ebs-initialize.html
- A13 https://docs.aws.amazon.com/ebs/latest/userguide/ebs-fast-snapshot-restore.html
- A14 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/instance-store-lifetime.html
- A15 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/elastic-ip-addresses-eip.html
- A16 NGINX, May 2017, https://docs.nginx.com/nginx/deployment-guides/amazon-web-services/high-availability-keepalived/
- A17 https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/scenarios-enis.html
- A18 https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/dns-failover-determining-health-of-endpoints.html
- A19 https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/resource-record-sets-values-failover.html
- A20 https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/best-practices-dns.html
- A21 Daniel Aleksandersen, 2018-12-19, https://www.ctrl.blog/entry/dns-client-ttl; Eric Lawrence, 2022-03-31, https://textslashplain.com/2022/03/31/chromiums-dns-cache (read through a search summary)
- A22 RIPE Labs, https://labs.ripe.net/Members/giovane_moura/dns-ttl-violations-in-the-wild-with-ripe-atlas-2 (4.17%); Chung et al. 2023, https://vtechworks.lib.vt.edu/items/ffad149a-0fa0-464c-ba29-eb6607c60ebf (8.74%) (both read through a search summary)
- A23 https://docs.aws.amazon.com/elasticloadbalancing/latest/application/target-group-health-checks.html
- A24 https://docs.aws.amazon.com/elasticloadbalancing/latest/network/target-group-health-checks.html
- A25 https://docs.aws.amazon.com/elasticloadbalancing/latest/network/edit-target-group-attributes.html
- A26 https://aws.amazon.com/global-accelerator/faqs/
- A27 https://docs.aws.amazon.com/global-accelerator/latest/api/API_CreateEndpointGroup.html; pricing API `Global-Accelerator-fixed-fee`
- A28 https://aws.amazon.com/blogs/database/amazon-rds-multi-az-with-two-readable-standbys-under-the-hood/ (read through a search summary)
- A29 https://docs.aws.amazon.com/whitepapers/latest/amazon-aurora-mysql-db-admin-handbook/dns-caching.html
- A30 https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/rds-proxy.html (connections kept); https://aws.amazon.com/rds/proxy/ (the "66%", a product page, not the user guide)
- A31 https://aws.amazon.com/rds/features/multi-az/ (read through a search summary)
- A32 AWS Database Blog, 2024-12-09, https://aws.amazon.com/blogs/database/using-rds-proxy-with-amazon-rds-multi-az-db-instance-deployment-to-improve-planned-failover-time/ (read through a search summary)
- A33 https://patroni.readthedocs.io/en/latest/dynamic_configuration.html
- A34 https://gitlab.com/gitlab-com/gl-infra/production-engineering/-/issues/7790 (read through a search summary)
- A35 https://etcd.io/docs/next/faq
- A36 https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/USER_PIT.html
- A37 https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-dlm-lifecyclepolicy-createrule.html
- A38 https://aws.amazon.com/s3/storage-classes/
- A39 https://aws.amazon.com/s3/sla/ (updated 2023-11-28)
- A40 https://aws.amazon.com/kms/sla/ (updated 2022-11-29)
- A41 https://aws.amazon.com/pinpoint/sla/ (SES, updated 2024-07-24)
- A42 https://aws.amazon.com/route53/sla/ (updated 2025-04-16)
- A43 https://aws.amazon.com/compute/sla/ (updated 2022-05-25)
- A44 https://aws.amazon.com/rds/sla/ (updated 2024-01-22)
- A45 https://aws.amazon.com/rds/aurora/sla/ (updated 2025-03-12)
- A46 https://aws.amazon.com/elasticloadbalancing/sla/ (updated 2026-11-25)
- A47 https://aws.amazon.com/route53/pricing/
- V1 https://docs.kraken.com/api-reference/market-data/get-system-status.md
- V2 https://support.kraken.com/gb/articles/360022837571-Platform-outage-options (updated 2026-02-13)
- V3 https://status.exchange.coinbase.com/incidents/q5s03rng3nc0 (2024-10-26)
- V4 Delegated Regulation (EU) 2017/584, Art. 15(2), https://www.legislation.gov.uk/eur/2017/584/article/15
- V5 https://www.afme.eu/publications/position-papers/joint-statement-on-equity-market-outages-perspectives-of-exchange-participants (2025-10-08)
- V6 https://www.fsb.org/2024/06/market-outages/ (2024-06-05)
- V7 Delegated Regulation (EU) 2025/299, Art. 4, https://www.springlex.eu/en/packages/mica/rts-cr-regulation/article-4/ (OJ 2025-02-13)

## 16. Review

Codex is out until 2026-11-29. One fresh read-only review agent read this plan and the code it
cites (fbx-exchange `ca7fd337`, plan 1j, fbx-custody `7febc6b`). It found 16 problems; all are
folded in above. Codex's adversarial round is still owed before the owner reads this.

| # | Finding | Severity | Answer |
|---|---|---|---|
| 1 | A hang that still renews the lease is never replaced | major | the self-probe (5.1); C12b |
| 2 | The 60 s clock stopped at `markets`, a proxy; the catch-up of missed seals was missing | major | the clock stops at an accepted order (section 1); catch-up inside `TAKEOVER_BOUND` |
| 3 | A database outage kills the standby; Docker's delay grows to 60 s | major | standby mode reconnects instead of exiting; C2c; budget note in 5.2 |
| 4 | Pre-lease checks go stale while the standby waits | major | all re-run after the take; C2b |
| 5 | C13 could not pass with a cold standby; the 1j reader lacks restore methods | major | warm restore moved into Tier 0 with the reader's new methods; C13 relaxed to `TAKEOVER_BOUND` |
| 6 | "Next try 2 s" clashed with the 60 s backoff; in-flight fetches hang 15 s | major | status poll capped at 2 s, in-flight reads aborted; Tier 1 total states the 67 s case as OPEN |
| 7 | The EIP move can race | major | the holder re-asserts the association while it holds the lease |
| 8 | A snapshot restore of the journal database is a breach; the cost was not a bound | major | snapshots restore identities and keys only; the journal comes from the bucket; cost an estimate |
| 9 | C9 was not deterministic and could pass today | major | a pause point after the commit; asserts the pending order and the same id |
| 10 | The "not applied" 503 list was mis-sourced; E13 missed codes; Caddy needs its own code | minor | list reworded with sources; E13 widened; `unreachable` |
| 11 | Fencing caveats on clocks; rule 3 not true for `/auth`, `backup-position`, `rails` | minor | 5.2 caveats, OPEN; G10; slice 2 |
| 12 | E18, E26, G1 and `ACQUIRE_POLL` misdescribed | minor | fixed |
| 13 | Holder names; the standby's other secrets; service built before the take | minor | G9, unique `FBX_HOLDER`; master and CSRF keys; wrong builds |
| 14 | C4 and C2 were proxies; Caddy's health timeout missing | minor | C4 trace count as the red; C2 reads epochs from the database; 3 s traffic move |
| 15 | Missing cost lines | minor | standby IPv4, `t3.medium`, backups and gets added |
| 16 | Facts that should be OPEN | minor | Docker's 10 s reset, the OOM victim, the frozen backlog |

### 16.1 Round 2: section 15 (2026-11-28)

Codex is still out until 2026-11-29. One fresh read-only review agent attacked section 15 and
the edits for wrong or stale AWS numbers, arithmetic and promises the tiers cannot keep. It
spot-checked 14 sources (13 matched; one was the wrong page) and re-did every sum (all held).
It found 16 problems; all are folded in. Codex's adversarial round is still owed.

| # | Finding | Severity | Answer |
|---|---|---|---|
| 1 | In Tier 1 the remote standby could win a process failure, adding the EIP move: O1 broken at 62 s | major | `REMOTE_STANDBY_DELAY` 5 s, so the same-host standby goes first (5.2); host-loss totals now 57 s |
| 2 | The public wording promised "up to 30 minutes" for a server failure that is unbounded and cannot be drilled | major | O3 Tier 0 "no time promised", internal target 30 min; wording changed (10.2, 8) |
| 3 | "No notice needed" after O3-O5 clashed with O11 and is unsourced | major | O10 limited to 15 min, marked as our proposal; until O11 is built, long outages reopen without notice, said plainly |
| 4 | The EIP move rests on the EC2 API, which has no SLA and may fail in an AZ event | major | OPEN in section 14; T1-D2 and T1-D4 test it; NLB as O5's fallback |
| 5 | 5.1 said Tier 0 does not cover PostgreSQL; O4 promised 5 min | major | 5.1 now points to F7-0 |
| 6 | "First 200" and "60 s" left in C11, C16, 5.5, section 7 | major | all now "an order accepted" and the class's bound |
| 7 | F8 "no outage" ignored the RDS primary's zone | minor | fixed |
| 8 | The in-flight figure counted the client's 2 s twice | minor | 57.25 − 2 + 15 = 70.25 s |
| 9 | O2 30 s was under F3's 30.25 s; C13's 2 s was under Caddy's 3 s | minor | O2 35 s; C13 warm 5 s |
| 10 | An SLA is a credit level, not a ceiling; products assume independence | minor | reworded: "what AWS's commitments back" |
| 11 | The pilot's 99% target is broken by one F5, F6 or F8 | minor | those classes are stated outside it |
| 12 | Route 53's free 50 is an offer with a term | minor | term OPEN; D8 caveat updated |
| 13 | Aurora's 5 s TTL came from the MySQL handbook; the 66% is on a product page | minor | TTL OPEN; A30 says where the 66% is |
| 14 | Stale decision references; `t3.medium` "not pulled" | minor | decision 10 added; price pulled |
| 15 | O1 in the pilot depends on slice 4 fitting in RAM | minor | stated in O1; decision 10 |
| 16 | O8 missed F10 and the rebuild's state | minor | both added |

## 17. Codex review round 1 and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/plan-1zg-codex1.txt` (Codex, run on
draft 3; 7 findings). The overseer's default ruling was ACCEPT unless the code proves a finding
wrong. Each finding was checked against this worktree; none was wrong.

1. **ACCEPTED.** Disk recovery was not implemented. Verified: `fbx-recover-at` is a test
   fixture that refuses mainnet journals, needs `test-util`, and deletes rows past a cut in an
   existing journal (`crates/fbx-api/src/bin/fbx-recover-at.rs:1-5`, `:13-15`;
   `crates/fbx-api/Cargo.toml:19`). Changed: new slice 7 builds a production `fbx-rebuild`
   (bucket into an empty journal) and drill T0-D7 with check C17; the disk-loss restore target
   (O3, lost disk) depends on it and is marked "not claimed until drilled" (5.1, 15.3 F6, 15.4
   O3, O8, 15.6).
2. **ACCEPTED.** The self-probe read `/v1/status`, which is 503 for `paused` and `resuming`
   (draft 3, 5.4). Changed: a separate `GET /v1/live`, 200 in every state, dialled on the public
   listener's loopback address; every non-serving state counts as responsive (5.1, 5.4, rule 3);
   new checks C6b and C12c.
3. **ACCEPTED.** 5.4 said `unreachable` and C7 expected `unavailable`; Caddy has no error
   handling today (`deploy/aws/Caddyfile.pilot.j2:17-20`). Changed: two exact Caddy error paths,
   `unreachable` (a proven failed dial, the only "safe to retry") and `upstream_lost` (after
   send, unknown); a spike pins the distinguishing field first, and with none every Caddy error
   is unknown; C7 tests both with an order and a cancel (5.4, section 7, 13 D11).
4. **ACCEPTED.** Draft 3's slice 1 checks read `/v1/status` (slice 2) and needed Caddy and the
   warm restore (slice 4 or 7). Changed: the protocol is now slice 1 and standby mode slice 2;
   C4 is split into C4m (a measurement in slice 2) and C4b (the bounded takeover through Caddy
   in slice 4, after the warm restore if C4m needs it); slices renumbered (section 8).
5. **ACCEPTED.** Nothing woke a backed-off order on a serving transition. Changed: page item 5
   and the API guidance: on `serving`, abort an in-flight order, resend pending orders at once
   on their own `client_id`, end a 5xx's `Retry-After` wait, keep a 429's; new check C10b
   (5.4, section 7).
6. **ACCEPTED.** The EIP cost was "none" and the stale-holder race was not bounded. Fetched the
   cited AWS page (2026-11-29): "you may be charged for each time the Elastic IP address is
   remapped" (D16); the EC2 and VPC pricing pages list no remap price, so the cost is marked
   **unverified**. Changed: call `AssociateAddress` only on a mismatch found by a 2 s read, only
   with half the lease left; drill T1-D5 holds a stale call back and measures the window;
   decision 3 now chooses EIP or NLB on measured numbers (5.2, section 9, 10.2).
7. **ACCEPTED.** C2 sampled status every 50 ms and C16 checked only watermarks. Changed: C2
   holds an old transaction across a takeover and asserts its commit fails (ended session or
   `FB002`, `crates/fbx-io/src/db.rs:230-246`, `V18__lease_clock_and_release.sql:15`); C17
   rebuilds into an empty journal and compares balances, open orders and `client_id` answers
   with what clients were told, and resent ids place nothing; C16 runs C17's comparison
   (section 7).

The owner's decisions in 10.1 (the per-class restore targets, Tier 0 now, Tier 1 before
mainnet, the database choice, the approved spend) and the 15-minute cancel-only notice (O11) are
unchanged; only slice numbers in 10.1 are annotated.

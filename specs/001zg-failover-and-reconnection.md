# Plan 1zg: failover and reconnection

Status: draft plan 2, 2026-11-28, after one review round (section 15). Plan only; nothing here is built. Risk tier A (records, the
writer lease) for slices 1, 4 and 7; tier B for slices 2, 3, 5 and 6; tier C for slice 8.
Measured on fbx-exchange `main` 63852798, plan 1j draft 6 (PR #233, branch
`plan/1j-bounded-start`) and fbx-custody `main` 7febc6b. Codex is out until 2026-11-29; this
draft had one fresh read-only review agent instead (section 15).

## 1. The requirement

The owner, 2026-11-28, verbatim: "Consider user expectations, if exchange goes down and needs to
auto fail over, fail over exchange needs to be ready within 60 seconds, need auto fail over or
reconnect for all clients and stakeholders."

On the same day he approved, for plan 1j: the full records check moves to the background after
serving; a 60 s start target; a recorded breach blocks later starts.

This plan reads the requirement as two rules.

- **R1.** After the serving exchange dies, hangs or loses its host, an exchange is serving again
  within 60 s. No acknowledged order or record is lost. Two writers never write (fencing).
- **R2.** Every client and stakeholder reconnects without a human: the web page, API users with
  keys (and the future ccxt adapter), the custody service, the verifier, operators and alerts.
  Each learns the truth (starting, standby, resuming, serving, paused, stopped) and resumes
  safely. No retry places an order twice.

**The 60 s clock.** It starts at the last moment the old writer could act: its last lease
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
   Slice 2 makes this true for `/auth`, `backup-position` and `rails` too (G10).
4. **The clock rule stands.** No process writes before chrony is trusted.
5. **Every part of the 60 s budget is a constant in `fbx-budget`**, and a check measures the real
   outcome (first 200 through the public address), not a proxy.

## 5. Design, in tiers

### 5.1 Tier 0: one host, the pilot today

**What it adds.**

- **The successor waits for the lease** (slice 1). On a live lease the binary stays up, answers
  503 `standby` (5.4), and asks again every 250 ms (a new retry loop; today `ACQUIRE_POLL`,
  `lib.rs:149`, paces only the blocker sweep, `db.rs:244`). This needs plan 1j slice 2's holding
  router. It replaces the exit of E5. Each process gets a unique `FBX_HOLDER` (G9).
- **After the take, the standby re-runs every check it made before the lease**: the launch
  record and terms, `check_backup_position`, the key store, the clock trust (`main.rs:1357-1375`),
  and 1j's `archive_walk` breach row. It pings and reopens its journal, key store and API journal
  connections first: a connection opened hours ago may be dead, and today a dead watched
  connection ends the process (`main.rs:1071`, `:1474`). The service, and so the custody grace of
  E14, is built only after the take (`service.rs:296-300`).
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
- **A self-probe.** A process can hang where it still renews its lease: a stuck accept loop or
  `/auth` proxy. The lease then never lapses and no health check may move the writer (rule 1).
  So the writer probes its own `/v1/status` over loopback; after `SELF_PROBE_FAILS` (recommended
  5 s of failures) it releases the lease and exits, and the standby takes it.
- **A warm restore in Tier 0 too** (slice 4, if slice 1's measurement needs it). The standby
  restores the snapshot and replays read-only while it waits, then after the take replays only
  the rows after its position and runs 1j's probe. Plan 1j's read-only reader has only `segment`
  and `segments_page` (1j section 4.2); this needs snapshot reads and a row page on it too.
- **Deploys without a gap.** Restart the standby on the new image first, then TERM the writer;
  its clean release (E4) hands over at once.

**Covered:** a crash, a kill, a wedged loop, a frozen process, a hang that still renews (by the
self-probe), a deploy. An out-of-memory kill is covered only if the kernel picks an exchange
process; on 2 GiB it may pick PostgreSQL (**OPEN**). **Not covered:** the host, its disk, its AZ, PostgreSQL itself (the one
database container), Docker itself.

**Time budget (writer process fails, host fine):**

| Part | Bound | Source |
|---|---|---|
| Lease expiry, from the last renewal | 15 s | E3 |
| Standby notices | 0.25 s | `ACQUIRE_POLL` |
| Takeover: lease taken to orders accepted, re-checks and catch-up of missed seals included | 25 s, **a target, unmeasured** | new `TAKEOVER_BOUND`; slice 1 measures (5.5) |
| Caddy moves traffic | 3 s: health interval 1 s, 2 fails, plus its health timeout; **OPEN until measured** | Caddy active health checks (D11) |
| The client's next try | 2 s: the page's status poll is capped at 2 s, whatever its write backoff | `app.js:617`; 5.4 |
| **Total** | **45.25 s** | |

Without the same-host standby (slices 1 to 3 only) a crash still fits if the container had run
over 10 s, so Docker's delay is back at 100 ms (D10), and the new process waits on the lease
(slice 1). A freeze does not fit: it is never detected.

**A host loss in Tier 0, honestly.** EC2 recovers the instance onto new hardware when the system
status check fails, keeping its IP, Elastic IP and EBS volumes (D5). Status checks run every
minute (D6); AWS states no recovery time. Then the host boots, Docker starts the stack in its
order (PostgreSQL with its health check, the setup jobs, Kratos, the exchange; unit timeout
900 s, `fbx-pilot.service:14`), and the exchange starts. **Estimate: 5 to 15 minutes, not
measured.** A stop and start of the instance in a rehearsal measures the boot-to-first-200 part
(drill T0-D5). An OS hang that fails only the instance check is not auto-recovered (D5); a
CloudWatch reboot alarm (three 1-minute periods, D5) adds at least 3 minutes. **A lost root
disk is worse:** no snapshot exists (E21), so the journal database, the key store and every
Kratos identity and session are gone. The records survive in the locked bucket, and
`fbx-recover-at` rebuilds a new generation from them; every tester signs up again (the page
already warns that sign-in details "cannot be rebuilt from the trading records"). Hours, and a
reset of accounts. A daily snapshot of the disk (slice 6, an estimate of a few US$ a month)
keeps the identities and keys, **and only those**: a day-old journal database is behind the
bucket, and a writer on it would define segments under existing keys with other bytes, an
integrity breach (`specs/001-crypto-batch-demo.md:605-618`); it would also roll back the key
store's `last_nonce` (`crates/fbx-api/src/keys.rs:1464`) and key fence. So a restore takes the
`identity` database and the key store from the snapshot (fencing keys again), and the journal
from the bucket with `fbx-recover-at`. Slice 6 writes that runbook; it never restores the
journal database.

**Cost:** compute none (same host). RAM on the `t3.small` (2 GiB) for a second exchange
process: **OPEN**, measured on the test env first; if it does not fit, the instance grows one
size (owner decision 1). Alarms and snapshots: section 9.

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

**Recommended database:** for the pilot, none of these now (owner decision 1). For production,
(a) as spec 1 says if the 60 s promise covers the exchange's hosts only, or (c) if it must cover
a database or AZ failure too (owner decision 2). Prefer a managed failover over our own
replication either way.

**What decides and fences.** Only the lease (rule 1). The standby waits in standby mode
(slice 1) on its own host. When the writer's host goes, the lease expires and the standby takes
it. When the database fails over, the writer's statements fail, its lease lapses by its own
clock (E7), it stops (E8), and whichever process reconnects first takes the lease. A partitioned
old writer answers 503 `stopped` once its lease time passes (E7) and cannot commit (E1).

**Two caveats on fencing (OPEN, drills T1-D1 and T1-D3 pin them).** The process gate counts from
its monotonic clock before the renewal was sent (`db.rs:227`, `:262`); the database counts on
`clock_timestamp()` (`V18:1-4`). If the database fails over to a host whose clock runs ahead, or
the guest's monotonic clock skips a VM pause, an old writer can serve reads past the database's
expiry until its own `lease_until`. Writes stay fenced (E1). And during a database failover each
start exits fast, so Docker's delay never resets and climbs toward 60 s (D10): standby mode must
retry its connections itself rather than exit, and the drill measures it.

**How the standby stays inside 60 s.** It runs with chrony trusted, its listeners bound, and its
database connection open. If slice 1 measures a takeover over `TAKEOVER_BOUND`, slice 7 adds a
warm restore: the standby restores the snapshot and replays, read-only, while it waits (on plan
1j's read-only reader, 1j section 4.2). After the take it replays only the rows after its
position and runs 1j's probe. Every row it replayed is on the chain the new writer then extends,
so no rule of spec 1 changes.

**How traffic moves.**

| Option | Time | Monthly | Verdict |
|---|---|---|---|
| The new lease holder moves the Elastic IP to itself (`ec2:AssociateAddress` with reassociation), and re-asserts it every few seconds while it holds the lease, so a slow call by an old holder cannot leave the address on a non-holder | not documented (D7): **OPEN**, measured in drill T1-D2, with the instance credentials and the EC2 API reachable; budget 10 s | none (the EIP exists) | **recommended**: traffic follows the lease, no new part |
| Route 53 failover records with a health check | 10 s checks (D8) × threshold (1 to 10) + TTL + browser DNS caches we cannot bound | US$0.50 + US$1.00 for 10 s checks (D8) | rejected: not bounded |
| A Network or Application Load Balancer with health checks | 5 s interval × 2 fails = 10 s to mark unhealthy (D9); time to stop routing not documented | US$16.43 + capacity units (D9) | alternative if the owner prefers no AWS write from the hosts |

An EIP is regional, so it moves between AZs. The hosts' role gains only the right to associate
that one address.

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
  (Let's Encrypt allows 5 duplicates a week, D13). **OPEN**, chosen in slice 7.

**Covered:** everything in Tier 0, plus the loss of the writer's host, disk or AZ (with the
standby in another AZ). **Not covered within 60 s:** a database failover under (a) (60 to 120 s
by itself), a region loss.

**Time budget (writer's host lost, database up):**

| Part | Bound | Source |
|---|---|---|
| Lease expiry | 15 s | E3 |
| Standby notices | 0.25 s | `ACQUIRE_POLL` |
| Takeover | 25 s target | `TAKEOVER_BOUND` |
| EIP move | 10 s, **OPEN** | D7; drill T1-D2 |
| The client's next try | 2 s, if its fetch to the dead host is cut short; a fetch already sent there hangs up to the page's 15 s timeout (`app.js:228`), so the page aborts in-flight reads when `/v1/status` changes | 5.4 |
| **Total** | **52.25 s** (67.25 s for a client whose fetch was in flight to the dead host: **OPEN**, the page change must bring it inside) | |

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
- Caddy answers for a dead process. When it cannot dial an upstream it returns JSON 503
  `unreachable` with `Retry-After: 2`, not an empty 502. (A new code: the exchange already sends
  `unavailable` after it may have acted, E13.) It retries a request whose connection
  failed (always safe: the exchange never saw it, D11) for up to 2 s, and never one that was sent.

**Which answers mean "not done".** A write is surely not applied only when its answer is 503
with `starting`, `standby` or `unreachable` (no writer saw it), `resuming` or
`records_unavailable` (refused by the service task, `service.rs:1168-1201`), `clock` or `paused`
(refused by the writer, which writes nothing for them: `http.rs:3914-3926`, `book.rs:1126-1131`),
or a 4xx. Every other outcome (a timeout, a dropped connection, 502, 504, 503 `stopped`,
`unavailable`, `records_unavailable_pending`) is **unknown**. Slice 2 pins the list with a check
per code.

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

**API users, and the future ccxt adapter** (slice 2 writes the guidance in the API reference).

- Retry reads with `Retry-After`, then backoff with jitter.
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
adds `TAKEOVER_BOUND`: from the lease taken to the first 200 inside the host, target 25 s. It
holds 1j's probe (about 0.1 s), the snapshot restore and up to an hour of replay
(`SNAPSHOT_EVERY`, `lib.rs:34`). That replay is **unmeasured** (1j section 10). Slice 1 measures
it on CI with the 1j fixture. If it is over 25 s, slice 7's warm restore is required, not
optional.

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
- **Retry semantics:** RFC 9110 `Retry-After` (D14). The IETF draft "The Idempotency-Key HTTP
  Header Field" (draft-09, D14) is the standard to adopt when modify and cancel get ids (owner
  decision 6); today's `client_id` already does the same job for orders.

## 7. Checks (each red without its slice)

| # | Check | Red how | Slice |
|---|---|---|---|
| C1 | `a_successor_waits_for_a_killed_writers_lease_and_serves` (binary: kill -9 the writer; a second process started at once answers 503 `standby`, then serves within lease + `TAKEOVER_BOUND`) | today the second process exits `held by` (`binary.rs:1157-1160`) | 1 |
| C2 | `two_standbys_never_both_serve` (binary: three processes on one journal, each its own `FBX_HOLDER`; from the database, no two epochs' commit times overlap, and each take is epoch + 1; as a second view, at every 50 ms sample at most one answers 200 on `/v1/status`) | no standby mode | 1 |
| C2b | `a_standby_reruns_its_checks_after_the_take` (a breach row in `archive_walk` and a changed backup position written while the standby waits; the take refuses) | the pre-lease checks run once | 1 |
| C2c | `a_standby_survives_dead_connections` (PostgreSQL restarted while the standby waits; it reconnects and later takes the lease instead of exiting) | a dead watched connection ends the process (`main.rs:1474`) | 1 |
| C3 | `a_standby_answers_standby_on_every_listener` (public, custody, operator) | no standby mode | 1 |
| C4 | `a_takeover_reads_no_more_than_the_tail` (trace count, deterministic: the take's statements and gets do not grow from 20 to 2,000 segments before the snapshot), and the timing view: the real binary on 1j's fixture, writer killed, through Caddy, an order accepted within lease + `TAKEOVER_BOUND`; its number is recorded here before the bound is set, as 1j slice 3 does | a successor that exits (E5); the timing view alone is runner-dependent, so the trace count is the red | 1 |
| C5 | `every_503_carries_retry_after` (every refusal path in `http.rs` tests) | no header (E13) | 2 |
| C6 | `status_answers_the_true_state` (starting, standby, resuming, paused, stopped, serving) | no route | 2 |
| C7 | `caddy_answers_a_typed_503_when_the_exchange_is_down` (docker smoke: stop the exchange; `/v1/markets` and `/auth/sessions/whoami` give JSON 503 `unavailable` with `Retry-After`) | today an empty 502 (E19) | 2 |
| C8 | `the_page_keeps_the_session_through_a_restart` (page e2e: signed in; the exchange stops and starts; the page never shows the sign-in screen and returns to trading by itself) | E25 | 3 |
| C9 | `an_order_whose_answer_is_lost_stays_pending_on_its_id` (page e2e, deterministic: an `FBX_TEST_PAUSE` point after the commit and before the reply; the exchange is killed there; the page keeps the order pending, shows "outcome unknown", and its retry carries the same `client_id`; history then shows exactly one `order_accepted`) | E26: the 502 drops the pending order and the next order draws a new id | 3 |
| C10 | `the_page_backs_off_on_5xx_and_honours_retry_after` (fixture answers 503 with `Retry-After: 3`; no request within 3 s) | only 429 backs off | 3 |
| C11 | `a_frozen_writer_is_replaced_within_the_failover_bound` (local stack: SIGSTOP the writer container's process; through Caddy, first 200 within 60 s of its last renewal; after SIGCONT the old process is fenced and exits) | no standby, no Caddy health check | 4 |
| C12 | `a_wedged_writer_aborts` (test hook stalls the server loop; the process exits within `WATCHDOG_ABORT`) | no watchdog | 4 |
| C12b | `a_writer_that_renews_but_does_not_answer_hands_over` (test hook stops the accept loop only; the writer releases and exits within `SELF_PROBE_FAILS`; the standby serves) | no self-probe | 4 |
| C13 | `a_deploy_hands_over_within_the_takeover_bound` (local stack: new image as standby, TERM the writer; through Caddy, an order accepted within `TAKEOVER_BOUND`; with the warm restore, within 2 s) | today the restart is a full start | 4 |
| C14 | `custody_follows_the_lease_holder` (fbx-custody, two exchange processes; the writer is killed; custody's next write lands on the new one with the same token) | custody knows one address | 5 |
| C15 | `the_exchange_down_alarm_fires` (rehearsal on the pilot: stop the exchange for 5 min; the alarm mail arrives; times recorded) | no alarm (E22) | 6 |
| C16 | `the_failover_drill_meets_60_s` (pilot rehearsal, Tier 1 only: force-stop the writer's host; first 200 through the public name within 60 s; every acknowledged watermark a client holds is in the bucket) | no standby host | 7 |

Every timing check measures the real outcome (first 200 through the public address) and uses the
budget constants, so the timing literals gate (`check/timing_literals.py`) holds.

**Drills** (rehearsed, recorded, each with a pass line):

- T0-D1 kill the writer process (C1, C11); T0-D2 freeze it (C11); T0-D3 wedge it (C12);
  T0-D4 a stale second writer: two standbys and a writer, the writer's lease row forced expired
  by `fbx_test_db::advance_lease_clock` while it still runs (C2); T0-D5 stop and start the
  instance, time to the first 200 (rehearsal, an AWS write the owner approves).
- T1-D1 cut the database: on the local stack, `docker network disconnect` PostgreSQL for 20 s
  (CI); on the pilot, a forced RDS failover (rehearsal). T1-D2 kill the writer's host (C16).
  T1-D3 partition the old writer from the database while it keeps its EIP: it answers 503
  `stopped` after its lease time and the new holder takes the EIP.

## 8. Slices, in build order

Each slice: plan-only commit, then failing checks only, then code.

| # | Slice | Tier | Risk, rounds | Checks | Depends on |
|---|---|---|---|---|---|
| 1 | Standby mode: wait for the lease, answer 503 `standby`, `TAKEOVER_BOUND` measured and set | 0 | A, up to 4 | C1-C4 | 1j slices 1-3 (probe, holding router, gates) |
| 2 | The protocol: `Retry-After` on every 503, `GET /v1/status`, Caddy's typed 503 and dial retry, API guidance | 0 | B, 2 | C5-C7 | 1j slice 2 (`starting`) |
| 3 | The page: keep the session, true status, backoff, unknown outcomes | 0 | B, 2 | C8-C10 | 2 |
| 4 | Same-host standby, Caddy health checks, the watchdog, gapless deploys (W8 changes) | 0 | A, up to 4 | C11-C13 | 1, 2; RAM measured |
| 5 | Custody (fbx-custody): every address, `standby`, `Retry-After`; certificate names every address | 0 and 1 | A (money), up to 4 | C14 | plan 1zb's custody rollout (PR #229) live first; 4 |
| 6 | Alarms and snapshots: Route 53 health check and its alarm, EC2 recover and reboot alarms, a daily DLM snapshot of the exchange disk | 0 | B, 2 | C15 | 2; AWS writes (owner) |
| 7 | Tier 1: the database moved, the standby host, the EIP move by the holder, Caddy's certificate on both, warm restore if C4 needs it | 1 | A, up to 4 | C16, T1 drills | owner decision 1; 1-6; best at a relaunch (plan 1zb's W10 wipe), so no live data moves |
| 8 | The runbook: each drill as a recorded operator step with its pass line | all | C, 1 | the drills | 1-7 as built |

**Wrong builds the slices must refuse:**

- A health check, load balancer or operator that decides who writes (rule 1).
- A standby that serves a read before it holds the lease.
- A takeover that shortens the lease below `MIN_LEASE` to look fast; `MIN_LEASE` is what every
  path's worst gap was proven against (`lib.rs:94-96`).
- A page or client that retries an order with a new `client_id`, or resends a cancel.
- Caddy retrying a request that reached the exchange.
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
| Same-host standby | US$0 (RAM **OPEN**; one size up, `t3.medium`, if needed: price not pulled) | 0 | |
| Route 53 health check, 30 s, AWS endpoint | US$0.50 | 0 | D8 |
| CloudWatch alarms: status down, system check, instance check | 3 × US$0.10 = US$0.30 | 0 | `aws pricing get-products --service-code AmazonCloudWatch` |
| DLM daily snapshot, 20 GB disk, kept 7 days | **estimate**: the first full copy is up to 20 GB × US$0.05 = US$1.00; each day adds its changed blocks, unmeasured on a busy PostgreSQL volume, so a few US$ | 0 | `--service-code AmazonEC2`, `EBS:SnapshotUsage` |
| One size up for RAM, `t3.medium`, only if needed | US$0.0416 an hour (review's figure, **not pulled**) = US$30.37, US$15.18 more | 0 | |
| **Tier 0 total** | **about US$1.80 plus the snapshots' growth** | 0 | |
| Tier 1 with database (a) | about US$72.48 (5.2) | 1 | |
| Tier 1 with (a') | about US$48.39 | 1 | |
| Tier 1 with (c) | about US$129.01 + I/O | 1 | |
| Tier 1 with (b) | about US$201.44 | 1 | |

Also found: an idle Elastic IP, 3.226.151.234, associated with nothing (`aws ec2
describe-addresses`), at US$0.005 an hour, US$3.65 a month. Its purpose is unknown to this plan
(owner decision 7).

## 10. Owner decisions

1. **The certification pilot gets Tier 0 now** (slices 1-6), and Tier 1 waits. Tier 0 meets
   60 s for a crash, hang, freeze or deploy of the exchange process. It does not meet it for a
   host, disk, AZ or database loss: those are minutes (auto-recovery) or hours (a rebuild).
   Tier 1 costs about US$48 to US$72 a month against the remaining budget, and moves the
   database. **Recommended: Tier 0 now; Tier 1 before mainnet, at a relaunch.**
2. **Production's database.** RDS Multi-AZ (spec 1's choice) fails over in 60 to 120 s by
   itself; Aurora in under 60 s, often under 30 s, at about twice the price. **Recommended:
   Aurora, if the 60 s promise covers a database or AZ failure; this amends spec 1 Records 3's
   database line.** Otherwise keep RDS Multi-AZ and state the database case as outside 60 s.
3. **Traffic move in Tier 1:** the new lease holder moves the Elastic IP. **Recommended: yes**;
   a load balancer is the alternative.
4. **`TAKEOVER_BOUND` = 25 s**, beside plan 1j's `START_BOUND`; the 60 s failover budget is a
   `fbx-budget` constant with its parts (5.1, 5.2). **Recommended: yes.**
5. **The protocol:** `standby`, `GET /v1/status`, `Retry-After` on every 503, Caddy's typed 503.
   **Recommended: yes.**
6. **Ids for modify, cancel and cancel-all** stay deferred to the record format that carries
   `op` (E11); the page and the guidance say "read, never resend blind". **Recommended: defer;
   adopt the Idempotency-Key header (D14) then.**
7. **AWS writes for slice 6** (about US$1.80 a month plus snapshot growth), and whether to release the idle Elastic IP.
   **Recommended: yes to slice 6; release the EIP only after naming its owner.**
8. **What "ready within 60 seconds" promises the public.** Recommended wording for the page and
   the API reference: "If the exchange process fails, another takes over within 60 seconds. If
   its server fails, recovery takes minutes" (Tier 0), changed when Tier 1 is live.

## 11. What this does not cover

- A region loss (E29, 5.3).
- Load: a takeover under heavy traffic is not measured here.
- The verifier's own failover (it runs in the backup region, plan 1n; production only).

## 12. Dependencies

- **Plan 1j (PR #233):** slice 1 needs 1j's holding router (1j slice 2) to answer `standby`, its
  probe (1j slice 1) for a bounded start, and its gates (1j slice 3). `TAKEOVER_BOUND` sits next
  to `START_BOUND`.
- **Plan 1zb (PR #229):** slice 5 changes the custody service, so it follows 1zb's custody
  rollout. Slice 7 is cheapest at 1zb's W10 relaunch, when no live data has to move.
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
  US$1.00 for each optional feature such as the 10 s interval (read through a summary; to be
  checked on the page).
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
  slice 2's C7 pins it). Active health checks are on the same page.
- D12, systemd (https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html):
  the service "must call sd_notify(3) regularly with "WATCHDOG=1"" or it is terminated.
- D13, Let's Encrypt (https://letsencrypt.org/docs/rate-limits/): "Up to 5 certificates can be
  issued per exact same set of identifiers every 7 days."
- D14, RFC 9110 section 10.2.3 (https://www.rfc-editor.org/rfc/rfc9110.html#name-retry-after):
  "When sent with a 503 (Service Unavailable) response, Retry-After indicates how long the
  service is expected to be unavailable to the client." The Idempotency-Key draft
  (https://datatracker.ietf.org/doc/draft-ietf-httpapi-idempotency-key-header/, draft-09):
  "can be used to make non-idempotent HTTP methods such as POST or PATCH fault-tolerant."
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
  (slice 1, C4). The 25 s target rests on it.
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
- Exact Route 53 and load balancer prices were read through a page summary (D8, D9).

## 15. Review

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

# Plan 1zza: a disposable staging stack with the real custody service

Status: plan, draft 1, 2026-12-12. Class B (deploy tooling). It changes no market rule, no record
kind, no API route and no pilot file. Lines are read at fbx-exchange `5b4d9e6d` (main) and
fbx-custody `7febc6b` (main).

## Why

The owner has never made a deposit and a withdrawal himself. The pilot cannot show it yet: it runs
journal format 1, with no custody terms. This plan builds a staging stack that he can bring up
shortly before a session and wipe after it. It runs on DL380 server 1 (192.168.68.131), which we
own, and he reaches it through an SSH tunnel. It needs no DNS, no AWS and no pilot wipe. On the
Funds screen he asks for a BTC testnet4 deposit address, deposits, watches the confirmations, sees
the balance, withdraws, and sees the txid.

This plan is slice 1: the Compose overlay, the up and wipe scripts, and their checks. Later slices
cover house funding on testnet4, the bring-up on server 1, and the owner's runbook.

## 1. What exists, and what was measured

| # | Fact | Command | Answer |
|---|---|---|---|
| 1 | The local stack | `deploy/compose.yaml`, `deploy/compose.identity.yaml` | Postgres, MinIO, chrony, exchange, front, Kratos and mailpit; page on `127.0.0.1:${FBX_PORT-8080}` |
| 2 | The page check's funds overlay | `docker compose -f deploy/compose.yaml -f deploy/compose.identity.yaml -f check/page_e2e.funds.compose.yaml config -q` | `service "page-test" has neither an image nor a build context`: it cannot be merged without `check/page_e2e.compose.yaml`, so the staging overlay repeats its exchange part (terms and listeners) and drops the fake custody driver |
| 3 | The terms file | `deploy/aws/launch-terms.sh` | writes `$FBX_PILOT_CONFIG/pilot-launch-terms.json` (0600) from two Ed25519 operator keys; one rail, `BTC/bitcoin-testnet4`, minimum 10000 sats |
| 4 | The node URL rule | fbx-custody `crates/fbx-custody-service/src/lib.rs` `Settings::from_env` | `FBX_BITCOIN_RPC_URL` must be `http` on `127.0.0.1`, `[::1]` or `localhost`: the custody container shares the node container's network namespace |
| 5 | The test mode | fbx-custody `crates/fbx-custody-node/src/lib.rs` `BitcoinNode::open` | without `FBX_BITCOIN_PILOT` it loads `FBX_BITCOIN_WALLET` or creates it, unencrypted; it refuses a node without `-blockfilterindex`, and a wallet born below the node's prune height |
| 6 | The launch hash | fbx-custody `Settings::check_journal`; `deploy/pilot-cert/rollout.sh` `w6` | the service refuses a journal whose `launch` is not `FBX_CUSTODY_JOURNAL`; the pilot reads it from `GET /internal/v1/journal` with the custody leaf |
| 7 | The custody pin | fbx-custody `grep commit= check/exchange.sh` on main | `1e431f8c` (the scoping note said `29649ea4`); the pilot runs `6795c492` (`deploy/aws/pilot-release`); 81 commits apart (`git log --oneline 1e431f8c..6795c492 \| wc -l`), `internal.rs` among them |
| 8 | The pilot node's settings | `deploy/pilot-cert/ansible/cert.json` | prune 30000 MiB, dbcache 300, maxmempool 50, RPC 48332, fee cap 5000, watch 144 blocks |
| 9 | Bitcoin Core | fbx-custody `check/bitcoind.sh` | 30.2, `bitcoin-30.2-x86_64-linux-gnu.tar.gz`, SHA-256 `6aa7bb4f...72f75d8` |
| 10 | `/v1/rails` | `crates/fbx-api/src/http.rs` `rails` | needs a key with the `read` scope; `fbx-exchange key create --account new --scope read` makes one |
| 11 | Plan id | `git ls-tree origin/plan/bounded-snapshot specs/` | `001zz` is taken by PR #386, so this plan is `001zza` |

## 2. Build or buy

- **Compose, reused.** The local stack already runs every exchange part. The overlay adds two
  services to it. There is no new orchestrator.
- **Bitcoin Core image.** A web search (2026-12-12, "Bitcoin Core official Docker image") found
  no image that the Bitcoin Core project itself publishes. `bitcoin/bitcoin` on Docker Hub is
  built from a contributor's repository (`willcl-ark/bitcoin-core-docker`), and the rest are
  third-party. The overlay builds its own image from the release tarball. It uses the SHA-256 pin
  that fbx-custody CI already uses (fact 9), on the pinned Debian base of `deploy/minio`.
- **Why not a second AWS host.** A host costs money each month (plan 1zb fact 10), and it needs
  DNS, certificates and AWS writes. It would also share an account with the pilot. Server 1 is
  ours, idle between rehearsals, and reached by an SSH tunnel. A wipe there touches nothing of
  the pilot's.

## 3. The design

`deploy/staging/compose.staging.yaml` goes on top of `compose.yaml` and `compose.identity.yaml`:

- **exchange**: `FBX_LAUNCH_TERMS`, the custody and operator listeners (page check pattern), and
  the TLS files from the stack's state folder. Ports 9443 and 9444 are published on `127.0.0.1`
  only. `FBX_SEAL_INTERVAL_MS` is 500, as on the pilot.
- **bitcoind**: our image; testnet4, `prune=30000`, `blockfilterindex=1`, RPC on 127.0.0.1 alone.
  The cookie goes on a tmpfs volume shared with custody. Chain data goes on the external volume
  `${FBX_STAGING_CHAIN_VOLUME}`, which `up.sh` creates and a wipe keeps.
- **custody**: the real `fbx-custody-service` image in test mode, in the bitcoind container's
  network namespace (fact 4). It reaches the exchange at `https://exchange:9443`. Its wallet is
  named after the launch hash, so each journal starts with a fresh wallet born after the prune
  height (fact 5).

`deploy/staging/compose.staging-regtest.yaml` is the CI variant. It runs bitcoind on regtest with
no pruning, and the custody rail is `BTC/bitcoin-regtest`.

`deploy/staging/up.sh [testnet4|regtest]` and `deploy/staging/wipe.sh [testnet4|regtest]`:

- The Compose project is `fbx-staging`, or `fbx-staging-<suffix>` from `COMPOSE_PROJECT_NAME`.
  Any other name is refused before any Docker call, so the scripts cannot reach the pilot or
  cert stacks (`fbx`). They pass `-p` and every `-f` themselves.
- Every tool is checked first. A missing tool stops the script with exit 1.
- State lives in `${FBX_STAGING_ROOT:-$HOME/.local/state}/<project>`. It holds the secrets
  (`deploy/make-secrets.sh`), throwaway operator keys, the terms (`deploy/aws/launch-terms.sh`;
  the regtest variant swaps the rail), the throwaway TLS files, and `launch`.
- `up`: make what is missing, then start the stack without custody. Read the launch hash from
  `GET /internal/v1/journal` with the custody leaf (the custody reads the journal from its first
  record). Keep it, or refuse if it differs from the kept one. Then start custody.
- `wipe`: `down -v` (journal, identities, mail), then remove the state folder. The chain volume
  is kept.

**Review round 1 (Codex terra, 2026-12-12, all six accepted).**

- **Ownership.** Two fixed projects: `fbx-staging` (testnet4, the owner's) and
  `fbx-staging-check` (regtest, the check's); the chain picks the project, and any other
  `COMPOSE_PROJECT_NAME` is refused. `up.sh` stamps a marker volume `<project>-marker` with the
  labels `fbx.staging.owner`, `fbx.staging.chain` and `fbx.staging.launched` (Unix seconds) when
  it makes the project, and refuses a project that has containers, volumes or state but no
  marker. `wipe.sh` and `stop.sh` refuse before any Compose or removing call when the marker is
  missing or names another project or chain.
- **Wallets.** The chain volume keeps every wallet the stack made: the custody wallets (one a
  journal, unencrypted test wallets) and the funder. Before it removes anything, `wipe.sh`
  reports each wallet's balance and refuses a non-zero one unless it is given
  `--sweep <address>` (it sends everything there with `sendall` and prints each txid) or
  `--abandon`. The node runs with `walletbroadcast=0` (issue 618), so `wipe.sh` hands each sweep to
  it. A rerun first hands over every unconfirmed payment of each wallet again, and refuses while the
  node does not take one: Core counts its coins as spent although it never left.
- **The limit, enforced.** `journal_limit_hours` in `deploy/staging/lib.sh` is the one value.
  `up.sh` prints the deadline (launch plus the limit), refuses a journal past it, and arms a
  transient user timer (`systemd-run --user`) that runs `stop.sh` at the deadline; it fails if
  the user manager is not there. Server 1's user `rahul` lingers (`loginctl show-user rahul -p
  Linger`: `Linger=yes`, 2026-12-12), so the timer outlives a logout. `stop.sh` stops every
  service and writes why; `up.sh` then refuses with that reason until a wipe.
- **The RPC cookie** lives on a tmpfs volume, mode 0700, owned by the state's owner; the checks
  read both the model and the running mount.

**The 24 h limit.** A journal with custody terms (format 2) must not run longer than about 24 h.
The records snapshot of a format-2 journal uses encoding 4, which takes too long past about
200,000 batches (issue #384, plan 1zz). At 500 ms a seal, that is 172,800 batches a day. So the
stack comes up shortly before a session and is wiped after it. The runbook (a later slice) says
so.

## 4. Acceptance examples

| Id | Given / when | Then | Check |
|---|---|---|---|
| A1 | fbx-custody's `check/exchange.sh` pins `6795c492`; `check/image_run.sh` on regtest | `PASS: the image ... holds the lease and passes`. A real incompatibility stops the slice and is reported | custody `check/image_run.sh` (server 1) |
| B1 | the four files merged for testnet4 | bitcoind runs testnet4 with `prune=30000`, `blockfilterindex=1`, RPC bound to 127.0.0.1; chain on the external volume; custody in bitcoind's namespace with `FBX_CUSTODY_RAILS=BTC/bitcoin-testnet4`, the RPC on 127.0.0.1:48332 and no `FBX_BITCOIN_PILOT`; exchange with the terms and both listeners, 9443/9444 published on 127.0.0.1 alone, seal 500 ms; no service publishes on any other address; project `fbx-staging` | `check/staging_compose.py` |
| B2 | the regtest variant merged | the same, with `-regtest`, no prune, rail `BTC/bitcoin-regtest`, RPC 18443 | `check/staging_compose.py` |
| B3 | the regtest variant brought up by `up.sh regtest` with the real custody image | `/v1/rails` with a read key lists exactly the terms' rails and minimums, and custody prints `lease held` | `check/staging_stack.py` |
| C1 | `COMPOSE_PROJECT_NAME` is `fbx`, `fbx-pilot`, `fbx-cert` or `staging` | `up.sh` and `wipe.sh` exit 2 with `refused`, and Docker is never called | `check/staging_up_selftest.sh` |
| C2 | a required tool (`openssl`, `docker`, `python3`, `curl`) is not on PATH | exit 1, naming it | `check/staging_up_selftest.sh` |
| C3 | `up` run twice | the second run exits 0 with the same launch hash, terms, operator keys and TLS files | `check/staging_stack.py` |
| C4 | `wipe` | the journal and identity volumes and the state folder are gone; the chain volume is still there; a new `up` gives a new launch hash | `check/staging_stack.py` |

## 5. Checks and CI

- `check/staging_compose.py` and `check/staging_up_selftest.sh` start nothing. They run in the
  `deploy-cert` job, selected by `deploy/staging` and their own paths in `check/ci_classes.toml`.
- `check/staging_stack.py` needs an fbx-custody checkout (`FBX_CUSTODY_SRC`), and stops with
  exit 1 without one. The exchange's CI has no read access to the private fbx-custody repository.
  So it runs on server 1 through `agent-work.sh run-ci`. It is a server-run check and is not
  in PR CI: no CI step names it, so a green PR says nothing about it. Its evidence is the
  server run's log, cited in the PR. (Ruling 2026-12-12: no deploy key for now.)

## 6. Not in this slice

- House funding on testnet4 (testnet4-wallet.sh's funder), the house address posting through the
  operator listener, the bring-up on server 1 and its first sync, the owner's runbook, and a page
  check against the real custody service.

## 7. Rulings (2026-12-12)

1. The fbx-custody test harness sets `FBX_RETENTION_DAYS` when it starts the exchange, in its
   own custody branch; the custody pin then moves to the exchange the staging stack builds.
2. No fbx-custody deploy key in fbx-exchange CI for now: `check/staging_stack.py` stays a
   server-run check (section 5).

## 8. Slice 2: the custody pin, the house, and the page round trip

- **A1 (fbx-custody).** The test exchange in fbx-custody's harness starts with
  `FBX_RETENTION_DAYS` and `FBX_ARCHIVE_EXPIRY_DAYS` (fbx-exchange `serve` needs both since #226,
  #233 and plan 1j); then the pin moves to `7234f3d9`, main after #328, which is what the staging
  stack builds. Acceptance: `check/image_run.sh` green on regtest at that pin; red at the pin
  without the harness fix.
- **The house (`deploy/staging/house.sh`).** It takes the custody wallet's one `house` label
  (or makes it, as `testnet4-wallet.sh` does), posts it once through the operator listener
  (`POST /operator/v1/house_address`; a repeat answers `first: false`), and reads the house
  balance from the journal: the House ledger's newest `balance` record after `house_funded`
  (measured on regtest 2026-12-12: an 80,000 sat send became `house_funded` and a balance of
  80,000 about 20 s after 6 blocks). Below two withdrawal fees (2 × `FBX_BITCOIN_FEE_CAP`,
  10,000 sat) it funds the house from an unencrypted funder wallet `fbx-staging-funder`
  (regtest: mined; testnet4: filled from a faucet by hand) and refuses to go on (exit 2) while
  the house holds less.
- **The page round trip (`check/staging_page.py`, server-run).** A real browser signs up,
  verifies its email, enrols TOTP and opens Funds, which must show a real deposit address. The
  same signed-in session then deposits through the API, counts the pending confirmations to
  `FINAL` (read from fbx-custody's `pass.rs`), sees the credit and the balance, withdraws at AAL2,
  and sees the txid, one confirmation and the completion; the host checks that the house pays
  exactly the journaled network fee, equal to the fee on chain and within the cap.

| Id | Given / when | Then | Check |
|---|---|---|---|
| H1 | house funded with 5,000 sat | exit 2, "less than two withdrawal fees (10000 sats"; journal: `house_funded` 5,000, house 5,000 | `check/staging_house.py` |
| H2 | `house.sh` | exit 0; one house label = the journaled house = `rail_state`'s; house 85,000 | same |
| H3 | `house.sh` again | exit 0; no new `house_address` or `house_funded` | same |
| P1-P5 | the page round trip above | each step `PASS`, the house down by exactly the network fee | `check/staging_page.py` |

**Found on the real path (regtest, server 1, `9b511baa`, 2026-12-12).**

1. **The page knows only testnet4 and mainnet** (product, not patched here): `deploy/front/site/app.js:96`
   names one test rail, `:115` picks `bitcoin-testnet4`, `:147` refuses any other test address. With
   the rail `BTC/bitcoin-regtest` the Funds view says "Deposits and withdrawals are not open on this
   exchange. BTC on bitcoin-regtest is not supported on this page." fbx-custody refuses a rail whose
   network is not its node's chain (`fbx-custody-node/src/lib.rs:67`, `pass.rs:821`), so no page
   round trip can run on regtest. Everything behind the page passed through the same browser
   session: pending 1 to 5 confirmations, credited after 6, a withdrawal at AAL2 sent, confirmed
   and completed with its txid, and the house down by exactly the network fee, equal to the fee on
   chain.
2. **A second house address is journaled but not shown** (low): on a test journal
   `POST /operator/v1/house_address` with another address answers `first: true` and journals it
   (`crates/fbx-server/src/book.rs:735-763`; `ledgers.rs:4877`, `:4890` keep several per rail), but
   `GET rail_state` keeps showing the first (`internal_protocol.rs:1779`). `house.sh` never posts a
   second one.

## 9. Slice 3: the testnet4 dry run and the owner's runbook

- **Node sync.** The testnet4 node syncs on the chain volume before `up.sh`, so the 24 h journal
  limit does not start during the sync: a plain container of the stack's own bitcoind image on
  `fbx-staging-testnet4-chain`, stopped before `up.sh testnet4`.
- **Coins.** The funder `fbx-staging-funder` lives on the chain volume and outlives a wipe. Public
  faucets were tried without sign-ups (2026-12-12): coinfaucet.eu asks for an hCaptcha, the
  anyone.eu.org faucet is closed, faucet.testnet4.dev fails TLS verification, and the mempool.space
  faucet is an app behind an account. So the owner sends the coins. `testnet4-wallet.sh funder`
  (plan 1zb) was never built, and the AWS custody hosts are not reached from here.
- **The journey (`check/staging_testnet4_journey.py`, server-run, never in PR CI).** It runs against
  the running `fbx-staging` stack and changes nothing in it but the one account it signs up and that
  account's own deposit and withdrawal. A real browser signs up, verifies its email, enrols TOTP and
  opens Funds, which must show a testnet4 address and its QR code. The funder sends a deposit; the
  page's own row must count rising confirmations below `FINAL` and then say it is credited, with the
  balance. The page's own form withdraws at least the minimum to a fresh funder address; its row
  must show the txid, count confirmations and say it is completed. The house must pay exactly the
  journaled network fee. Each screen is saved as evidence with both txids. If the house is not
  funded, the journey still checks the screens up to the address and fails.
- **The held arrival and the absent faucet (`check/staging_page.py`, server-run).** A real deposit
  over the launch terms' BTC net cap is driven through the funder and mined. The signed-in
  `/v1/deposits` row and the page's Funds history must show the same txid, amount, `over_limit`
  reason and unchanged available balance, before and after a reload, with the words for what the
  owner should do; another account must not see it. On the same custody journal the page must show
  no Claim faucet: its faucet pays USDT from a house the stack does not have.

| Id | Given / when | Then | Check |
|---|---|---|---|
| T1 | the page's words for deposits and withdrawals | read as counts, credits, txids and end states | `check/staging_testnet4_selftest.py` |
| T2-T7 | the journey above on testnet4 | each step `PASS`, screenshots and txids in the evidence folder | `check/staging_testnet4_journey.py` (server 1) |

**Found on the real path (testnet4, server 1, 2026-12-12).**

1. **The testnet4 exchange never launched** (tooling, fixed here). chrony on server 1 reaches
   pool.ntp.org with a 15 ms root delay (`chronyc -h 127.0.0.1 -p 3230 tracking` in the chrony
   container). The exchange's error bound is the offset plus the root dispersion plus half the
   root delay (`crates/fbx-api/src/chrony.rs:129-140`), about 8 ms, above `CLOCK_BOUND` of 1 ms
   (`crates/fbx-budget/src/lib.rs:28`, `crates/fbx-api/src/clock.rs:21-24`). So it logged
   `launch_waits_for_trusted_clock` forever. Both staging chains now read
   `check/fixtures/trusted-chronyc`, as every stack off AWS does (the page checks, the smoke, the
   upgrade rehearsal). The staging journal's clock bound is therefore not measured.
2. **fbx-custody does not act on a withdrawal's state** (product, medium, for mainnet). It keeps the
   exchange's `state` as an opaque string (fbx-custody `crates/fbx-custody-service/src/lib.rs:1053`,
   `:1092`) and never branches on it, so `ambiguous` parses but has no handling. The exchange makes
   it only in a mainnet journal (`crates/fbx-server/src/book.rs:1683`), so testnet4 cannot meet it.
3. **Claim faucet on a custody journal** (product, low, not clicked). The Funds view shows "Claim
   faucet" on the testnet4 journal. With terms the faucet pays from the houses (plan 1zb fact 42),
   and the staging stack has no USDT house.
4. **Sync.** From an empty volume to the tip (166,025 blocks) in about 30 minutes, 20:40:39Z to
   21:10:48Z; 13.7 GB of blocks, 14.84 GB on the volume, under the 30,000 MiB prune.
5. **The journey on testnet4 (run 2, 2026-12-12).** Deposit `78ddb718…0c63`: the page counted 0,
   then 4, then "Credited ... in block 166055" (about 6 minutes in a burst of blocks). Withdrawal
   129266 from the page's own form: txid `924dbb02…e856` shown, 0 to 5 confirmations, completed in
   block 166066 (about 88 minutes). The house paid exactly the journaled 552 sats (80,000 to
   79,448), the fee on chain. The owner's funding took 4.6 hours to its first confirmation.
6. **A stale withdrawal note** (product, low). "Withdrawal requested (number 129266)." stays above
   the form after the withdrawal completed (`deploy/front/site/app.js:2361` sets it, `:2345` shows it).
7. **Tooling found on the way, fixed here**: house.sh died of SIGPIPE under `pipefail` on a
   125,349-line journal; the journey's count began at 1 (the page shows 0 while in the mempool); the
   on-chain fee was read as a float.

## 10. Kratos with `--dev` on the public origin (2026-12-12)

`deploy/compose.identity.yaml` keeps `--dev` because the test mailbox must show the sign-up and
verification codes: without it Kratos writes them only to its log, and the page check and the
journey read them from `mailpit`. Measured on the live stack with the pinned Kratos (v26.2.0) on
2026-12-12: the CSRF cookie is `HttpOnly; Secure; SameSite=Lax`; a `return_to` outside
`allowed_return_urls` answers `400 self_service_flow_return_to_forbidden`; and a POST without the
CSRF token answers `403 security_csrf_violation`. `check/staging_stack.py` asserts all three in its
origin case (case 12), so a `--dev` relaxation that stops holding a public origin fails the check.


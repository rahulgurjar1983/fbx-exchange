# Plan 1zb: the testnet4 node and the custody service on the pilot

Status: plan, draft 1, 2026-11-24. Gap map items 4 and 6
(`/home/oem/claude/fbx-next/pilot-gap-2026-11-23.md`, section 2), and the end-to-end smoke of a
deposit and a withdrawal on the deployed pilot. It changes no market rule, no record kind and no
API route. Lines cited in fbx-exchange were read at `b4330885` (main); fbx-custody lines at
`f564434` (branch `feat/3a3-s3-withdrawals`, worktree `/home/oem/claude/fbx-custody-svc3`) unless
marked `main` (`0b77ed6`). Spike output is saved, timestamped and sanitized (no secrets, no email
addresses, the operator's address replaced) in
`/home/oem/claude/fbx-next/design-review-2026-11-18/plan1zb-spikes/` (called `spikes/` below).
Only read-only AWS calls were made.

## Why

The first pilot is testnet only: BTC testnet4, two invited testers, no real money. Plan 1x builds
the exchange host. Nothing yet runs a testnet4 node or the custody service in AWS, so no tester can
deposit or withdraw. This plan adds both to the existing custody instance and joins it to the
exchange's custody listener over mutual TLS, without touching the mainnet node.

## 1. What was measured (spikes)

Kind: **live** is a reading of AWS or of a running tool on 2026-11-23 UTC; **config** is a line in
a checkout; **inference** is drawn from the other two.

| # | Question | Kind | Evidence | Answer |
|---|---|---|---|---|
| 1 | Where are the two instances? | live | `spikes/01-instances-network.txt` | `fbx-pilot-custody` `i-011bee10bcf21df2a`, `m7i.large`, `us-east-1a`, VPC `vpc-04009861869db1b8c` (`10.81.0.0/16`), private subnet, `10.81.1.158`, no public address. `fbx-pilot-exchange` `i-0b91afa53bb1e7aa7`, `t3.small`, `us-east-1d`, the **default VPC** `vpc-01f81693281918aa1` (`172.31.0.0/16`), `172.31.33.120`, public `52.86.209.197` |
| 2 | Can they reach each other today? | live | same file | No: two VPCs, no peering connection, and neither route table has a route to the other. Inference: 1p section 4 put both in `10.81.0.0/16`; plan 1x's host is in the default VPC, so a path must be added |
| 3 | Security groups | live | `spikes/02-sg-volumes-ecr-ssm.txt` | custody `sg-0ea24d29a70adb1f7`: no ingress, all egress. exchange `sg-0907e29bfc5fb2cbf`: tcp 80, 443 from anywhere, 22 from the operator's `/32` |
| 4 | Volumes | live | same file | custody root 20 GiB; `fbx-pilot-node` 300 GiB gp3 at `/dev/sdf`; exchange root 20 GiB |
| 5 | ECR, SSM, KMS | live | same file | four repositories, `IMMUTABLE`, 0 images each, no `fbx-custody`; no SSM parameters; no customer KMS keys |
| 6 | The custody instance's OS and agent | live | same file | AMI `ubuntu-noble-24.04-amd64-server-20261108`; SSM agent `3.3.4793.0`, `Online` |
| 7 | Load on the custody instance | live | `spikes/03-custody-load-and-node.txt` | CPU daily average 1.25-1.52% since 11-20 (after the mainnet sync), daily maximum 9.8-15.0%. Memory is not measured anywhere (the CloudWatch agent sends only disk) |
| 8 | The mainnet node | live | same file | 18:00Z line: `chain` `main`, `blocks` = `headers` = 977245, `pruned` true, `pruneheight` 890129. Node volume 57.7% used (alarm at 70%) |
| 9 | Budgets | live | same file | `fbx-pilot-monthly` US$150, actual US$75.83 month to date at 11-23 18:04Z; records budget US$60, actual US$0.00 |
| 10 | Prices | live | `spikes/04-pricing.txt` | gp3 US$0.08/GB-month; `t3.small` US$0.0208/h; `t4g.small` US$0.0168/h; ECR US$0.10/GB-month; inter-AZ US$0.010/GB; NAT US$0.045/GB processed. The price list has no hourly VPC peering charge |
| 11 | testnet4 chain size and ports | config (v30.2 source) and live | `spikes/05-testnet4-chain.txt` | `m_assumed_blockchain_size = 22`, `m_assumed_chain_state_size = 2` (GB); P2P 48333, RPC 48332 (mainnet RPC 8332, so no clash); tip height 162995 on mempool.space |
| 12 | Core 30.2 on testnet4: config sections, cookie mode, wallet | live (local 30.2, no network) | `spikes/06a-…`, `spikes/06-bitcoind-testnet4-local.txt` | `connect` outside `[testnet4]` stops the start with exit 1; inside it, it starts. `rpccookieperms=group` under umask 077 makes the cookie `640`. `prune=30000` gives `pruned` true, target 31457280000 bytes; `blockfilterindex` synced. `createwallet` with a passphrase gives a `sqlite` descriptor wallet, `unlocked_until` 0; `getnewaddress house bech32` works while locked (`tb1q`, 42 characters); RSS 55 MiB idle |
| 13 | The passphrase off the command line | live (local 30.2) | `spikes/08-bitcoin-cli-stdin-passphrase.txt` | `bitcoin-cli -named -stdin createwallet …` reads `passphrase=` from stdin: encrypted, locked. `-stdinwalletpassphrase walletpassphrase 5` opens it; a wrong one gives `-14` |
| 14 | OpenSSL as the CA | live (OpenSSL 3.6.2, throwaway keys) | `spikes/07-openssl-ca-mtls.txt`, `spikes/07b-…` | three P-256 CAs and leaves with `serverAuth`/`clientAuth`; `openssl verify -x509_strict` OK; IP SANs work, a wrong IP gives `64 (IP address mismatch)`; TLS 1.3 mutual handshake OK with the custody leaf; no client certificate gives alert 116; a leaf of another CA gives `unknown ca` (alert 48); the SPKI SHA-256 is 64 hex digits |
| 15 | What the exchange's internal listeners demand | config | `crates/fbx-api/src/internal_tls.rs:13-18`, `:55-128`, `:150-171`; `main.rs:163-166`, `:373-420` | `FBX_<ROLE>_LISTEN`, `_CA`, `_LEAF_KEYS` set together; CA, cert and key files **owner-only** (any group or other bit refused); `FBX_LISTEN` loopback; listener addresses distinct; two roles' CAs must not share a key; a client sending an intermediate is refused; the leaf's SPKI SHA-256 must be listed |
| 16 | The exchange's network namespace on the host | config | `deploy/aws/compose.cert.yaml:14-31` | the exchange runs in `net`'s namespace (`network_mode: "service:net"`); `net` publishes 80 and 443. A listener port is published through `net` |
| 17 | What the custody binary does with its node today | config | fbx-custody `crates/fbx-custody-service/src/main.rs:93-115` | it calls `BitcoinNode::connect`, the test-journal mode that makes its own wallet; `connect_pilot` (`crates/fbx-custody-node/src/lib.rs:520`) is not reachable from the binary. Inference: an operator-made encrypted wallet is refused by the binary today (README "The node backend": the test mode refuses an encrypted wallet) |
| 18 | Which credential may withdraw | config | `crates/fbx-api/src/http.rs:5672-5681` (`Scope::Withdraw`), `:2346-2360` (`/v1/keys`), `:6127-6145` | a withdrawal needs a key with `withdraw` true, made through the page's `/v1/keys` (a session), with IP ranges; `fbx-exchange key create` makes only `trade` or `read` (`main.rs:86-92`) |

## 2. Build or buy

Searched 2026-11-24: "bitcoin testnet4 blockchain size GB 2026", "AWS Private CA pricing per month
general-purpose short-lived certificate mode", "step-ca vs cfssl vs openssl offline CA mutual TLS
small deployment", "AWS VPC peering pricing data transfer same availability zone free cross-AZ",
"bitcoin core docker image testnet4 official bitcoin/bitcoin docker hub".

| Need | Existing tool or standard | Choice | Why |
|---|---|---|---|
| A testnet4 node | Community Docker images (`mocacinno/btc_testnet4`, archived, a year old; `ruimarinho/bitcoin-core`, `dobtc/bitcoin`); the official image's testnet4 tag not found; the 9b install (`deploy/pilot/bitcoin_install.py`, 3 of 8 pinned builders) | **the 9b install, the same 30.2 binary as mainnet** | already verified on this host; no second supply chain; one binary for both chains (fact 12) |
| Second node: where | a second bitcoind on the custody instance; a small second instance | **same instance, own volume** | section 3 |
| CA for mutual TLS | AWS Private CA (US$400 a CA a month general-purpose; US$50 short-lived, certificates at most 7 days, [pricing](https://aws.amazon.com/private-ca/pricing/)); `step-ca` (a CA server, its root offline); `cfssl` (a toolkit and an HTTP server); OpenSSL (1p section 2's pick) | **OpenSSL, a pinned script, no CA server** | three CAs and three leaves a year need no server; Private CA would cost more than the whole node; OpenSSL already proved every property the exchange checks (fact 14) |
| Custody to exchange path | VPC peering (no hourly charge; same-AZ data free, cross-AZ at the in-region rate, [AWS](https://aws.amazon.com/about-aws/whats-new/2021/05/amazon-vpc-announces-pricing-change-for-vpc-peering)); PrivateLink (an hourly endpoint charge); custody to the public Elastic IP through the NAT gateway (a public port, NAT US$0.045/GB); moving the exchange host into `10.81.0.0/16` (a replacement) | **peering, one `/32` route each way** | no public port, no hourly charge; the move belongs to the mainnet cutover, which replaces the host anyway (plan 1x section 4) |
| Running the service | Docker with `amazon-ecr-credential-helper` (the pilot host's pattern, `deploy/aws/ansible/pilot-common.yml`); Podman with Quadlet; a bare binary | **Docker, image by digest, under a systemd unit** | matches the repo; ECR by digest as the brief asks; 1p section 4 names a host-network container |
| Wallet passphrase store | SSM SecureString with the AWS-managed key `aws/ssm` (standard tier, no charge); with a customer KMS key (1p's mainnet design, a key-month fee); a root-volume file | **SSM SecureString, `aws/ssm`** (owner question 3) | survives an instance replacement, costs nothing, never in Terraform state |
| Pages | CloudWatch agent to logs, metric filters, alarms to the existing SNS topic `fbx-pilot-node-alarms` (paging proved on 11-18) | **reuse it** | already the node's pager |

Hand-rolled: the plan check that a node-module plan only adds (section 6), the rollout journal
(plan 1x's pattern), and the smoke.

## 3. The testnet4 node

**Same instance, measured.** A second instance costs US$15.18 (`t3.small`, x86_64 for the pinned
`x86_64-linux-gnu` release, `deploy/pilot/ansible/pins.json:3`) plus its volume, a month (fact 10).
The custody instance idles at about 1.5% CPU (fact 7), and a testnet4 node needs a 22 GB chain
(fact 11). Same instance wins: US$4.80 against US$19.98 a month for the volume (section 7). Its
risk is the mainnet node beside it; section 4 fences it and check M.1 proves it each step.

| Part | Value | Reason |
|---|---|---|
| Binary | `/usr/local/bin/bitcoind` 30.2, as installed by `node.yml` | fact 12 |
| User | `bitcoin-testnet4`, system, no shell | never the `bitcoin` user |
| Volume | new `fbx-pilot-node-testnet4`, 60 GiB gp3, encrypted, `/dev/sdg`, `prevent_destroy` | not the mainnet volume (57.7% used, fact 8) |
| Mount | `/srv/bitcoin-testnet4`, `noatime,nodev,nosuid,noexec`, unit `srv-bitcoin\x2dtestnet4.mount` | as `srv-bitcoin.mount.j2` |
| Datadir | `/srv/bitcoin-testnet4`, 0750, group `bitcoin-testnet4` | the group reads only the cookie |
| Configuration | `chain=testnet4`, `server=1`, `prune=30000`, `blockfilterindex=1`, `dbcache=450`, `maxmempool=100`, `listen=0`, `disablewallet=0`, `rpccookieperms=group`, `rpccookiefile=/run/bitcoin-testnet4/rpc.cookie`; under `[testnet4]`: `rpcbind=127.0.0.1`, `rpcallowip=127.0.0.1` | fact 12; the cookie in a runtime directory so the service's read-only mount survives a node restart |
| Prune | 30,000 MiB (29.3 GiB) | above today's assumed chain (22 GB), so nothing is pruned yet, but the node runs pruned as mainnet does (3a-3 row 46) |
| Disk at its largest | blocks 29.3 + chain state 2 + filter index about 2.5 (mainnet's index is 8.5% of its blocks, fact 8) + wallet: about 34 GiB, 57% of 60 GiB | the mainnet ratio |
| Unit | `bitcoind-testnet4.service`: as `bitcoind.service` plus `RuntimeDirectory=bitcoin-testnet4`, `RuntimeDirectoryMode=0750`, `Nice=10`, `CPUWeight=20`, `IOWeight=20`, `MemoryMax=2G` | mainnet keeps the CPU, disk and memory first |
| Measure | `fbx-node-testnet4-measure.timer`, hourly: the same `node_measure.py` with `--datadir /srv/bitcoin-testnet4 --cli-arg -rpccookiefile=/run/bitcoin-testnet4/rpc.cookie --cli-arg -testnet4`, to `/var/log/fbx-node-testnet4/measure.jsonl` | reuse |
| Logs and metrics | log group `fbx-pilot-node-testnet4-measure` (its own, so mainnet's `Blocks` and `PruneHeight` filters never see a testnet4 line); namespace `fbx-pilot/node-testnet4`; disk `used_percent` for the new path in `fbx-pilot/node` | the existing node policy allows only that namespace (`node.tf:261-282`) |
| Synced | `check/bitcoin_synced.py --chain testnet4`: 1p section 7's rules with `chain` `testnet4`, the explorers' testnet4 routes, and at least 4 connections | 1p's check, the chain a setting |
| Wallet birth | recorded when the wallet is made; alarm when `pruneheight` reaches birth minus 4,320 | as mainnet |
| Snapshots | none | testnet data is rebuilt by a sync; the wallet's keys are in its backup (section 5) |

## 4. The mainnet fence

The mainnet node must not be touched or reconfigured. So:
- **A separate play.** `deploy/pilot/ansible/testnet4.yml` and `custody.yml`. Neither imports
  `node.yml`, writes a file `node.yml` writes, nor notifies `Restart bitcoind`. The CloudWatch
  agent gets a second file through `amazon-cloudwatch-agent-ctl -a append-config`
  (`fbx-node.json` unchanged). Its restart is the agent's, not the node's.
- **Groups.** `fbx-custody` joins `bitcoin-testnet4` and never `bitcoin`.
- **Terraform adds only.** Every apply on `deploy/pilot/terraform` (the module with the mainnet
  instance and its volume) passes `check/pilot_plan_adds_only.py <addresses>`, which fails unless
  every change is `create` on a listed address and every other address is `no-op`.
- **Check M.1** `mainnet_node_untouched`, run before and after every step that touches the
  custody instance or the node module. It records `bitcoind.service`'s `MainPID` and
  `ActiveEnterTimestampMonotonic`, and the SHA-256 of `/srv/bitcoin/bitcoin.conf`,
  `/etc/systemd/system/bitcoind.service`, `srv-bitcoin.mount` and the agent's `fbx-node.json`. It
  also records `getblockchaininfo` (`chain` `main`, `blocks` not falling) and whether
  `sudo -u fbx-custody test -r` can read the mainnet cookie (must not). A difference stops the
  rollout: `FAIL M.1: <field> changed`.

## 5. The custody service

**Dependencies, not built here.**
- fbx-custody slices 1 to 4 merged (3a-3 section 8). Main has only slice 5 and the URL fix.
- A pilot-flag setting in the binary, so that it connects with `connect_pilot` (fact 17). The
  setting is named by 3a-3, with `FBX_BITCOIN_PASSPHRASE_FILE` (3a-3 section 3, line 62).
- A `Dockerfile` in fbx-custody, on the base images fbx-exchange pins by digest
  (`Dockerfile:1`, `:10`).
- The certification journal launched with plan 1z section 5's file (rail `BTC/bitcoin-testnet4`,
  minimum 10,000), which is gap map item 9.

**Image.** `deploy/pilot/push-custody-image.sh <fbx-custody commit>` clones fbx-custody at that
commit into a fresh `mktemp -d` (no changes, as `push-images.sh` refuses), builds, and pushes
`fbx-custody:<commit>` to a new ECR repository `fbx-custody` (`IMMUTABLE`, scan on push). It
prints the digest, which is all the play takes. The custody role gets ECR pull on that repository
alone.

**Settings** (`/etc/fbx-custody/service.env`, root 0644, no secret):

| Setting | Value |
|---|---|
| `FBX_CUSTODY_JOURNAL` | the launch hash `GET journal` gives after the 1z launch |
| `FBX_CUSTODY_INTERNAL_URL` | `https://172.31.33.120:9443` (Terraform output of the exchange's private address) |
| `FBX_CUSTODY_CA` | `/etc/fbx-custody/tls/server-ca.pem`: the server CA alone |
| `FBX_CUSTODY_CERT`, `FBX_CUSTODY_KEY` | `/etc/fbx-custody/tls/client.pem`, `client.key` |
| `FBX_CUSTODY_RAILS` | `BTC/bitcoin-testnet4` |
| `FBX_BITCOIN_RPC_URL` | `http://127.0.0.1:48332` |
| `FBX_BITCOIN_RPC_COOKIE` | `/run/bitcoin-testnet4/rpc.cookie` |
| `FBX_BITCOIN_WALLET` | `fbx-pilot-testnet4` |
| `FBX_BITCOIN_PASSPHRASE_FILE` | `/run/fbx-custody/passphrase`, with 3a-3's pilot flag |
| `FBX_BITCOIN_FEE_CAP` | 5000 (owner question 5) |
| `FBX_CUSTODY_WATCH_BLOCKS` | 144 |

**The unit** `fbx-custody.service`: `After=` and `Requires=` `docker.service`,
`bitcoind-testnet4.service`; `User=root` only for `docker run`; `RuntimeDirectory=fbx-custody`
(0700, owner `fbx-custody`); `ExecStartPre=` reads the SSM parameter
`/fbx-pilot/cert/testnet4-wallet-passphrase` with the instance role into
`/run/fbx-custody/passphrase` (0400, `fbx-custody`), never to stdout. `ExecStart=docker run --rm
--name fbx-custody --network host --read-only --cap-drop ALL --security-opt no-new-privileges
--user <fbx-custody uid>:<gid> --group-add <bitcoin-testnet4 gid> --env-file
/etc/fbx-custody/service.env -v /etc/fbx-custody/tls:/etc/fbx-custody/tls:ro -v
/run/fbx-custody:/run/fbx-custody:ro -v /run/bitcoin-testnet4:/run/bitcoin-testnet4:ro
<registry>/fbx-custody@sha256:<digest>`. Standard output and error go to
`/var/log/fbx-custody/service.log` (`StandardOutput=append:`), which the agent ships to
`fbx-pilot-custody-service` (kept 30 days). `ExecStopPost=` removes the passphrase file.
`Restart=on-failure`, `RestartSec=30`. Host network keeps the node's RPC on loopback (3a-3
refuses any other host, `lib.rs:266-271`).

**Secrets and modes.**

| Secret | Made | Lives | Mode, owner | Read by |
|---|---|---|---|---|
| Wallet passphrase | `openssl rand -hex 32` on the build machine, piped to `aws ssm put-parameter --type SecureString --value file:///dev/stdin` (spike Z-2) | SSM `/fbx-pilot/cert/testnet4-wallet-passphrase`; at run time `/run/fbx-custody/passphrase` (tmpfs) | 0400 `fbx-custody` | the service; the wallet step (stdin, fact 13) |
| Custody client key | `openssl genpkey` P-256 **on the custody instance**; only the CSR leaves | `/etc/fbx-custody/tls/client.key` | 0400 `fbx-custody` | the service |
| Server key (`FBX_INTERNAL_KEY`) | on the exchange host; only the CSR leaves | `/opt/fbx/state/secrets/tls/internal.key` | 0400 `fbx` (owner-only, fact 15) | the exchange |
| Server cert, custody CA, operator CA (exchange side) | the build machine | `/opt/fbx/state/secrets/tls/` | 0400 `fbx` (the exchange refuses group bits even on a CA, fact 15) | the exchange |
| Server CA, client cert (custody side) | the build machine | `/etc/fbx-custody/tls/` | 0444 root | the service |
| CA keys (server, custody, operator) | `deploy/pilot/cert-ca.sh` on the build machine | `~/.config/fbx/pilot-cert-ca/` (0700), keys 0600 | owner | the script |
| Operator client key | the build machine | `~/.config/fbx/pilot-cert-operator.key` | 0600 | the operator's house address call |

These CAs are the certification phase's only. Mainnet uses the ceremony's offline CAs (1p
section 6 step 4), and a new host (plan 1x section 4). `cert-ca.sh` issues P-256 leaves for one
year with `CA:FALSE`, `digitalSignature`, and `serverAuth` (SAN `IP:172.31.33.120`,
`IP:127.0.0.1`) or `clientAuth`. It prints each leaf's SPKI SHA-256, the `FBX_*_LEAF_KEYS` form
(fact 14). It refuses to sign a CSR whose key is the same as another leaf's.

**Exchange side.** A new overlay, `deploy/aws/compose.pilot-custody.yaml`, comes after plan 1x's
six files. It adds `FBX_CUSTODY_LISTEN=0.0.0.0:9443`, `FBX_OPERATOR_LISTEN=0.0.0.0:9444`, both
CAs, both leaf-key lists, `FBX_INTERNAL_CERT`, `FBX_INTERNAL_KEY` and `FBX_LAUNCH_TERMS` to the
exchange. It adds the read-only `tls` mount. On `net` it publishes `${FBX_PRIVATE_IP}:9443:9443`
and `127.0.0.1:9444:9444`. Plan 1x's spike 10 showed that a later `environment: !override` drops
keys, so check K.1 asserts on the merged model.

**Network.** Peering `fbx-pilot-custody-exchange`, between `10.81.0.0/16` and the default VPC,
accepted by the same account. Route `172.31.33.120/32` goes in the private table
`rtb-097e80f7f46f4b9f1`, and `10.81.1.158/32` in the default VPC's main table
`rtb-0fae82fcf111c9f8b` (fact 1, spike 01). One new rule on the exchange group: tcp 9443 from
`10.81.1.158/32`. The custody group stays with no ingress.

| Port | On | From | Expected |
|---|---|---|---|
| 9443 | `172.31.33.120` | `10.81.1.158` with the custody leaf | TLS 1.3, 200 on `GET /internal/v1/journal` |
| 9443 | the public address | anywhere | no connection (no rule) |
| 9444 | host loopback only | the operator, through `ssh -L` (plan 1x's port 22 exception) with the operator leaf | accepted; refused with the custody leaf |
| 48332, 8332, 22, any | `10.81.1.158` | the exchange host | refused (no ingress) |

**The wallet** (operator step, never the service). `deploy/pilot/testnet4-wallet.sh` runs on the
custody instance as root over Session Manager, once the node is synced:
1. It stops if `listwalletdir` already names `fbx-pilot-testnet4`. A second wallet is a new house
   address, so a new journal.
2. It reads the passphrase from SSM and pipes it to `bitcoin-cli -named -stdin createwallet
   wallet_name=fbx-pilot-testnet4 descriptors=true load_on_startup=true` (fact 13).
3. It labels one address `house` (`getnewaddress house bech32`, which works while locked).
4. It records the birth height (`blocks`), the public descriptors and their checksums, and the
   house address in `deploy/pilot/evidence/testnet4-wallet.json` (public values only).
5. It makes one backup: `backupwallet` and `listdescriptors true`, encrypted with `age` to 1p's
   two recipients (owner question 7), copied off the instance by the operator.

The birth height becomes the Terraform variable `testnet4_wallet_birth_height` (prune alarm, W8).

**House address.** On a test journal `house_address` is unsigned, through the operator listener
(`internal.rs:164-169`, `:883-897`). The operator posts the wallet's `house` address through the
forwarded 9444 with the operator leaf. 3a-3 section 3 checks that the backend's `house()` equals
it. Spike Z-4 pins who posts it if 3a-3 moves this into the service.

**Start order.** chrony → `srv-bitcoin\x2dtestnet4.mount` → `bitcoind-testnet4` → Docker →
`fbx-custody`. The service waits for the exchange and its node by itself (3a-3 section 3). On the
exchange host, `fbx-pilot.service` is unchanged in shape; it gains the overlay.

**Health and pages** (each alarm to `fbx-pilot-node-alarms`, `treat_missing_data` breaching):

| Alarm | Fires when | Source |
|---|---|---|
| `fbx-pilot-testnet4-disk` | the new path at 70% or more | agent `used_percent` |
| `fbx-pilot-testnet4-measure-missing` | no measure line for 2 h | the testnet4 log filter `Blocks` |
| `fbx-pilot-testnet4-prune` | `pruneheight` at birth minus 4,320 (after W8) | filter `PruneHeight` |
| `fbx-pilot-custody-page` | any `page rail=` line in 5 min | filter `Pages` on the service log |
| `fbx-pilot-custody-health-missing` | no healthy line for 15 min | `fbx-custody-health.timer`, every 5 min: writes `{"healthy":1}` only when `fbx-custody` is active, its last lease line is `lease held`, and the testnet4 node has `blocks` = `headers` |

## 6. Slices

Each slice is two commits: the failing checks, then the code. "Red how" says how each check fails
without its code. Offline checks run in CI through `check/pilot_node.sh` (a throwaway Ubuntu 24.04
container with the real Bitcoin Core 30.2) or `check/pilot_deploy.sh`. One README Verify row per
check family.

**Slice 1: Terraform** (`terraform test` with mock providers, as `deploy/aws/terraform/pilot/tests/records.tftest.hcl`).

| # | Check | Red how |
|---|---|---|
| T.1 | `testnet4_volume_is_its_own_encrypted_kept_gp3` | no volume |
| T.2 | `peering_routes_only_the_two_hosts` (each route a `/32`, both tables) | no peering |
| T.3 | `exchange_accepts_9443_only_from_the_custody_address` | no rule |
| T.4 | `custody_role_pulls_only_fbx_custody_and_reads_only_its_passphrase` (plus a live `simulate-principal-policy` at W1: allowed on those two, denied on another repository and on `/fbx-pilot/hot/*`) | no grant |
| T.5 | `testnet4_metrics_and_alarms_never_read_the_mainnet_group` | no alarms |
| T.6 | `pilot_plan_adds_only_refuses_an_update_or_delete` (`check/pilot_plan_adds_only.py` on recorded plans: an update of `aws_instance.custody`, a replace of `aws_ebs_volume.node`, a create not listed) | no script |

**Slice 2: the testnet4 play** (in the container, the real 30.2, testnet4 with `connect=0` under
`[testnet4]`, fact 12).

| # | Check | Red how |
|---|---|---|
| N.1 | `testnet4_node_listens_only_on_loopback_48332` | no play |
| N.2 | `cookie_is_group_readable_in_run_and_nothing_else_is` (the cookie 0640; the wallet files and datadir have no other bits) | the cookie 0600 (no `rpccookieperms`) |
| N.3 | `fbx_custody_reads_the_testnet4_cookie_and_never_the_mainnet_one` | `fbx-custody` in `bitcoin` |
| N.4 | `testnet4_play_leaves_the_mainnet_node_alone` (M.1 inside the container, against a regtest stand-in run by `node.yml`'s unit and files) | the play notifies `Restart bitcoind` |
| N.5 | `testnet4_unit_holds_its_limits` (`systemctl show` gives `MemoryMax=2147483648`, `CPUWeight=20`, `IOWeight=20`, `Nice=10`) | no limits |
| N.6 | `a_second_run_changes_nothing` (`changed=0`) | not idempotent |

**Slice 3: CA and mutual TLS, with the real binaries** (`check/pilot_custody_tls.py`, in fbx-exchange CI
with `check/test_env.sh`).

| # | Check | Red how |
|---|---|---|
| C.1 | `openssl_leaves_reach_the_custody_listener` (`cert-ca.sh` CAs and leaves; the real exchange serves both listeners; the custody leaf gets 200 on `GET /internal/v1/journal`) | no script |
| C.2 | `each_leaf_is_refused_on_the_other_listener` | one CA for both |
| C.3 | `an_unlisted_leaf_of_the_right_ca_is_refused` | the SPKI digest not printed |
| C.4 | `a_group_readable_ca_or_key_stops_the_exchange` (exit names `must be an owner-only file`) | the play writes 0440 |
| C.5 | `the_custody_binary_trusts_only_the_server_ca` (the real fbx-custody image, `FBX_CUSTODY_CA` the custody CA: no `lease held`) | one CA for both |
| C.6 | `cert_ca_refuses_a_reused_key_and_prints_no_private_key` | no guard |

**Slice 4: compose overlay.**

| # | Check | Red how |
|---|---|---|
| K.1 | `custody_overlay_keeps_plan_1x_settings_and_adds_both_listeners` (merged model) | `!override` drops keys |
| K.2 | `net_publishes_9443_on_the_private_address_and_9444_on_loopback_only` | `0.0.0.0:9443` |
| K.3 | `the_unit_merges_the_seven_files_in_order` | six |

**Slice 5: the custody play and unit** (in the container with Docker, the real image, against the
local exchange test environment and a regtest node standing in for testnet4).

| # | Check | Red how |
|---|---|---|
| S5.1 | `the_unit_starts_the_image_by_digest_and_says_lease_held` | no unit |
| S5.2 | `passphrase_exists_only_while_the_service_runs` (`/run/fbx-custody/passphrase` 0400 while up; gone after stop) | no `ExecStopPost` |
| S5.3 | `no_secret_in_argv_environ_inspect_or_logs` (`check/pilot_secret_paths.py` extended: passphrase, client key; `/proc/*/cmdline`, `/proc/*/environ`, `docker inspect`, the service log, `journalctl`) | the passphrase as an env value |
| S5.4 | `the_wallet_script_refuses_a_second_wallet_and_writes_only_public_values` | no script |
| S5.5 | `health_line_only_when_active_held_and_synced` (three breaks: unit stopped, exchange gone, node behind) | no timer |

**Slice 6: the smoke** (`check/pilot_custody_smoke.py <origin>`, from the build machine), each with
a self-test against recorded answers and a break run once in slice 7 before testers. It uses
plan 1x's smoke identities (`a`, `b`) and a funder wallet `fbx-smoke-funder` on the testnet4 node
(not encrypted, never the custody wallet, filled from a public testnet4 faucet by the operator).
Times are bounds that fail, never retries.

| # | Check (pass line) | Break | Expected red line |
|---|---|---|---|
| E.1 | `house_address_is_shown_and_journaled` (`PASS E.1: house tb1q… journaled, one house label`) | a second `house` label | `FAIL E.1: 2 house addresses` |
| E.2 | `deposit_address_belongs_to_the_custody_wallet` (`a`'s `GET /v1/deposit-address`; `getaddressinfo` `ismine` true) | `FBX_BITCOIN_WALLET` another wallet | `FAIL E.2: address not in fbx-pilot-testnet4` |
| E.3 | `deposit_is_credited_at_6_confirmations_not_before` (20,000 sat from the funder; `GET /v1/deposits` pending and `GET /v1/balance` unchanged at 1-5 confirmations; credited once within 60 min of the 6th) | `fbx-custody` stopped | `FAIL E.3: not credited 60 min after 6 confirmations` |
| E.4 | `withdrawal_reaches_completed_paying_exactly` (`a` makes a withdraw key from its session with the build machine's `/32`; 12,000 sat to a funder address; `completed`; the transaction pays 12,000 there, the fee at most 5,000, change to the house) | fee cap 1 | `FAIL E.4: withdrawal not sent in 30 min` |
| E.5 | `exchange_restart_keeps_one_credit` (`systemctl restart fbx-pilot` at 2-4 confirmations of a second deposit; the service log shows `lease lost` then `lease held` within 120 s; one credit) | none needed: a double credit or no credit fails | `FAIL E.5: …` |
| E.6 | `custody_restart_keeps_one_broadcast` (`systemctl restart fbx-custody` after `prepared`; the old lease runs out, `lease standby`, then `lease held` within 60 s; one wallet send for the withdrawal id) | — | `FAIL E.6: 2 sends` |
| E.7 | `node_restart_pages_and_recovers` (`systemctl restart bitcoind-testnet4`; a `page … cause=node` line and the `fbx-pilot-custody-page` alarm; healthy again within 15 min) | — | `FAIL E.7: no page` |
| E.8 | `reconciliation_is_clean` (3a-3 slice 4's record shows no difference after E.5-E.7; and the wallet's total change since the run's start equals deposits minus withdrawals minus fees, from `getbalances` and `gettransaction`) | an extra funder send to the house not journaled as house funding | `FAIL E.8: wallet moved by N sat more than the journal` |
| E.9 | `network_bounds_match_the_plan` (the port table in section 5 from each source; `describe-security-groups` for both groups) | a temporary rule tcp 9443 from the operator's `/32`, then revoked | `FAIL E.9: unexpected rule tcp 9443` |
| E.10 | `mainnet_node_untouched` (M.1, before and after the whole run) | — | `FAIL M.1: …` |

**Slice 7: apply and run** (section 7, run by the main session after owner approval).

## 7. AWS writes, rollout and rollback

`deploy/pilot/custody-rollout.sh <rollout id> <step>` runs each step and appends a begin and an end
line, with its exit code, to `~/.config/fbx/pilot-custody-rollout-<id>.jsonl` (0600, no secrets).
Before a step it journals the state the step may change (absent or present, a digest, the unit
state). It follows plan 1x section 7: only a confirmed not-found means absent; any other AWS
failure fails the step. Rollback reads only that journal and undoes only what this rollout made.
Every step on the custody instance runs M.1 before and after.

| Step | Write | Gate before the next | Monthly cost | Rollback |
|---|---|---|---|---|
| W1 | `deploy/pilot/tf.sh plan`, then `apply`: the volume and attachment, the ECR repository, the custody role's two policies, the peering and two routes, two log groups, four filters, four alarms (prune waits for W8) | `check/pilot_plan_adds_only.py` passes on the saved plan; M.1 unchanged; `plan -detailed-exitcode` exit 0 after | volume US$4.80; CloudWatch about US$1.90 | R1 |
| W2 | `deploy/aws/pilot-tf.sh plan`, then `apply`: the 9443 rule | adds-only check; exit 0 after | US$0.00 | R2 |
| W3 | `aws ssm put-parameter` of the passphrase (journaled absent first) | `describe-parameters` names it, version 1, `SecureString` | US$0.00 | R3 |
| W4 | `push-custody-image.sh <commit>` | a digest from `describe-images` | about US$0.02 | R4 |
| W5 | `deploy/pilot/play-testnet4.sh <commit>` (Ansible over Session Manager) | N.1-N.6 on the instance; M.1 unchanged; then the sync: `bitcoin_synced.py --chain testnet4` passes | NAT about US$1.00 once (22 GB × US$0.045) | R5 |
| W6 | CA and leaves (build machine), then plan 1x's play with the custody overlay on the exchange host | C.1 from the custody instance with `curl --cert`; K.1-K.3 on the host | US$0.00 | R6 |
| W7 | `testnet4-wallet.sh` (operator) | the evidence file; `getwalletinfo` `descriptors` true, `unlocked_until` 0; one `house` label | US$0.00 | R7 |
| W8 | `tf.sh` apply of the prune alarm with the birth height | adds-only check | US$0.10 | R1 |
| W9 | `deploy/pilot/play-custody.sh <commit> <digest>`, then the house address call | `lease held` in the service log; `fbx-pilot-custody-health-missing` OK | US$0.00 | R8 |
| W10 | the smoke, twice, breaks once before testers | every E line `PASS`, exit 0 | testnet coins only | none |

**Rollback, in this order.** A step whose W step never began does nothing.

| Step | Undoes | Undo |
|---|---|---|
| R8 | W9 | stop and disable `fbx-custody`; remove its unit, env file, TLS directory and log; the wallet is left |
| R7 | W7 | **stop** with exit 1, `R7: wallet fbx-pilot-testnet4 exists; it may hold testers' coins; the owner decides`. The wallet is never deleted by a script |
| R6 | W6 | play without the overlay; remove `/opt/fbx/state/secrets/tls` only if the journal shows it absent before W6; the CA directory stays on the build machine |
| R5 | W5 | stop and disable `bitcoind-testnet4` and its timer; unmount; remove the units, the user and the agent's second file; **leave the volume's data** unless the journal shows the file system was made by this rollout and R7 found no wallet |
| R4 | W4 | `batch-delete-image` of that tag |
| R3 | W3 | `delete-parameter` only if the journal shows it absent before W3 and R7 found no wallet; else stop: deleting it would strand the wallet |
| R2 | W2 | remove the rule from code; plan must show one delete of that address and nothing else; apply |
| R1 | W1, W8 | remove the added resources from code except the volume (`prevent_destroy`; the owner decides); plan must show deletes of those addresses only, M.1 unchanged; apply |

**Cost added** (fact 10; CloudWatch rates from 1p section 18: US$0.10 an alarm, US$0.30 a metric,
US$0.50/GB of logs):

| Item | Per month |
|---|---|
| Volume, 60 GiB gp3 | 4.80 |
| 5 alarms, 5 metrics, logs under 0.1 GB | 2.05 |
| ECR, one image under 0.2 GB | 0.02 |
| Peering across AZs (`1a` to `1d`), at most 30 GB at US$0.01 each way (to measure, spike Z-3) | 0.60 |
| NAT: testnet4 peer traffic and image pulls, about 5 GB | 0.23 |
| SSM standard parameter, `aws/ssm` | 0.00 |
| **Total** | **about US$7.70**, plus about US$1.00 once for the sync |

The other option, a second `t3.small` with the same volume, is about US$22.03 a month. Against the
budget: plan 1x section 7 models US$165.89 a month before this plan, so US$173.59 with it. The
measured month to date is US$75.83 at 11-23 18:04Z (fact 9). Owner question 2.

## 8. Spikes at slice start (plan lines amended from their output)

1. **Z-1 memory** (before W5, then hourly through the sync): `free -m`, `/proc/pressure/memory`,
   the mainnet `bitcoind` RSS, through the play's read-only facts. Headroom: `MemAvailable` at
   least 2 GiB through the testnet4 sync and the service start, with no swap and no OOM kill. A
   breach stops `bitcoind-testnet4` first; the owner decides between lower `dbcache` and the second
   instance.
2. **Z-2 the passphrase write** reads `file:///dev/stdin` and appears in no shell history, CLI
   log or `ps` (needs W3), and the instance role reads it with `aws/ssm` and no KMS grant of its
   own.
3. **Z-3 peering traffic**: bytes to `172.31.33.120` over one hour of `lease held` (`nstat`
   counters on the custody instance); the cost line above is amended.
4. **Z-4 the house address**: who journals it on a test journal at the deploy commit of
   fbx-custody (the operator call or the service); E.1 follows.
5. **Z-5 the agent's second file**: `append-config` with a `metrics` section beside
   `fbx-node.json` keeps both disk metrics, and the agent restart does not restart `bitcoind`
   (M.1).
6. **Z-6 the withdraw key flow**: the exact `/v1/keys` and `/v1/keys/{id}/confirm` bodies for a
   session-made key with `withdraw` true and one IP range, on the deploy commit (fact 18).

## 9. Out of scope

Mainnet (its wallet, ceremony, offline CAs, verifier, signing gate); USDT and Ethereum rails;
real money; plan 1x's parts (Kratos, SES, Caddy, DNS, smoke identities, the phase marker); how
testers get USDT on a rails journal (plan 1za); the launch of the rails journal itself (gap map
item 9, plan 1z's file); the custody service's code (3a-3 slices 1-4, 6, 7); deposit and
withdrawal screens on the page; a management relay and the 1p operator path (the certification
phase uses plan 1x's SSH exception).

## 10. For the owner (each with a recommended default)

1. Run the testnet4 node on the existing custody instance, on its own 60 GiB volume, with
   systemd limits and check M.1, rather than a second instance? Default: yes (US$4.80 against
   about US$22 a month).
2. This plan adds about US$7.70 a month plus about US$1 once. With plan 1x the model is about
   US$173.59 against the US$150 budget. Raise `fbx-pilot-monthly` to US$180? Default: yes, and
   lower it again if the measured month stays under US$150.
3. Keep the testnet4 wallet passphrase in SSM SecureString with the free `aws/ssm` key, not a
   customer KMS key? Default: yes for testnet; mainnet keeps 1p's key.
4. Join the hosts by VPC peering now and move the exchange host into the pilot VPC only at the
   mainnet cutover? Default: yes.
5. Fee cap on testnet4 `FBX_BITCOIN_FEE_CAP=5000` sat? Default: yes.
6. Certification CAs made with OpenSSL on the build machine, separate from the ceremony's offline
   CAs? Default: yes.
7. Encrypt the testnet4 wallet backup to 1p's two `age` recipients? Your `age` keys do not exist
   yet (gap map owner item 13). Default: yes once they exist; until then, keep one backup encrypted
   to a build-machine `age` key, since the coins are testnet.
8. The rails journal replaces plan 1x's format-1 certification journal before testers are
   invited (plan 1x's wipe path)? Default: yes.

## 11. Done when

| # | Claim | Command | Outcome |
|---|---|---|---|
| 1 | Slices 1-6 hold offline | `check/pilot_node.sh`, `check/pilot_deploy.sh`, `python3 -I check/pilot_custody_tls.py` | every line `PASS`, exit 0, in CI |
| 2 | Each check fails without its own code | revert each slice's code commit and rerun | that slice's checks fail by name |
| 3 | The cloud matches the code | `AWS_PROFILE=fbx-pilot deploy/pilot/tf.sh plan -detailed-exitcode` and `deploy/aws/pilot-tf.sh plan -detailed-exitcode` | exit 0 each |
| 4 | The custody instance matches the code | `play-testnet4.sh` and `play-custody.sh` twice | second runs `changed=0` |
| 5 | The mainnet node was never touched | M.1 against the record from before W1 | `PASS M.1`; `bitcoind` `MainPID` unchanged |
| 6 | The testnet4 node is synced and pruned | `python3 -I check/bitcoin_synced.py --chain testnet4` on the instance | `PASS` |
| 7 | Custody holds the lease | the last lease line in `fbx-pilot-custody-service` | `lease held`; health alarm `OK` |
| 8 | A tester can deposit and withdraw, every run | `python3 -I check/pilot_custody_smoke.py https://pilot.fbatchex.com` twice | each run E.1-E.10 `PASS`, exit 0 |
| 9 | No secret leaked | `python3 -I check/pilot_secret_paths.py --host custody` and `--host exchange` | every line `PASS` |
| 10 | Nothing public beyond 80, 443 and the 22 exception | E.9 | `PASS` |
| 11 | Spend is as stated | `aws budgets describe-budgets` a month after W1, against the month before | the rise within US$7.70 plus the once charge |

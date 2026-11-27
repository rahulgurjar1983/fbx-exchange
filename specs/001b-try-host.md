# Spec 1b: a try host on AWS, and keys from the command line

Status: draft. Slice 1 of spec 1's certification environment (Done when, item 8). It lets a person
trade by hand on a server whose clock meets spec 1 Records 7, before the web page and the full
environment exist. It changes no market rule. Section 1 landed with fbx-exchange #38; sections 2 and 3 land with #39.

## Why

The server seals only while chrony's error is at most 1 ms (Records 7). A laptop on the public
NTP pool rarely gets there, so a local stack journals clock skips and refuses orders. On EC2,
chrony on the Amazon Time Sync Service endpoint does. And until spec 1 part 2's page exists there
is no way to get an API key outside the tests.

## 1. `fbx-exchange key`

`fbx-exchange key create --account new|<32 hex> --scope trade|read [--range <CIDR>]...` makes a key
in the key store and prints, on standard output, one JSON line:
`{"account":"<32 hex>","id":"<32 hex>","scope":"trade","secret":"<64 hex>"}`. The secret is shown
this once. `new` draws a random account id, and draws again while the id starts with `ff`,
the ledgers' prefix, which record format 2 refuses to open (spec 1c section 3). Without
`--range` the key's address list is empty, which the server reads as any address.

- It needs `FBX_KEYS_URL`, `FBX_MASTER_KEY_FILE` and `FBX_ENVIRONMENT`, read as the server reads
  them, and nothing else.
- In `production` it is refused, naming the environment, before it connects: production keys come
  from the page (spec 1 part 2), whose creation record is journaled first.
- Elsewhere the key is written `active` in one statement, so a failure leaves no row or an
  active key, never one stuck in `creating`.
- Records 1 lists "API key created" and "revoked", but record format 1 defers every identity
  event (record format 1, section 4), and spec 1 part 2's capture worker, which journals a key's
  creation before it is active, is not built. So a key made here has no record. That is allowed
  only where the faucet is (local and certification), whose assets are worthless; it is a gap
  in Records 1 that this slice does not close, and production stays shut to the command until
  the capture worker and the format that brings identity events exist.
- Outside production, a faucet claim from a key whose account is not open opens it first: the
  journal gets `account_opened`, then the faucet credit, so a key from this command can trade. A
  claim for an open account opens nothing (the engine answers the open `account_exists`, which
  writes no record, and the claim goes on). The claim is queued only once the open has an answer;
  if the service refuses the open (a records outage, or catching up after missed seals; a clock
  fault refuses only orders and modifies, Records 7), the claim is
  not queued and the client gets that refusal. Both wait under the one 6 s answer wait. In production an
  account opens at sign-up (spec 1 part 2), and there is no faucet.
- `fbx-exchange key revoke <32 hex>` revokes a key the same way, under the same rules.
- A bad account, scope, range or id is refused, naming it, and nothing is written.

Tests (`crates/fbx-api/tests/binary.rs`, and `a_refused_open_queues_no_claim` in
`crates/fbx-api/src/http.rs`, run by `--lib`): a key made by the command claims the faucet, which
opens its account once, and places an order; `--scope read` cannot place an order; a `--range` key is refused from
another address; `production` is refused before any connection (an unreachable `FBX_KEYS_URL`
still gets the production refusal); a bad argument is refused by name before any connection; a revoked key gets `nonce` (the server's answer for a key that is not active); the secret appears once, on standard output only.

## 2. The try host

One EC2 instance in `ap-southeast-2` runs the Compose stack in `deploy/` with
`FBX_ENVIRONMENT=certification` and `FBX_SEAL_INTERVAL_MS=60000` (rule 1: certification starts at
1 minute), at `https://cert.fbatchex.com`. The base `deploy/compose.yaml` stays as the local stack
and `check/docker_smoke.sh` uses it unchanged; the host adds `deploy/aws/compose.cert.yaml`.

| Part | What | Tool |
|---|---|---|
| Cloud | one `t3.small` (Nitro) on Debian 13 with an instance profile whose one inline policy may only pull from its four ECR repositories (and get the registry token); an Elastic IP; a Route 53 `A` record; one security group, the only one attached, open on TCP 80 and 443 to all and 22 to the operator's address alone (IPv4, no IPv6 rule), egress open (UDP 123 to the endpoint included); one ECR repository per built service, `force_delete` on so destroy works; a monthly AWS budget at US$30 filtered to this host's tag, notifying an SNS topic whose policy lets only AWS Budgets publish and only this account subscribe (the code names no subscriber: an address is Rahul's to add, with `aws sns subscribe`) | Terraform, `deploy/aws/terraform/`; state in its own S3 bucket with versioning, encryption and every public access blocked, locked in a DynamoDB table so two applies cannot race |
| Host | Docker from Debian; host chrony with `server 169.254.169.123 prefer iburst minpoll 4 maxpoll 4` as its only source and `systemd-timesyncd` off; sshd with keys only and no root login; the secrets made on the host by `make-secrets.sh`, never copied off it; a systemd unit that runs the stack with `--no-build` at boot | Ansible, `deploy/aws/ansible/` |
| The clock | the host's chrony keeps the system clock, which the server reads, on the endpoint, and the server reads that chrony's error through its monitoring port (`cmdallow` for the stack's two Docker networks alone, which the override fixes at `172.20.0.0/24` and `172.20.1.0/24`, clear of the VPC's `172.31.0.0/16`; the security group keeps UDP 323 closed from outside; chrony answers only monitoring commands over the network). The chrony container does not run on the try host: measured on it, the container's bound ran 0.76 to 1.00 ms against the host's 0.56 to 0.60 ms, because its requests cross Docker's NAT, while the clock both measure is the host's (Records 7) | Ansible, the override |
| TLS | the front and the exchange share one network namespace, as in the local stack, but it belongs to a holder container that only sleeps (the pattern of a Kubernetes pod's pause container), so an exchange that exits and is restarted, as the server is built to, rejoins it and the front keeps serving; the front gets a site for `cert.fbatchex.com` with automatic HTTPS on internal ports 8000 and 8443 (8080 is the exchange's own loopback port in the same namespace), which the holder publishes as 80 and 443; its `/data` and `/config` are bind mounts of `/opt/fbx/caddy`, owned by the front's user, so the certificate and the ACME account survive a restart; port 80 answers the ACME challenge and redirects the rest | Caddy's own ACME, the override |
| Images | every built service (exchange, front, minio, and chrony for the local stack) built here from one commit (the smoke's build), pushed to ECR tagged with the commit; the override names each image it runs by digest. The commit is on main, or, while its pull request is reviewed, the clean head of that branch; `play.sh` deploys only from a clean checkout of that commit, so the host's Compose files and Caddyfile come from it too | Docker |

Slice 1 keeps PostgreSQL and MinIO on the instance's disk, so its journal is not lasting: it can
be reset, and no record of it is kept. RDS, S3 in two regions and CloudFront come in later slices,
before the certification environment is called done.

No secret goes into Terraform state, Ansible variables, the override or git. The SSH key is made
on the operator's machine, owner-only, and only its public half is given to AWS.

### Setup, once

On the operator's machine, owner-only in `~/.config/fbx`: `deploy/aws/state-bucket.sh` makes the
state bucket and lock table and writes `try-host-state-bucket`; `ssh-keygen -t ed25519 -f
~/.config/fbx/try-host-ssh` makes the key; `try-host-operator-cidr` holds the operator's address
as a /32. Then `deploy/aws/push-images.sh <commit>`, `deploy/aws/tf.sh apply` and
`deploy/aws/play.sh <commit>`. `play.sh` pins the host's SSH key the first time from the key the
instance's console printed, and checks it against that pin after (`deploy/aws/host-key.sh`,
which waits up to 5 minutes for a booting host and its console, each call bounded by the time
left, and says which key never came). If the operator's machine
cannot reach port 22 directly, `FBX_TRY_SSH_PROXY` names a `ProxyCommand` that only relays the
connection.

### Checks

| Claim | Command | Pass |
|---|---|---|
| The cloud matches the code | `deploy/aws/tf.sh plan -detailed-exitcode` | exit 0 |
| The host matches the code: a second real run of the playbook changes nothing | `deploy/aws/play.sh <commit>`, twice | the second ends `changed=0`, exit 0 |
| The live host is what this spec says | `python3 -I check/try_host.py cert.fbatchex.com <commit>` | its `PASS` lines, exit 0 |

`check/try_host.py` stops at the first failure, checks each tool it needs first (as the smoke
does), never prints a secret, and proves, on the live host:
1. **Serving.** `/v1/markets` answers over verified TLS for `cert.fbatchex.com`; HTTP on 80
   redirects to HTTPS.
2. **Restart.** After `docker restart` of the exchange, `/v1/markets` answers again within 90
   seconds (the old lease runs out first); after a restart of the front it serves the same
   certificate; the exchange and the front both use the holder's network namespace.
3. **Provenance.** `<commit>` is on main, or is this clean checkout's head; the host's
   `compose.yaml`, `compose.cert.yaml` and `Caddyfile.cert` are that commit's.
4. **Images.** The exchange, front and minio containers run, each from the ECR digest of its
   service at `<commit>`.
5. **Environment.** The exchange container's `FBX_ENVIRONMENT` is `certification` and its
   `FBX_SEAL_INTERVAL_MS` is `60000`.
6. **Clock.** The host's effective chrony configuration has exactly one source,
   `server 169.254.169.123`, and no pool, peer, refclock or leap table, no command key, no
   `allow` or `deny`, and `cmdallow` for the two Docker subnets alone, neither overlapping the
   VPC, which are the subnets the stack's networks have; it is synchronised to the endpoint with
   leap status Normal; the exchange's settings point at it, and through the exchange's own
   `chronyc` it names that one source and refuses a configuration command (`Not authorised`);
   `systemd-timesyncd` is not running; no container of the chrony image or service runs; and the error, by the formula of
   `crates/fbx-api/src/chrony.rs`, is under 1 ms on the host and as the exchange reads it.
7. **Seals.** From a journal head taken at the start, at least three seals follow, one minute
   apart by their scheduled times; no `seal_skipped` in that window; every `clock_sample` in it
   has an error of at most 1,000,000 ns; every outcome's `clock_error_ns` is at most 1,000,000.
8. **Trading.** Two keys, for two different new accounts, made on the host with
   `fbx-exchange key create` and saved owner-only on the operator's machine, each claim the
   faucet; just after a seal, so that both join one batch, one places a buy of 1 lot and the
   other a sell that crosses it; within two intervals there is exactly one fill for each, each for
   the order that account placed, and the batch's outcome trades exactly 1 lot, so the two
   orders crossed each other (if anyone else's orders traded in that batch, the check fails and
   says to run it again when the book is quiet); both fills are 1 lot at one price, each with a fee of 0.004 USDT (both aggressive, rule 7); the buyer then
   holds the faucet credit plus 10,000 satoshis and less the price and the fee, the seller the
   reverse, nothing reserved; then both keys are revoked and the next request with each is
   refused.
9. **Access.** The instance has one security group with exactly three ingress rules: 80 and
   443 from anywhere and 22 from the operator's address, which must be one IPv4 address, and
   nothing IPv6, by prefix list or by group; instance metadata needs tokens, with a hop limit
   of 1; the instance's role holds no managed policy and one inline policy, which grants the
   registry token and pulls from the four repositories alone; `sshd -T` says no passwords, no keyboard-interactive, keys yes and no root login; the
   holder, the front and the exchange run unprivileged, with every capability dropped and none
   added, read-only, with `no-new-privileges`, the holder and the front as `65532:65532` and the exchange as the host's `fbx` user (not
   root), and the
   holder sleeping and publishing exactly 80 and 443.
10. **No secret leaked.** No value from the host's secrets directory appears in any version of
    the Terraform state, the repository's history, index or tree, or any run's playbook log (`play.sh` keeps one
    per run, owner-only); the state bucket is the one Terraform's backend names, keeps versions,
    blocks public access and is encrypted with AES256 and a bucket key, as `state-bucket.sh` sets.

## 3. Trading by hand

The lasting client is fbx-ccxt, a ccxt exchange class (ccxt is the standard client for makers;
spec 1 rule 15), in its own slice in that repo. Until it exists, `check/fbx_request.py` signs one
request: it reads the key from an owner-only file the key command's line was saved to, never
from its arguments, and prints the answer. `check/try_host.py` uses it, and so can a person:
`python3 -I check/fbx_request.py https://cert.fbatchex.com key.json POST /v1/faucet`.
Its self-test, `python3 -I check/fbx_request_selftest.py`, signs both published vectors and
refuses a key file others can read.

## 4. The record check (10 Nov, for certification)

A tester who trades on the try host can check that what the API acknowledged is in the archive.
`fbx-exchange check-records [<generation>:<seq> ...]` reads `FBX_BUCKET`, `FBX_S3_PATH_STYLE` and
the AWS SDK's own settings, and nothing else: it gets and lists objects and never writes. It:

1. lists every segment in the bucket, each object's read bounded as the server's are, and takes
   the launch generation from the one segment that starts at seq 1 (none: exit 1,
   `no launch segment`; more than one: exit 1, `several launch segments: …`);
2. walks the active chain from before the launch with `fbx-journal`'s walk, which checks every
   record's hash, link and order;
3. prints `segments: <read> read, <orphan> not on the chain`, `records: <n>`,
   `end: <generation>:<seq> <hash>` and `stop: <why>`, where why is `end`, `gap at <position>`,
   `mismatch at <segment>`, `overlap <segment> <segment>` or `bad branch <generation>`;
4. prints `not on the chain: <segment>` for every segment the walk did not reach. After a
   recovery its orphaned segments show here too and fail the check; the try host has had none;
5. for each position given, prints `at <position>: <the record's journal line>`, or
   `at <position>: not in the archive`.

When several recoveries branch at one point and none names the others, the walk takes the latest
and the check prints `ambiguous: …`, an integrity breach. It exits 0 only when the walk stops at
`end`, is not ambiguous, reached every segment, and every position given is found; otherwise 1;
2 when a setting is missing or the bucket cannot be read. A tester gives the positions their own
answers carried as watermarks, so an archive that stops before them (a lost tail, which a walk
alone cannot see) fails the check, and reads the line printed at each to see that it is their own
order (its client id, side, price and lots). What it shows: every acknowledged position is in an
archive whose chain is whole and internally consistent, with the tester's own records in it.
What it does not: a position carries no hash, so someone able to rewrite the whole bucket and
recompute the chain could pass it; on the try host that is the operator, and the archive is
MinIO on the instance's disk, without seven-year retention. The list holds every object in
memory, which suits the try host's archive; spec 1j's audit pages it for a lasting one.

## Cost

About US$25 a month: the `t3.small` (about US$19), its public IPv4 address (US$0.005 an hour,
about US$3.65, attached or not), 20 GB of gp3 (about US$2), and ECR storage, the lock table and
Route 53 queries (cents). The budget notifies its SNS topic at US$30.
`terraform destroy` removes all of it except the state bucket and its lock table, which
`state-bucket.sh` made.

## Open

- The budget filters on the `fbx-env` tag, which AWS lets an account activate for billing only
  once its cost data names the key (about a day after first use). Until it is activated, the
  budget counts nothing; activating it is a one-line Terraform resource added then.

- Whether slice 2 moves the journal to RDS and S3 first, or the front to CloudFront.

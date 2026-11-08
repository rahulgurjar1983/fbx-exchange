# Spec 1b: a try host on AWS, and keys from the command line

Status: draft. Slice 1 of spec 1's certification environment (Done when, item 8). It lets a person
trade by hand on a server whose clock meets spec 1 Records 7, before the web page and the full
environment exist. It changes no market rule. Section 1 lands first; section 2's files
(`deploy/aws/`, `check/try_host.py`) and section 3's `check/fbx_request.py` and its self-test land with the try
host's own pull request, and their checks run from then.

## Why

The server seals only while chrony's error is at most 1 ms (Records 7). A laptop on the public
NTP pool rarely gets there, so a local stack journals clock skips and refuses orders. On EC2,
chrony on the Amazon Time Sync Service endpoint does. And until spec 1 part 2's page exists there
is no way to get an API key outside the tests.

## 1. `fbx-exchange key`

`fbx-exchange key create --account new|<32 hex> --scope trade|read [--range <CIDR>]...` makes a key
in the key store and prints, on standard output, one JSON line:
`{"account":"<32 hex>","id":"<32 hex>","scope":"trade","secret":"<64 hex>"}`. The secret is shown
this once. `new` draws a random account id. Without `--range` the key's address list is empty,
which the server reads as any address.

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
| Cloud | one `t3.small` (Nitro) on Debian 13 with an instance profile that may only read ECR; an Elastic IP; a Route 53 `A` record; one security group, the only one attached, open on TCP 80 and 443 to all and 22 to the operator's address alone (IPv4, no IPv6 rule), egress open (UDP 123 to the endpoint included); one ECR repository per built service, `force_delete` on so destroy works; a monthly AWS budget at US$30 filtered to this host's tag, notifying an SNS topic whose policy lets only AWS Budgets publish and only this account subscribe | Terraform, `deploy/aws/terraform/`; state in its own S3 bucket with versioning, encryption and every public access blocked |
| Host | Docker from Debian; host chrony with `server 169.254.169.123 prefer iburst minpoll 4 maxpoll 4` as its only source and `systemd-timesyncd` off; sshd with keys only and no root login; the secrets made on the host by `make-secrets.sh`, never copied off it; a systemd unit that runs the stack with `--no-build` at boot | Ansible, `deploy/aws/ansible/` |
| The clock | the host's chrony keeps the system clock, which the server reads, on the endpoint, and the server reads that chrony's error through its monitoring port (`cmdallow` for the Docker networks alone, `172.16.0.0/12`; the security group keeps UDP 323 closed from outside; chrony answers only monitoring commands over the network). The chrony container does not run on the try host: measured on it, the container's bound ran 0.76 to 1.00 ms against the host's 0.56 to 0.60 ms, because its requests cross Docker's NAT, while the clock both measure is the host's (Records 7) | Ansible, the override |
| TLS | the front and the exchange share one network namespace, as in the local stack, but it belongs to a holder container that only sleeps (the pattern of a Kubernetes pod's pause container), so an exchange that exits and is restarted, as the server is built to, rejoins it and the front keeps serving; the front gets a site for `cert.fbatchex.com` with automatic HTTPS on internal ports 8080 and 8443, which the holder publishes as 80 and 443; its `/data` and `/config` are named volumes, so the certificate survives a restart; port 80 answers the ACME challenge and redirects the rest | Caddy's own ACME, the override |
| Images | every built service (exchange, front, minio, and chrony for the local stack) built here from one commit of main (the smoke's build), pushed to ECR tagged with the commit; the override names each image it runs by digest | Docker |

Slice 1 keeps PostgreSQL and MinIO on the instance's disk, so its journal is not lasting: it can
be reset, and no record of it is kept. RDS, S3 in two regions and CloudFront come in later slices,
before the certification environment is called done.

No secret goes into Terraform state, Ansible variables, the override or git. The SSH key is made
on the operator's machine, owner-only, and only its public half is given to AWS.

### Checks

| Claim | Command | Pass |
|---|---|---|
| The cloud matches the code | `terraform -chdir=deploy/aws/terraform plan -detailed-exitcode` | exit 0 |
| The host matches the code: a second real run of the playbook changes nothing | `ansible-playbook -i deploy/aws/ansible/inventory deploy/aws/ansible/host.yml` | `changed=0`, exit 0 |
| The live host is what this spec says | `python3 -I check/try_host.py cert.fbatchex.com <commit>` | its `PASS` lines, exit 0 |

`check/try_host.py` stops at the first failure, checks each tool it needs first (as the smoke
does), never prints a secret, and proves, on the live host:
1. **Serving.** `/v1/markets` answers over verified TLS for `cert.fbatchex.com`; HTTP on 80
   redirects to HTTPS.
2. **Restart.** After `docker restart` of the exchange, `/v1/markets` answers again within 90
   seconds (the old lease runs out first), and the exchange and the front both use the holder's
   network namespace.
3. **Images.** The exchange, front and minio containers run, each from the ECR digest of its
   service at `<commit>`.
4. **Environment.** The exchange container's `FBX_ENVIRONMENT` is `certification` and its
   `FBX_SEAL_INTERVAL_MS` is `60000`.
5. **Clock.** The host's effective chrony configuration has exactly one source,
   `server 169.254.169.123`, and no pool, peer, refclock or leap table; it is synchronised to
   it with leap status Normal; the exchange's settings point at the host's chrony, and read
   through the exchange's own `chronyc` it names that one source; the chrony container is not
   running; and the error, by the formula of `crates/fbx-api/src/chrony.rs`, is under 1 ms both
   on the host and as the exchange reads it.
6. **Seals.** From a journal head taken at the start, at least three seals follow, one minute
   apart by their scheduled times; no `seal_skipped` in that window; every `clock_sample` in it
   has an error of at most 1,000,000 ns; every outcome's `clock_error_ns` is at most 1,000,000.
7. **Trading.** Two keys, for two new accounts, made on the host with `fbx-exchange key create`
   and saved owner-only on the operator's machine, each claim the faucet; one places a buy and
   the other a sell that crosses it; both fill at one price within two intervals; the two
   balances and the fees their fill records carry add up to the two faucet credits, with
   0.004 USDT paid by each side, both aggressive as rule 7 says; then both keys are revoked and the
   next request with each is refused.
8. **Access.** The instance has one security group; its only port 22 rule is the operator's
   address; there is no IPv6, prefix-list or group ingress rule; `sshd -T`
   says `passwordauthentication no` and `permitrootlogin no`.
9. **No secret leaked.** No value from the host's secrets directory appears in
   `terraform show -json`, the repository or the playbook's output; the state bucket blocks
   public access and is encrypted.

## 3. Trading by hand

The lasting client is fbx-ccxt, a ccxt exchange class (ccxt is the standard client for makers;
spec 1 rule 15), in its own slice in that repo. Until it exists, `check/fbx_request.py` signs one
request: it reads the key from an owner-only file the key command's line was saved to, never
from its arguments, and prints the answer. `check/try_host.py` uses it, and so can a person:
`python3 -I check/fbx_request.py https://cert.fbatchex.com key.json POST /v1/faucet`.
Its self-test, `python3 -I check/fbx_request_selftest.py`, signs both published vectors and
refuses a key file others can read.

## Cost

About US$22 a month: the `t3.small` (about US$19), 20 GB of gp3 (about US$2), the Elastic IP
while attached, ECR storage and Route 53 queries (cents). The budget notifies its SNS topic at US$30.
`terraform destroy` removes all of it except the state bucket.

## Open

- The budget filters on the `fbx-env` tag, which AWS lets an account activate for billing only
  once its cost data names the key (about a day after first use). Until it is activated, the
  budget counts nothing; activating it is a one-line Terraform resource added then.

- Whether slice 2 moves the journal to RDS and S3 first, or the front to CloudFront.

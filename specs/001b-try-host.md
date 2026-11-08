# Spec 1b: a try host on AWS, and keys from the command line

Status: draft. Slice 1 of spec 1's certification environment (Done when, item 8). It lets a person
trade by hand on a server whose clock meets spec 1 Records 7, before the web page and the full
environment exist. It changes no market rule.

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
- Elsewhere the key is made `active` at once. Spec 1 part 2's capture worker, which journals a
  key's creation before it is active, is not built yet; until it is, a key made here has no
  creation record. That is allowed only where the faucet is (local and certification), whose
  assets are worthless.
- Outside production, a faucet claim from a key whose account is not open opens it first: the
  journal gets `account_opened`, then the faucet credit, so a key from this command can trade. A
  claim for an open account opens nothing (a refused open writes no record). In production an
  account opens at sign-up (spec 1 part 2), and there is no faucet.
- `fbx-exchange key revoke <32 hex>` revokes a key the same way, under the same rules.
- A bad account, scope, range or id is refused, naming it, and nothing is written.

Tests (`crates/fbx-api/tests/binary.rs`): a key made by the command claims the faucet, which
opens its account once, and places an order; `--scope read` cannot place an order; a `--range` key is refused from
another address; `production` is refused and the key store gains no row; a bad argument is refused
and writes nothing; a revoked key gets `nonce` (the server's answer for a key that is not active); the secret appears once, on standard output only.

## 2. The try host

One EC2 instance in `ap-southeast-2` runs the Compose stack in `deploy/`, built from a commit of
main, with `FBX_ENVIRONMENT=certification`, at `https://cert.fbatchex.com`.

| Part | What | Tool |
|---|---|---|
| Machine, address, DNS name, firewall, image registry, budget alarm | one `t3.small` (Nitro) on Debian 13, an Elastic IP, a Route 53 `A` record, a security group open on 80 and 443 to all and 22 to the operator's address alone, an ECR repository, a monthly AWS budget for this host's tag at US$30 that notifies an SNS topic (anyone may subscribe to it; no address is put in the code) | Terraform, `deploy/aws/terraform/`, state in an S3 bucket of its own with versioning |
| What runs on it | Docker, the Compose stack pulled from ECR by digest, the secrets made on the host by `make-secrets.sh`, systemd starting the stack at boot | Ansible, `deploy/aws/ansible/` |
| The clock | the chrony container takes `server 169.254.169.123 prefer iburst minpoll 4 maxpoll 4` and no other source, no pool, no PTP and no leap table (Records 7); the host's own chrony uses the same endpoint | Ansible |
| TLS | the front gets a Let's Encrypt certificate for `cert.fbatchex.com` and serves HTTPS on 443; 80 only redirects | Caddy's own ACME |
| Image | built here from a commit of main by the same build as `check/docker_smoke.sh`, pushed to ECR, tagged with the commit; the host pulls by digest | Docker |

Slice 1 keeps PostgreSQL and MinIO on the instance's disk, so its journal is not lasting: it can
be reset, and no record of it is kept. RDS, S3 in two regions and CloudFront come in later slices,
before the certification environment is called done.

No secret goes into Terraform state, Ansible variables or git. The SSH key is made on the
operator's machine, owner-only, and only its public half is given to AWS.

### Checks

| Claim | Command | Pass |
|---|---|---|
| The cloud matches the code | `terraform -chdir=deploy/aws/terraform plan -detailed-exitcode` | exit 0 |
| The host matches the code | `ansible-playbook deploy/aws/ansible/host.yml --check --diff` | `changed=0`, exit 0 |
| The live host serves, seals and trusts its clock | `check/try_host.sh https://cert.fbatchex.com` | its `PASS` lines, exit 0 |

`check/try_host.sh` fails hard and proves, on the live host:
1. `/v1/markets` answers over verified TLS for `cert.fbatchex.com`; plain HTTP on 80 redirects.
2. chrony's only source is `169.254.169.123`, it is synchronised, and its error bound is under
   1 ms (read over SSH from the chrony container with `chronyc -n sources` and `tracking`).
3. Over 60 seconds the journal gains seals and no `seal_skipped` with reason `clock`.
4. A key made with `fbx-exchange key create` on the host claims the faucet, places a buy and a
   sell that cross, and both fill at one price within two seal intervals; the balances add up;
   then the key is revoked and is refused.
5. Port 22 is closed from an address other than the operator's (checked by the security group's
   rules through the AWS API, as a scan from elsewhere is not available).

## 3. Trading by hand

The signing client is fbx-ccxt, a ccxt exchange class (ccxt is the standard client for makers;
spec 1 rule 15). It comes in its own slice in that repo, with its tests, and it is pointed at
the try host's URL. Until then `check/try_host.sh` is the client of record.

## Cost

About US$22 a month: the `t3.small` (about US$19), 20 GB of gp3 (about US$2), the Elastic IP
while attached, ECR storage and Route 53 queries (cents). The budget notifies its SNS topic at US$30.
`terraform destroy` removes all of it except the state bucket.

## Open

- Whether slice 2 moves the journal to RDS and S3 first, or the front to CloudFront.

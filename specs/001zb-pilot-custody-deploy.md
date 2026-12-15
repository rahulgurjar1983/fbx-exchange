# Plan 1zb: the testnet4 node and the custody service on the pilot

Status: plan, draft 3, 2026-11-24, after Codex review rounds 1 (14 findings, all taken) and 2 (5
not fixed, 2 new, all taken as ruled; section 12). Gap map items 4 and 6 (`/home/oem/claude/fbx-next/pilot-gap-2026-11-23.md`, section 2), and
the end-to-end smoke of a deposit and a withdrawal on the deployed pilot. It changes no market
rule, no record kind and no API route. Lines cited in fbx-exchange were read at `b4330885`
(main); fbx-custody lines at `f564434` (branch `feat/3a3-s3-withdrawals`, worktree
`/home/oem/claude/fbx-custody-svc3`) unless marked `main` (`0b77ed6`). Spike output is saved,
timestamped and sanitized (no secrets, no email addresses, the operator's address replaced) in
`/home/oem/claude/fbx-next/design-review-2026-11-18/plan1zb-spikes/` (called `spikes/` below).
Only read-only AWS calls were made. Build 5 (2026-11-28) plans the steps from rollout
c1-20261126's stop at W6 to W11 (section 16). Build 4 (2026-11-26) amends the plan from rollout c1-20261126's
seven findings (facts 29-32, sections 2-8, "Slice 7, rollout findings"). Build 3 (2026-11-24) added six accepted amendments: the
pinned AWS CLI (fact 23), `docker run --init` and the leftover container cleared (fact 24), the
journal hash read with the client leaf, the AWS CLI and wallet script moved into W4's node play,
and the image's trust (fact 25).

## Why

The first pilot is testnet only: BTC testnet4, two invited testers, no real money. Plan 1x builds
the exchange host. Nothing yet runs a testnet4 node or the custody service in AWS, so no tester
can deposit or withdraw. This plan adds one new, small **certification custody instance** beside
the exchange host. It runs the testnet4 node and the testnet custody service, and it is destroyed
at the mainnet cutover.

**The owner's standing rule:** the instance that runs the mainnet node (`fbx-pilot-custody`) is
read-only. No step of this plan targets it or its volumes (section 4).

## 1. What was measured (spikes)

Kind: **live** is a reading of AWS or of a running tool on 2026-11-23 UTC; **config** is a line in
a checkout or a published source; **estimate** is a number nobody has measured yet. Section 8 sets
a measured gate for each estimate.

| # | Question | Kind | Evidence | Answer |
|---|---|---|---|---|
| 1 | Where are the instances? | live | `spikes/01-instances-network.txt` | mainnet `fbx-pilot-custody` `i-011bee10bcf21df2a`, VPC `vpc-04009861869db1b8c` (`10.81.0.0/16`), `us-east-1a`. Exchange `fbx-pilot-exchange` `i-0b91afa53bb1e7aa7`, `t3.small`, default VPC `vpc-01f81693281918aa1` (`172.31.0.0/16`), subnet `subnet-037f5520da25bd279`, `us-east-1d`, `172.31.33.120` |
| 2 | That subnet | live | `spikes/10-cert-instance-offerings-and-session-logging.txt` | zone id `use1-az6`; public address on launch `True`; no IPv6 |
| 3 | Security groups | live | `spikes/02-sg-volumes-ecr-ssm.txt` | exchange `sg-0907e29bfc5fb2cbf`: tcp 80, 443 from anywhere, 22 from the operator's `/32`. Mainnet custody `sg-0ea24d29a70adb1f7`: no ingress |
| 4 | The mainnet volumes | live | same file | `vol-0c6a3fa453d1ca42c` (root, 20 GiB) and `vol-0f0ed20744403daa4` (`fbx-pilot-node`, 300 GiB), both on `i-011bee10bcf21df2a` |
| 5 | ECR, SSM, KMS | live | same file | four repositories, `IMMUTABLE`, 0 images each, no `fbx-custody`; no SSM parameters; no customer KMS keys |
| 6 | The Ubuntu AMI and SSM agent | live | same file | `ami-08b275ac6cc5dbefb` is `ubuntu-noble-24.04-amd64-server-20261108`; on it the agent `3.3.4793.0` is `Online` |
| 7 | Session Manager logging | live | spike 10 | `describe-document SSM-SessionManagerRunShell`: `InvalidDocument … does not exist`, so no session preferences, and so no session transcript is stored |
| 8 | The mainnet node, read-only | live | `spikes/03-custody-load-and-node.txt` | hourly line in `fbx-pilot-node-measure`: `chain` `main`, `blocks` = `headers` = 977245 at 18:00Z; alarms `fbx-pilot-node-disk` and `-measure-missing` `OK` |
| 9 | Budgets | live | same file | `fbx-pilot-monthly` US$150, actual US$75.83 month to date at 11-23 18:04Z |
| 10 | Prices (us-east-1, on demand, Linux) | live | `spikes/04-pricing.txt`, `spikes/09-cert-instance-sizing.txt` | `t3.micro` 1 GiB US$0.0104/h; `t3a.small` 2 GiB US$0.0188/h; `t3.small` 2 GiB US$0.0208/h; `t3.medium` 4 GiB US$0.0416/h; T3 surplus credits US$0.05 per vCPU-hour; public IPv4 US$0.005/h; gp3 US$0.08/GB-month; ECR US$0.10/GB-month |
| 11 | Offered in `us-east-1d` | live | spike 10 | `t3.micro`, `t3a.small`, `t3.small`; `t3a.small` is `x86_64`, 2048 MiB, burstable |
| 12 | testnet4 chain size and ports | config (v30.2 source) | `spikes/05-testnet4-chain.txt` | Core **assumes** 22 GB of blocks and 2 GB of chain state (`m_assumed_blockchain_size`, `m_assumed_chain_state_size`); an estimate, not a measurement. RPC 48332, P2P 48333; tip 162995 on mempool.space |
| 13 | Core's memory settings | config (v30.2 `doc/reduce-memory.md`) | spike 09 | `dbcache` defaults to 450 MiB, minimum 4; `maxmempool` defaults to 300 MB, minimum 5; unused mempool memory is shared with the UTXO cache; a lower `dbcache` makes the first sync much longer |
| 14 | Core 30.2 on testnet4, empty chain, no network | live (local) | `spikes/06a-…`, `spikes/06-bitcoind-testnet4-local.txt` | `connect` outside `[testnet4]` stops the start (exit 1); inside, it starts. `rpccookieperms=group` under umask 077 gives a `640` cookie. `prune=30000` gives `pruned` true. `createwallet` with a passphrase gives a `sqlite` descriptor wallet, `unlocked_until` 0; `getnewaddress house bech32` works while locked. Idle RSS 55 MiB. **It says nothing about sync-time memory or a populated filter index** |
| 15 | The passphrase off the command line | live (local) | `spikes/08-bitcoin-cli-stdin-passphrase.txt` | `bitcoin-cli -named -stdin createwallet …` reads `passphrase=` from stdin; `-stdinwalletpassphrase walletpassphrase 5` opens it; a wrong one gives `-14` |
| 16 | OpenSSL as the CA | live (OpenSSL 3.6.2, throwaway keys) | `spikes/07-openssl-ca-mtls.txt`, `spikes/07b-…` | three P-256 CAs and leaves; `openssl verify -x509_strict` OK; IP SANs work, a wrong IP gives `64 (IP address mismatch)`; TLS 1.3 mutual handshake OK; no client certificate gives alert 116; another CA's leaf gives `unknown ca`; the SPKI SHA-256 is 64 hex digits |
| 17 | What the exchange's internal listeners demand | config | `crates/fbx-api/src/internal_tls.rs:13-18`, `:55-128`, `:150-171`; `main.rs:163-166`, `:373-420` | `FBX_<ROLE>_LISTEN`, `_CA`, `_LEAF_KEYS` set together; CA, cert and key files owner-only; `FBX_LISTEN` loopback; two roles' CAs may not share a key; no intermediates; the leaf's SPKI SHA-256 must be listed |
| 18 | The exchange's network namespace | config | `deploy/aws/compose.cert.yaml:14-31` | the exchange runs in `net`'s namespace; `net` publishes 80 and 443, so a listener port is published through `net` |
| 19 | The custody binary and its node | config | fbx-custody `crates/fbx-custody-service/src/main.rs:93-115` | it calls `BitcoinNode::connect` (the test mode, which makes its own wallet); `connect_pilot` (`fbx-custody-node/src/lib.rs:520`) is not reachable from the binary, so an operator-made encrypted wallet is refused today. It prints a lease line only on a change of state (`main.rs:73-90`) |
| 20 | Who may withdraw | config | `crates/fbx-api/src/http.rs:5672-5681`, `:2346-2360`, `:6127-6145` | a withdrawal needs a key with `withdraw` true, made through the page's `/v1/keys` from a session; `fbx-exchange key create` makes only `trade` or `read` (`main.rs:86-92`) |
| 21 | A wallet's birth, and its backup through `age` | live (local 30.2, testnet4, `connect=0`; `age` v1.2.1, a throwaway spike tool) | `spikes/11-backup-to-age-and-restore.txt`, `spikes/11b-scan-positive-control.txt` | a fresh encrypted wallet reads `unlocked_until` 0, `txcount` 0, `birthtime` equal to the second before `createwallet`. `listdescriptors true \| age` exits 0 and leaves no `tprv` in any file of either datadir, the output folder or `/tmp`; the same scan finds a planted plaintext file. `importdescriptors` into a fresh blank wallet: 8 imported, public descriptors equal, the house address `ismine`, 20 receive addresses equal. The scan looks for the text form only (an unencrypted wallet's database held no `tprv` text either) |
| 22 | Formatting through a held descriptor | live (local, the check image, loop devices) | `spikes/14-mkfs-blkid-through-fd.txt` | `blkid -p`, `lsblk` and `mkfs.ext4` take `/proc/self/fd/N` (rc 0; the descriptor's device gets the ext4); `udevadm info --name=/proc/self/fd/N` does not (`Unknown device`), `udevadm info` on `/sys/dev/block/$(stat -L -c '%Hr:%Lr' /proc/self/fd/N)` gives `ID_SERIAL_SHORT`. With the by-id link moved to another device after the open, `mkfs.ext4` through the descriptor formats the first device and leaves the link's new target blank |
| 23 | An AWS CLI on the instance | live (build 3) | `spikes/20-aws-cli-pin.txt` | Ubuntu 24.04 has no `awscli` package. AWS CLI 2.40.0 (`awscli-exe-linux-x86_64-2.40.0.zip`, committed 2026-11-10) has SHA-256 `4a6d3415…e299e7`; its signature is good but AWS's key reads expired, so the SHA-256 pin is what the play checks |
| 24 | The container's stop | live (build 3, the slice 5 test host) | `check/pilot_cert_service.py` runs | without `--init` the service, as PID 1, ignored `SIGTERM` and `systemctl stop` hung for the 60 s stop bound; with `--init` it stops at once. A killed run can leave a stopped `fbx-custody` container whose name blocks the next `docker run --name` |
| 25 | The image's trust | config (fbx-custody 3a-3 "The image's trust", `f9a9903`) | spike 19 item 5 | the image holds no CA store; the node client trusts no TLS root and refuses a node URL that is not `http`; only the exchange client trusts `FBX_CUSTODY_CA` |
| 26 | The CloudWatch agent's user | config (the pinned agent package 1.300074.1b2005, build 3 p3) | `spikes/22-cloudwatch-agent-user.txt` | the package's `preinst` makes a system group `cwagent` only when `/etc/group` has none, then a system user `cwagent` in it; plan 1x's agent configuration sets `run_as_user` `cwagent` |
| 27 | Rollback's tools | live (build 3 r3, coreutils 9.4, the slice 5 test host, Ansible core 2.21.2) | `spikes/24-rollback-tools.txt` | `sync FILE DIR` opens each and calls `fsync` on it, a directory included. `systemctl restart` of an active unit with `RefuseManualStart=yes` is refused (non-zero) and leaves it active. `ansible-playbook --list-tasks` prints one `<name>\tTAGS:` line per task |
| 28 | `systemctl` state words and exits | live (build 3 r4, systemd 255.4-1ubuntu8.18, the slice 5 test host) | `spikes/25-systemctl-states.txt` | `is-enabled`: `enabled`, `enabled-runtime`, `alias`, `static`, `indirect` exit 0; `disabled`, `masked`, `linked` exit 1; a unit not found prints `not-found`, exit 4. `is-active`: `active` exit 0; `inactive`, `failed`, `activating`, `deactivating` exit 3; a unit not found prints `inactive`, exit 4. The rollout accepts these pairs and the man page's other documented ones (`generated`, `transient` 0; `masked-runtime`, `linked-runtime` 1; `reloading` 0) alone |
| 29 | EC2's description characters | live (rollout c1-20261126 W1) and config | `spikes/26-ec2-description-characters.txt` | EC2 refused the 9443 rule's description (an apostrophe): "strings less than 256 characters from the following set: a-zA-Z0-9. _-:/()#,@[]+=&;{}!$*". The [CreateSecurityGroup reference](https://docs.aws.amazon.com/AWSEC2/latest/APIReference/API_CreateSecurityGroup.html) states the same for `GroupDescription` ("Up to 255 characters", "a-z, A-Z, 0-9, spaces, and ._-:/()#,@[]+=&;{}!$*"); the [VPC guide's rule line](https://docs.aws.amazon.com/vpc/latest/userguide/security-group-rules.html) omits `&`. The check takes EC2's live set |
| 30 | What `AmazonSSMManagedInstanceCore` grants | live (read-only, 2026-11-26) | `spikes/27-ssm-managed-instance-core-v2.txt` | default version `v2`: `ssm:GetParameter` and `ssm:GetParameters` on `*` beside the agent's other calls, `ssmmessages:*Channel` and `ec2messages:*`; W1's live T.4 found `GetParameter` on `/fbx-pilot/hot/*` allowed through it |
| 31 | Terraform's variable prompt | live (Terraform 1.9.8) | `spikes/28-terraform-input-prompt.txt` | with a variable missing, `plan` on an open stdin waits at `Enter a value:` (the check's timeout, exit 124); `-input=false` exits 1 at once with "No value for required variable" |
| 32 | A memory sampler on the instance | config (Ubuntu's noble cloud image manifest) and live (sysstat 12.6.1, this box) | `spikes/29-s1-sampler-sysstat.txt` | the image ships sysstat 12.6.1; `sadc -S XALL 5` then `sadf -j … -- -r -W -q ALL -F MOUNT` gives, every 5 s, `MemAvailable` (`memory.avail`, kB), `pswpin`, memory pressure and each mount's `%fsused`. It holds no OOM kill and no CPU credit |
| 33 | A marker line in the kernel log | live (systemd 255, fleet box m93p-2) | `spikes/30-kmsg-marker-in-journalctl-k.txt` | a root write to `/dev/kmsg` shows in `journalctl -k` (`_TRANSPORT=kernel`); systemd 255's `short-iso` prints the offset as `+HH:MM` |

## 2. Build or buy

Searched 2026-11-24: "bitcoin testnet4 blockchain size GB 2026", "AWS Private CA pricing per month
general-purpose short-lived certificate mode", "step-ca vs cfssl vs openssl offline CA mutual TLS
small deployment", "AWS VPC peering pricing data transfer same availability zone free cross-AZ",
"bitcoin core docker image testnet4 official bitcoin/bitcoin docker hub".

| Need | Existing tool or standard | Choice | Why |
|---|---|---|---|
| A testnet4 node | community images (`mocacinno/btc_testnet4`, archived; `ruimarinho/bitcoin-core`; `dobtc/bitcoin`); no official testnet4 tag found; the 9b installer `deploy/pilot/bitcoin_install.py` (3 of 8 pinned builders) | **the 9b installer and pins, in a new play** | the same verified 30.2 release as mainnet; no second supply chain |
| Where it runs | a second node on the mainnet instance; a new small instance | **a new instance** | the owner's rule (section 4); review finding 1 |
| CA for mutual TLS | AWS Private CA (US$400 a CA a month general-purpose, US$50 short-lived with 7-day certificates, [pricing](https://aws.amazon.com/private-ca/pricing/)); `step-ca`; `cfssl`; OpenSSL (1p section 2) | **OpenSSL, a pinned script** | three CAs and three leaves a year need no CA server; fact 16 |
| The path to the exchange | same VPC and zone; peering; PrivateLink; the public address | **the exchange's subnet**, private address | traffic inside one zone over private addresses has no transfer charge ([AWS](https://aws.amazon.com/about-aws/whats-new/2021/05/amazon-vpc-announces-pricing-change-for-vpc-peering) states it for peering; inside one VPC it is the same rule); no peering, no public port |
| Running the service | Docker with `amazon-ecr-credential-helper` (`deploy/aws/ansible/pilot-common.yml`); Podman with Quadlet; a bare binary | **Docker, image by digest, under systemd** | the pilot host's pattern |
| Passphrase store | SSM SecureString with `aws/ssm` (no charge); with a customer KMS key (1p's mainnet design); a file | **SSM SecureString, `aws/ssm`** | survives an instance replacement; never in Terraform state |
| Pages | CloudWatch agent, metric filters, alarms to the SNS topic `fbx-pilot-node-alarms` (paging proved 11-18) | **reuse the topic, read by name** | the pilot's pager |
| Rollback | CloudFormation or CDK rollback (own stacks only); tags | **plan 1x's journal** | 1x's code review searched this; the same reasons hold |

Hand-rolled: the plan check, the rollout journal (1x's), health, the inventory and the smoke.

**Build 4 (rollout c1-20261126 findings), searched 2026-11-26:** "offline IAM policy evaluation
simulator library python explicit deny NotResource" found AWS's `simulate-principal-policy` and
`simulate-custom-policy` (online, used live by T.4 at W1) and the Rust crate `aws-iam`'s
`offline_eval`, which calls itself simplistic; no Python evaluator. So T.4b's evaluator is
hand-rolled and small: `Allow`/`Deny`, `Action`/`NotAction`, `Resource`/`NotResource` with `*` and
`?`, deny wins, and any matching statement with a `Condition` is a refusal ("cannot judge"), never
a guess. Review round 1 (findings 2, 3): the evaluator reasons over patterns, not sample ARNs:
every Allow of a parameter-read action must have its resource patterns, after explicit Denies,
inside the role's own parameter ARN; a NotAction or NotResource Allow on these actions, a Deny
it cannot prove covers an Allow, or a matching `Condition` fails closed. **Limits:** offline it
judges the policies in the module's `terraform test` state and the pinned managed policies;
`--live-role <name>` at W1 (read-only `list-attached-role-policies`, `list-role-policies`,
`get-role-policy`, `get-role`) fails if the deployed role's set differs from that and judges the
live set with the same code, and fails on any permissions boundary. Out of scope, stated:
SCPs (single account, no organization policy applies to it) and resource policies (SSM
parameters have none). "EC2 security group rule description allowed characters" found EC2's own set (fact 29); no
linter checks it, so the description check is a short scan. The S-1 sampler is sysstat, already on
the image (fact 32), not new code; only its judge is ours.

## 3. The certification custody instance

**Size.** Estimates from facts 13 and 14; gate S-1 (section 8) measures them before use.

| Need | Estimate | Basis |
|---|---|---|
| Memory | `bitcoind` with `dbcache=300`, `maxmempool=50`: about 0.5 GiB at sync peak; Docker, the service, the SSM and CloudWatch agents about 0.4 GiB; so about 0.9 GiB of 2 GiB | fact 13; an estimate |
| CPU | a 22 GB first sync, then idle | fact 12; an estimate |
| Disk | blocks up to the prune target 29.3 GiB, chain state about 2 GB, filter index and wallet a few GB: at most about 34 GiB on a 60 GiB data volume | fact 12; an estimate |

**Pick: `t3a.small`** (2 GiB, x86_64, in `us-east-1d`, US$0.0188/h; fact 11): `t3.micro` has 1 GiB;
`t3.small` costs US$0.0020/h more; ARM needs a second pinned release. Credits **`standard`**, so a
slow sync never buys surplus credits (US$0.05 per vCPU-hour, fact 10).

| Part | Value |
|---|---|
| Name | `fbx-pilot-cert-custody` |
| Placement | `subnet-037f5520da25bd279` (`us-east-1d`, `use1-az6`, the exchange's), public IPv4 for outbound only (no NAT in the default VPC), IMDSv2 required, hop limit 1 |
| AMI | `ami-08b275ac6cc5dbefb`, Ubuntu 24.04 (fact 6), `ignore_changes = [ami]` |
| Root | 20 GB gp3, encrypted |
| Data volume | `fbx-pilot-cert-data`, 60 GiB gp3, encrypted, same zone, attached as `/dev/sdf`. Resolved only as `/dev/disk/by-id/nvme-Amazon_Elastic_Block_Store_<volume id without the dash>` from this module's Terraform output. Immediately before any `mkfs`, the play checks four things and fails closed on any miss or on two matches: the link exists and is the one match; `describe-volumes` shows that id attached to this instance; `blkid` finds no file system; `lsblk` shows no mount (finding 2) |
| Security group | `fbx-pilot-cert-custody`: no ingress; all egress |
| Exchange rule | tcp 9443 into `sg-0907e29bfc5fb2cbf` from the group `fbx-pilot-cert-custody` only. Plan 1x's check 5.7 accepts this one rule and nothing wider (ruling 2026-11-28, plan 1x section 3 "Host listeners and the custody rule"): it finds the group by name in the exchange's VPC, owned by 688090942172, and only while it exists; a second group, another port, or 9443 from a CIDR fails. While the rule is present, exactly one interface may carry the group, attached to the instance this module's output `cert_custody_instance_id` names, with the Name tag and instance profile `fbx-pilot-cert-custody` (code review round 1 of the 5.7 fix, finding 1) |
| Name resolution | LLMNR and mDNS off is **enforced**, not assumed from the image (code review round 1 of the 5.7 fix, finding 2: the spike below ran on the `ubuntu:24.04` container image, not the AMI). The node play imports plan 1x's `deploy/aws/ansible/pilot-resolved.yml`, which writes `/etc/systemd/resolved.conf.d/10-fbx.conf` with `LLMNR=no` and `MulticastDNS=no`, notifies only the handler `Restart systemd-resolved`, and fails the play if anything listens on TCP or UDP 5355 or 5353. The import sits just before the play's first `flush_handlers`, so it restarts nothing that run would not restart anyway; on a host that already ran the node play, only `systemd-resolved` restarts, and `bitcoind-testnet4` and `docker` keep their invocation ids (N.8). W4 journals the drop-in (R4 removes it) and reports `systemd-resolved.service` and the drop-in directory. Spike 2026-11-28: `ubuntu:24.04` with `systemd-resolved` 255.4-1ubuntu8.19 booted as init: `ss -tulnH` showed no 5353 or 5355, `resolvectl status` `-LLMNR -mDNS`. Its group has no ingress in any case |
| Role | `fbx-pilot-cert-custody`: `AmazonSSMManagedInstanceCore`; ECR pull on `fbx-custody` only; `ssm:GetParameter` on `/fbx-pilot/cert/testnet4-wallet-passphrase` only; logs on its two groups; metrics in `fbx-pilot/cert` only. **Build 4 ruling (finding 3):** the managed policy grants `ssm:GetParameter` and `GetParameters` on `*` (fact 30), so the role's own policy holds one explicit `Deny` of `ssm:GetParameter`, `GetParameters`, `GetParametersByPath` and `GetParameterHistory` with `NotResource` the passphrase's ARN alone, and of `ssm:DescribeParameters` (it takes no parameter ARN) on `*`. The managed policy stays, so Session Manager is unchanged; the deny is what an offline check can prove (T.4b) |
| Admin | Session Manager only; `sshd` listens on loopback, reached by `AWS-StartSSHSession` (`deploy/pilot/play.sh`'s pattern) |
| Key pair | `fbx-pilot-cert-custody` (`aws_key_pair`), the operator's Ed25519 public key from `~/.config/fbx/pilot-cert-ssh.pub`, the instance's `key_name`: the SSH over Session Manager logs in with it. Build 4 (finding 7): the module and `pilot_cert_plan.py`'s list always held it; sections 3 and 7 did not, and now do (P.1) |

**The node.** User `bitcoin-testnet4`; datadir `/srv/bitcoin-testnet4` on the data volume (0750,
group `bitcoin-testnet4`), mounted `noatime,nodev,nosuid,noexec`. Configuration: `chain=testnet4`,
`server=1`, `prune=30000`, `blockfilterindex=1`, `dbcache=300`, `maxmempool=50`, `listen=0`,
`disablewallet=0`, `rpccookieperms=group`, `rpccookiefile=/run/bitcoin-testnet4/rpc.cookie`; under
`[testnet4]`: `rpcbind=127.0.0.1`, `rpcallowip=127.0.0.1` (fact 14). Unit `bitcoind-testnet4.service`,
as the mainnet `bitcoind.service` plus `RuntimeDirectory=bitcoin-testnet4`, `RuntimeDirectoryMode=0750`.
An hourly timer runs `node_measure.py` into `/var/log/fbx-node-testnet4/measure.jsonl`, shipped to
`fbx-pilot-cert-node-measure`. "Synced" is `check/bitcoin_synced.py --chain testnet4`: 1p section
7's rules for testnet4, with the explorers' testnet4 routes and at least 4 connections.

**Destroyed at the mainnet cutover**; the data volume (the wallet) only on the owner's word (Q6).

## 4. The mainnet instance is never targeted

- **Its own module.** All of it lives in a new Terraform module, `deploy/pilot-cert/terraform`
  (state key `fbx-pilot/cert-custody.tfstate`, the pilot state bucket and lock table). The module
  reads the exchange's group, subnet and SNS topic by data source. It never reads or writes the
  node module's resources.
- **Every plan is checked by id.** `check/pilot_cert_plan.py` reads `tf.sh show -json`. It fails on
  a resource change whose before or after holds `i-011bee10bcf21df2a`, `vol-0f0ed20744403daa4`,
  `vol-0c6a3fa453d1ca42c`, `sg-0ea24d29a70adb1f7`, `vpc-04009861869db1b8c`,
  `subnet-0977919a4dcb0a936` or the role or profile `fbx-pilot-custody`. It also fails on an
  address outside the module's list, and on a first apply with any action but `create`. Every
  update or delete must show the prior object's real id, equal to the id this state holds at
  that address, and that the object is this module's own: its `fbx-part=cert-custody` tag, or
  for an untaggable resource its parent ids (the role name, this state's instance and volume,
  its two log groups). A parent name alone never passes; a missing id, an id the state does not
  hold there, or an address the state does not hold is an unknown identity, and fails. `tf.sh`
  runs only `init`, `plan` (to its saved file, or `-destroy` to its saved destroy file), `apply`
  of a saved file, `show`, `output`, `state list` and `state show` (build 4: `plan` and `apply` with
  `-input=false`, so a missing variable fails at once, fact 31); never `import`, `state mv`
  or `state rm`. It refuses (exit 2, before anything runs) a caller environment holding
  `TF_CLI_ARGS` or any `TF_CLI_ARGS_*`, and runs Terraform under `env -i` with a fixed list of
  variables. Its `apply` copies the saved file into a fresh owner-only (0700) directory, runs the
  plan check on that copy, and applies that same copy if the check passes and the copy's SHA-256
  is unchanged, so a saved file swapped after the copy changes nothing (code review round 1,
  findings 2 and 4; round 2, findings 2, 4 and new 2).
- **Every SSM target is checked by id.** `deploy/pilot-cert/play.sh` takes the instance id from
  this module's output alone. It refuses `i-011bee10bcf21df2a` by literal. It requires
  `describe-instances` to give the tag `Name=fbx-pilot-cert-custody` and the subnet
  `subnet-037f5520da25bd279` before it opens a session. It takes no argument but `--check`.
  It refuses (exit 2, before anything runs) a caller environment holding any `ANSIBLE_*`
  variable, and runs Ansible under `env -i` with a fixed list of variables and `ANSIBLE_CONFIG`
  set to the repo's `deploy/pilot-cert/ansible/ansible.cfg`. The play's first tasks read the
  host's own instance id from instance metadata (IMDSv2) and stop before any change unless it
  is that id and not a mainnet id; they are tagged `always`, so a run limited by tags still
  meets them. Its one formatting task opens the by-id link once on a file descriptor and does
  the serial read (`udevadm info` on `/sys/dev/block/MAJOR:MINOR` of that descriptor), the
  emptiness check (`blkid -p`, `lsblk`) and `mkfs.ext4` through `/proc/self/fd/N`, so a device
  node replaced after the checks is never the one formatted (spike 14) (code review round 1,
  findings 1 and 3; round 2, findings 1, 3 and new 1). The exchange play keeps 1x's host.
- **M.1, read-only, before W1 and after W11.** `check/mainnet_node_readonly.py` uses AWS reads only,
  with no session to the instance. It compares `describe-instances` for `i-011bee10bcf21df2a` (state
  `running`, `LaunchTime` unchanged) and `describe-volumes` for both mainnet volumes (same
  attachments). It needs an hourly line in `fbx-pilot-node-measure` across the window, with `chain`
  `main`, `initialblockdownload` false and `blocks` rising. Both node alarms must be `OK`. This
  shows the node kept running and syncing. It cannot see a restart shorter than an hour, which is
  why the two checks above make sure no step can reach the instance.
  As built (build 2, review round 1): `--since` takes the W0 time (Unix seconds or UTC ISO). It
  refuses credentials of any account but 688090942172 and makes four reads in `us-east-1`, each
  exit status checked: `describe-instances` of the mainnet id, `describe-volumes` of both volumes,
  `logs filter-log-events` on `fbx-pilot-node-measure` from an hour and a half before `--since`,
  and `describe-alarms` of `fbx-pilot-node-disk` and `fbx-pilot-node-measure-missing`. Its rules,
  each with a break in `check/mainnet_node_readonly_selftest.py`: the answer is the mainnet id and
  `running`; `LaunchTime` is before `--since`; each volume has one attachment, to that id,
  `attached`, with `AttachTime` before `--since`; no gap over 5,400 s between `--since`, the
  measure lines and now; every line has `chain` `main` and `initialblockdownload` false; `blocks`
  never falls and ends above where it began; both alarms are `OK`. Review round 2 narrowed what
  it claims: its pass line says the instance and both volumes are unchanged in AWS's view, the node
  ran and synced, and that no step of this rollout targets these ids (that last part is proven by
  `pilot_cert_plan.py` and `play.sh`, T.6 and N.4, not by M.1's reads). It does not say the node is
  untouched: a configuration change that leaves the node running and syncing is not seen. The
  self-test's answers are spike 17's real read-only answers
  (`check/fixtures/mainnet_node_readonly_answers.json`).
  **Build 4 (finding 1): the W0 baseline is a window before W0.** At W0, `--since <W0>` judges an
  empty window and fails by construction (rollout c1-20261126). The baseline is `--baseline <W0>`:
  the window is the **3 h before W0** (10,800 s, so the hourly line lands in it two or three times
  and "rising" has two points), every rule as above with that start. After W11, M.1 is
  `--since <W0>`, unchanged. `--since` and `--baseline` are one or the other, never both.
  Review round 1 (finding 5): the baseline window **ends at W0**: the log read stops at W0, lines
  after W0 are not counted, and the last gap is judged against W0, not against now.

## 5. The custody service

**Dependencies, not built here:** fbx-custody slices 1-4 merged (main has only slice 5); the
pilot-flag setting `FBX_BITCOIN_PILOT=1`, so the binary uses `connect_pilot`, opening the
operator's encrypted wallet and creating none (fact 19; now in fbx-custody); the image's trust
(fact 25: no CA store in the image, so the node URL is `http` only); the `lease held`
line, printed at least once a minute while held (fact 19; now in fbx-custody); a `Dockerfile` on fbx-exchange's pinned base images
(`Dockerfile:1`, `:10`); the certification journal launched with plan 1z section 5's file (gap
map item 9).

**Image.** `deploy/pilot-cert/push-custody-image.sh <fbx-custody checkout> <commit>` (build 4:
the checkout is named, since the image is built from fbx-custody, not this repo) refuses any
account but 688090942172 before anything else, as `deploy/aws/push-images.sh pilot` does, puts that
commit into a fresh detached worktree under `mktemp -d`, builds it with fbx-custody's own
`Dockerfile`, pushes `fbx-custody:<commit>` to the new `IMMUTABLE` repository `fbx-custody` in
us-east-1 (a tag already there is not pushed again) and prints the digest from `describe-images`,
the only image value the play takes; an answer that is not `sha256:` and 64 hex digits fails.
Review round 1 (finding 1): the checkout must be fbx-custody (its `origin` is
`github.com/rahulgurjar1983/fbx-custody`), clean, and the commit on its `origin/main` (the
operator fetches first; the script does not). The image carries the label
`org.opencontainers.image.revision=<commit>`. A tag already in ECR is accepted only when the
pulled image's revision label is that commit and its digest is the one `describe-images` gives;
otherwise the script refuses, never overwrites, never prints it. `deploy/aws/push-images.sh` has
the same hole (an existing tag is taken as is). Ruling (r1b): the same rule applies there in this
PR, with its own failing check: its build adds the revision label to the four images through a
Compose file under its `mktemp -d`, and a tag already in ECR is pulled by its `describe-images`
digest and accepted only when its label is the commit. A tag found absent is told from a failed
read by `ImageNotFoundException`; any other error of `describe-images` stops the script.

**Settings** (`/etc/fbx-custody/service.env`, root 0644, no secret): `FBX_CUSTODY_JOURNAL` (the
launch hash from `GET journal`); `FBX_CUSTODY_INTERNAL_URL=https://172.31.33.120:9443`;
`FBX_CUSTODY_CA=/etc/fbx-custody/tls/server-ca.pem` (the server CA alone); `FBX_CUSTODY_CERT`,
`FBX_CUSTODY_KEY` (`client.pem`, `client.key` there); `FBX_CUSTODY_RAILS=BTC/bitcoin-testnet4`;
`FBX_BITCOIN_RPC_URL=http://127.0.0.1:48332` (`http` only, fact 25); `FBX_BITCOIN_RPC_COOKIE=/run/bitcoin-testnet4/rpc.cookie`;
`FBX_BITCOIN_WALLET=fbx-pilot-testnet4`; `FBX_BITCOIN_PASSPHRASE_FILE=/run/fbx-custody/passphrase`;
`FBX_BITCOIN_PILOT=1` (3a-3's pilot flag: the service opens the operator's encrypted wallet and
creates none); `FBX_BITCOIN_FEE_CAP=5000`; `FBX_CUSTODY_WATCH_BLOCKS=144`.

**The unit** `fbx-custody.service` (`Requires=`/`After=` `docker.service`, `bitcoind-testnet4.service`):
1. `ExecStartPre=` first removes a leftover `fbx-custody` container (fact 24; a container that
   cannot be removed fails the start), then runs `install -d -o fbx-custody -g fbx-custody -m 0700
   /run/fbx-custody` as root (finding 6), then reads the SSM parameter into
   `/run/fbx-custody/passphrase` (0400) with the pinned AWS CLI that W4's node play installs at
   `/usr/local/lib/fbx/aws-cli` (fact 23).
2. While the service is not running it checks the passphrase: `walletpassphrase 1` from stdin,
   `walletlock`, `unlocked_until` 0. A wrong one fails the start, and the health alarm pages.
3. `ExecStart=docker run --rm --init --name fbx-custody --pull never --network host --read-only --cap-drop ALL
   --security-opt no-new-privileges --user <fbx-custody uid>:<gid> --group-add <bitcoin-testnet4 gid>
   --env-file /etc/fbx-custody/service.env` with read-only mounts of `/etc/fbx-custody/tls`,
   `/run/fbx-custody` and `/run/bitcoin-testnet4`, and the image `<registry>/fbx-custody@sha256:<digest>`.
   Its output is appended to `/var/log/fbx-custody/service.log`, shipped to
   `fbx-pilot-cert-custody-service` (kept 30 days).
4. `ExecStopPost=` removes the passphrase file, then a leftover `fbx-custody` container (fact 24).
   `Restart=on-failure`, `RestartSec=30`.

Host network keeps the node's RPC on loopback (3a-3 refuses another host, `lib.rs:266-271`).

**Secrets and modes.**

| Secret | Made | Lives | Mode, owner |
|---|---|---|---|
| Wallet passphrase | `openssl rand -hex 32` on the build machine, piped to `aws ssm put-parameter --type SecureString --value file:///dev/stdin` (spike S-2) | SSM `/fbx-pilot/cert/testnet4-wallet-passphrase`; `/run/fbx-custody/passphrase` while running | 0400 `fbx-custody` |
| Custody client key | `openssl genpkey` P-256 on the cert custody instance; only the CSR leaves | `/etc/fbx-custody/tls/client.key` | 0400 `fbx-custody` |
| Server key | on the exchange host; only the CSR leaves | `/opt/fbx/state/secrets/tls/internal.key` | 0400 `fbx` (fact 17) |
| Server cert, custody CA, operator CA, exchange side | the build machine | `/opt/fbx/state/secrets/tls/` | 0400 `fbx` (the exchange refuses group bits even on a CA); W5's gate reads all of them (build 5, T5.1) |
| Launch terms | `deploy/aws/launch-terms.sh` on the build machine, public keys only (build 5) | `/opt/fbx/state/secrets/launch-terms.json`, written by plan 1x's play | 0400 `fbx` |
| Server CA, client cert, custody side | the build machine | `/etc/fbx-custody/tls/` | 0444 root |
| CA keys (server, custody, operator) | `deploy/pilot-cert/cert-ca.sh` | `~/.config/fbx/pilot-cert-ca/` (0700), keys 0600 | owner |
| Operator client key | the build machine | `~/.config/fbx/pilot-cert-operator.key` | 0600 |
| Backup age identity | `age-keygen` on the build machine (owner question 5) | `~/.config/fbx/pilot-cert-age.key` | 0600 |

`cert-ca.sh` issues P-256 leaves for one year: `CA:FALSE`, `digitalSignature`, `serverAuth` (SAN
`IP:172.31.33.120`, `IP:127.0.0.1`) or `clientAuth`. It prints each leaf's SPKI SHA-256, the
`FBX_*_LEAF_KEYS` form. It refuses a CSR whose key another leaf already has.

**Exchange side.** A new overlay, `deploy/aws/compose.pilot-custody.yaml`, comes after plan 1x's
six files. It adds `FBX_CUSTODY_LISTEN=0.0.0.0:9443`, `FBX_OPERATOR_LISTEN=0.0.0.0:9444`, both
CAs, both leaf-key lists, `FBX_INTERNAL_CERT`, `FBX_INTERNAL_KEY` and the
read-only `tls` mount (`/opt/fbx/state/secrets/tls` at `/run/fbx-tls`). Build 5: `FBX_LAUNCH_TERMS`
and the terms file move to plan 1x's base stack (section 16.2, gap 1). On `net` it
publishes `${FBX_PRIVATE_IP}:9443:9443` and `127.0.0.1:9444:9444`. The unit takes the seventh file
through a drop-in, `fbx-pilot.service.d/custody-listeners.conf`, as plan 1x's open-registration
break does: plan 1x's play writes it, with `/opt/fbx/custody.env` (`FBX_PRIVATE_IP` and both
leaf-key lists, public values), only when it is given `custody_listeners` (`private_ip`,
`custody_leaf_keys`, `operator_leaf_keys`), and removes it otherwise. Since review round 3, W6 runs only these custody tasks, in
`pilot-custody-overlay.yml` (section 7), and R6 restores W6's journaled files instead of a play. It refuses `custody_listeners` with
`invites_enforced=false`, since both drop-ins set `ExecStart`. W6's entry point is
`deploy/aws/pilot-play.sh <commit> custody_leaf_keys=<hex>[,<hex>]... operator_leaf_keys=<hex>[,<hex>]...`
(build 2, review round 1): both lists or neither, each of 64-hex SPKI digests; it takes
`private_ip` from `describe-instances` of the one running exchange host and refuses one outside
`172.31.0.0/16`; it refuses either list with `invites_enforced=false`; each refusal comes before
any call. It follows `deploy/pilot-cert/play.sh`'s controlled environment: a caller environment
holding any `ANSIBLE_*` variable is refused (exit 2) before any call, and Ansible runs under
`env -i` with a fixed list of variables and `ANSIBLE_CONFIG` set to the new
`deploy/aws/ansible/ansible.cfg` (host key checking and pipelining, which it used to export).

| Port | On | From | Expected |
|---|---|---|---|
| 9443 | `172.31.33.120` | the cert custody instance with the custody leaf | TLS 1.3; 200 on `GET /internal/v1/journal` |
| 9443, 9444 | the public address | anywhere | no connection |
| 9444 | host loopback | the operator through `ssh -L` (plan 1x's port 22 exception), operator leaf | accepted; refused with the custody leaf |
| any | the cert custody instance | the exchange host, the internet | refused (no ingress) |

Plan 1x's check 5.7 reads the exchange host's listeners. Before W6 nothing listens on 9443, and a
9443 listener outside loopback fails 5.7. After W6, 5.7 accepts the 9443 listener only on the
private address (`PrivateIpAddress` from `describe-instances`), and only when the 9443 rule
above passed. 9444 stays on loopback, which 5.7 never counts (ruling 2026-11-28).

**The wallet**, an operator step and never the service: `deploy/pilot-cert/testnet4-wallet.sh`,
run on the cert custody instance once the node is synced. W4's node play installs it (at
`/usr/local/lib/fbx/testnet4-wallet.sh`) with the AWS CLI, since W7 runs before W10's custody
play (ruling, build 3). It journals each stage to
`/srv/bitcoin-testnet4/fbx-wallet-stages.jsonl` and to the rollout journal (finding 11):
0. **intent**: the journal gets an intent line with the host's Unix time, before any wallet call.
1. **created**: `bitcoin-cli -named -stdin createwallet wallet_name=fbx-pilot-testnet4
   descriptors=true load_on_startup=true`, with the passphrase from SSM on stdin (fact 15). Then,
   at once, the public descriptors' checksums (`listdescriptors false`) are journaled.
2. **labelled**: one `house` address (`getnewaddress house bech32`).
3. **recorded**: the birth height, the checksums and the house address, in
   `deploy/pilot-cert/evidence/testnet4-wallet.json` (public values only).
4. **backed up** (finding 4): **no `backupwallet` file**. The private descriptors go from the RPC
   straight into `age` over a pipe, so no plaintext is written to any disk. The script sets
   `set -o pipefail` and a `trap` that runs `walletlock` on any exit, opens the wallet with
   `-stdinwalletpassphrase walletpassphrase 30`, then runs `listdescriptors true 2>/dev/null | age
   -r <recipient> -o /srv/bitcoin-testnet4/backup/descriptors.age.new`; the journal line (the
   ciphertext's SHA-256 and the recipient) is written next, and only then is the file renamed to
   `descriptors.age` (code review round 1, build 3), so an existing backup is never replaced. Nothing is printed, and Session
   Manager keeps no transcript (fact 7). The ciphertext is fetched to
   `~/.config/fbx/pilot-cert-backup/`. Spike 11 ran exactly this. It exited 0, the wallet was
   locked again, and the output began `age-encryption.org/v1`. No file in either datadir, the
   output folder or `/tmp` held a `tprv` key; spike 11b's planted plaintext file was found by the
   same scan. The secret scan (S5.5) covers the backup path and `/tmp`.
5. **restore-verified**: on the build machine, a throwaway testnet4 node with `connect=0` gets a
   blank wallet. Its datadir is a fresh folder under `$XDG_RUNTIME_DIR` (else `/dev/shm`), and the
   drill refuses to start unless that folder is on `tmpfs` or `ramfs` (`stat -f -c %T`), so the
   unencrypted throwaway wallet never reaches a disk (code review round 1, build 3). `listdescriptors` gives an object with a `descriptors` list, and
   `importdescriptors` wants an array of requests, so one pipe does it in memory, with no file:
   `age -d`, then a filter that turns each entry into a request (`desc`, `timestamp` 0, and
   `active`, `internal` and `range` kept as given), then `bitcoin-cli -stdin importdescriptors`. The restored public descriptors, the house address (`ismine`)
   and the first 20 receive addresses must equal the live wallet's: indices 0-19 derived from the
   restored active receive descriptor, as an ordered list, equal to the evidence's list. Spike 11 did this: 8
   descriptors imported, all `success`; descriptors equal; house `ismine` true; 20 addresses equal.
   A verified drill writes the restore evidence (`stage` `restore-verified`, the wallet, the chain,
   the ciphertext's SHA-256 and the wallet evidence's SHA-256) to the path it is given,
   `deploy/pilot-cert/evidence/testnet4-restore.json`; a failed drill writes none.

A rerun resumes at the first stage not journaled. It does so only if `listwalletdir` names the
wallet and its public checksums equal the journaled ones. **An intent line with no `created` line**
(a crash inside `createwallet`) adopts an existing wallet only if all three hold: it is
encrypted (`unlocked_until` present), it has no transactions (`txcount` 0), and its `birthtime` is
not before the intent's time. Spike 11 read `unlocked_until` 0, `txcount` 0 and `birthtime` equal
to the intent second on a fresh encrypted wallet. Anything else stops for the operator. W9 and W10
wait for stage 5.

**Resume checks the files too** (code review round 1, build 3). Every run, once `recorded` is
journaled, needs the evidence's SHA-256 to equal the journaled one, and once `backed_up` is
journaled, needs the backup's SHA-256 and the recipient to equal the journaled ones; anything else
stops for the operator. A backup with no `backed_up` line is never overwritten: the run stops. A
`descriptors.age.new` with no line is a crash before the journal and is made again; one whose
SHA-256 the line holds is a crash after it and is renamed. **The W10 gate:** `play.sh`'s custody
form refuses, before any call to the instance, unless the restore evidence names the wallet, its
`backup_sha256` equals the fetched `~/.config/fbx/pilot-cert-backup/descriptors.age` and its
`evidence_sha256` equals `deploy/pilot-cert/evidence/testnet4-wallet.json`; it passes both
hashes to the play, which refuses before any change unless the host's stages file holds all five
stages with those same hashes and the host's backup has that SHA-256. The gate stops a forgotten
or stale drill (a drill of another backup, another wallet evidence or another wallet, or none);
it does not stop a forged record. **Stated limit** (code review round 2, build 3): the restore
evidence is a plain JSON file of public hashes, so whoever can write it, the operator, could write
it without a drill, as the operator could also skip the gate; an authenticated attestation needs a
signing set-up this testnet-only pilot does not have. **Swap and core dumps** (code review round
2): the drill sets `ulimit -c 0` and checks it reads 0 before it decrypts, and refuses unless
`/proc/swaps` lists no device or the memory folder's mount carries `noswap` (spike 23: Linux 7.0's
`tmpfs` takes `noswap` inside the check's container). On a build machine with swap the operator
mounts one first: `sudo mount -t tmpfs -o noswap,size=512m,mode=0700,uid=$(id -u) tmpfs <dir>`,
then runs W8 with `XDG_RUNTIME_DIR=<dir>`. The drill copies the ciphertext once into its memory
folder (0600) and decrypts and hashes that same copy, so the proof names the bytes restored.
**Durable backup:** the backup's folder is made, then its parent synced; `descriptors.age.new` is
synced, then the folder, and only then is `backed_up` journaled; the folder is synced again after
the rename.

**House address.** On a test journal `house_address` is unsigned, through the operator listener
(`internal.rs:164-169`, `:883-897`). The operator posts the `house` address through the forwarded
9444; 3a-3 section 3 checks the backend's `house()` against it. Spike S-4 pins who posts it.

**Start order.** chrony → the data volume's mount → `bitcoind-testnet4` → Docker → `fbx-custody`.
The service waits for the exchange and its node by itself (3a-3 section 3).

**Health and pages.** `fbx-custody-health.timer` runs every minute and writes `{"healthy":1,
"cert_days":N}` only when all of these hold (finding 7):
- `fbx-custody` is active, and a `lease held` line is at most 90 s old (the periodic line, a
  dependency above);
- the node has at least 4 connections and `blocks` = `headers`;
- the node's tip is within 2 blocks of mempool.space's testnet4 tip, and its header time is under
  90 minutes old;
- both certificates have more than 30 days left.

Otherwise it writes `{"healthy":0,"cause":…}`.

**Signing readiness** (finding 7, part accepted). `fbx-custody-passphrase.timer` runs every 15
minutes and proves that the passphrase still opens the wallet. It sends the passphrase from
`/run/fbx-custody/passphrase` on stdin to `walletpassphrase 1`, then runs `walletlock`, and
`getwalletinfo` must show `unlocked_until` 0. It writes `{"unlock":1}`, or `{"unlock":0}` on any
non-zero exit; a 0, or no line for 30 minutes, pages (alarm `fbx-pilot-cert-unlock`). A failed
signature in a real withdrawal pages through the service's own `page` line, and E.4 checks that.
**Stated limit:** no standing non-spending signing probe. It needs a funded coin and a throwaway
transaction; with no coin it cannot run, a check that cannot run must fail, so it would page
falsely on an empty wallet. A probe during a signing call may lock the wallet under it; the service
abandons that call and plans again next pass (3a-3 section 7), one delayed attempt, never a wrong
one.

| Alarm (to `fbx-pilot-node-alarms`) | Fires when | Missing data |
|---|---|---|
| `fbx-pilot-cert-disk` | data volume at 70% or more | breaching |
| `fbx-pilot-cert-measure-missing` | no node measure line for 2 h | breaching |
| `fbx-pilot-cert-prune` | `pruneheight` at birth minus 4,320 (after W9) | breaching |
| `fbx-pilot-cert-health` | no `healthy` 1 for 5 min | breaching |
| `fbx-pilot-cert-page` | any `page rail=` line in 5 min | **not breaching**: a quiet service sends none (finding 8) |
| `fbx-pilot-cert-cert-expiry` | `cert_days` under 30 | breaching |
| `fbx-pilot-cert-unlock` | an `unlock` 0, or no `unlock` line for 30 min | breaching |

**Testnet artifacts never reach mainnet** (finding 3).
`deploy/pilot-cert/evidence/cert-artifacts.json` holds public values only and grows in stages
(round 2, new 1):
- **at W6**: the three CAs' and every leaf's SPKI SHA-256, and the journal's launch hash;
- **after W7**: the wallet's public descriptor checksums and its house address.

`check/cert_artifacts_absent.py` **computes, never searches for strings**. It parses every PEM
file the mainnet settings name (CA bundles, `FBX_INTERNAL_CERT`, client certificates) and hashes
each certificate's SPKI. It reads `FBX_*_LEAF_KEYS`. It takes the mainnet wallet's public
descriptors (`listdescriptors false`) with their checksums, and the journal's launch hash from `GET
journal`. It fails on any value equal to one in the inventory. **Mainnet blocker:** the mainnet
launch's pre-launch check (1p slice 9g) must run it and refuse on a match; this plan adds the item
to 1p section 16 when that slice lands. Checks C.7 and C.8 prove the refusal with the real
artifacts.

## 6. Slices

Each slice is two commits: the failing checks, then the code. "Red how" says how each check fails
without its code. Offline checks run in CI (`check/pilot_cert.sh`: a throwaway Ubuntu 24.04
container with the real Bitcoin Core 30.2 and Docker; `check/pilot_deploy.sh`). One README Verify
row per check family.

**Slice 1: Terraform** (`terraform test` on mock providers, as
`deploy/aws/terraform/pilot/tests/records.tftest.hcl`, plus the plan check on recorded plans).

| # | Check | Red how |
|---|---|---|
| T.1 | `cert_instance_is_t3a_small_standard_credits_no_ingress_in_the_exchange_subnet` | no module |
| T.2 | `cert_data_volume_is_its_own_encrypted_gp3_in_the_same_zone` | no volume |
| T.3 | `exchange_accepts_9443_only_from_the_cert_custody_group` | no rule |
| T.4 | `cert_role_pulls_only_fbx_custody_and_reads_only_its_passphrase` (offline: the role's Deny statements are exactly the four parameter reads with `NotResource` the passphrase alone and `ssm:DescribeParameters` on `*`, with no `NotAction` and no `Condition`, so dropping any of the five actions fails even where the managed policy grants it nothing today (PR #209 review round 1); live at W1: `simulate-principal-policy` allowed on those two, denied on another repository and on `/fbx-pilot/hot/*`) | no grant |
| T.5 | `page_alarm_ignores_missing_data_and_the_others_breach` | all breaching |
| T.6 | `cert_plan_check_refuses_every_mainnet_id_and_an_unlisted_address` (recorded plans naming each mainnet id, and an update on a first apply) | no script |

**Slice 2: the node play** (in the container; testnet4 with `connect=0` in `[testnet4]`).

| # | Check | Red how |
|---|---|---|
| N.1 | `node_listens_only_on_loopback_48332` | no play |
| N.2 | `cookie_is_group_readable_and_nothing_else_is` | the cookie 0600 |
| N.3 | `the_play_formats_only_the_volume_named_by_id` (two blank disks, one with the right by-id link; one disk with a file system; a missing link; two links: each refused before `mkfs`, except the one right case) | the play takes `/dev/sdf` |
| N.4 | `the_play_refuses_the_mainnet_instance_id` (`play.sh` with `i-011bee10bcf21df2a`, a wrong tag, a wrong subnet: each refused before any session) | no guard |
| N.5 | `a_second_run_changes_nothing` | not idempotent |
| N.7 | `the_node_play_installs_the_pinned_aws_cli` (build 3 ruling: the AWS CLI 2.40.0 at `/usr/local/lib/fbx/aws-cli`, its zip checked by SHA-256, a zip of another SHA-256 refused before it is unpacked; the wallet script and Ubuntu's `age` package, which the same play installs, are proven by S5.6 and S5.7, which run them) | the custody play installs them (N.6 is as built: the play refuses a host whose metadata names another instance) |
| N.8 | `node_play_answers_no_llmnr_or_mdns_and_restarts_only_systemd_resolved` (the stand-in installs `systemd-resolved` and plants a drop-in `00-image.conf` with `LLMNR=yes` and `MulticastDNS=yes`, an image that ships them on; after a first node play, the drop-in `10-fbx.conf` is removed and the play run again: before it something listens on 5355, after it nothing listens on 5355 or 5353, `10-fbx.conf` is `0644 root root` with both off, `systemd-resolved` has a new invocation id and `bitcoind-testnet4` and `docker` keep theirs) | the node play without the import |

**Slice 3: CA and mutual TLS, with the real binaries** (`check/pilot_custody_tls.py`, in
fbx-exchange CI with `check/test_env.sh`).

| # | Check | Red how |
|---|---|---|
| C.1 | `openssl_leaves_reach_the_custody_listener` | no script |
| C.2 | `each_leaf_is_refused_on_the_other_listener` | one CA for both |
| C.3 | `an_unlisted_leaf_of_the_right_ca_is_refused` | the digest not printed |
| C.4 | `a_group_readable_ca_or_key_stops_the_exchange` | the play writes 0440 |
| C.5 | `the_custody_binary_trusts_only_the_server_ca`: not built here; proposed for fbx-custody's CI, which already builds this exchange at a pinned commit (owner ruling pending) | one CA for both |
| C.6 | `cert_ca_refuses_a_reused_key_and_prints_no_private_key` | no guard |
| C.7 | `an_exchange_with_another_custody_ca_refuses_the_cert_phase_leaf` (the real leaf and CA of W6, against an exchange given a fresh CA) | the inventory's CA reused |
| C.8 | `cert_artifacts_absent_refuses_each_listed_value` (settings that name the real cert-phase PEM files under new names with no hash text in them, a wallet holding the real public descriptors, a journal answering the real launch hash: each refused; fresh ones pass) | a string search passes the renamed PEM |

Slice 3 as built (build 2). `deploy/pilot-cert/cert-ca.sh` takes `init` (three P-256 CAs in
`${FBX_PILOT_CONFIG:-~/.config/fbx}/pilot-cert-ca`, 0700, keys 0600; never over an existing one),
`sign server|custody|operator <csr> <out>`, `ca <role> <out>` and `inventory <out>`. It writes
every certificate it hands out at 0400, the mode the hosts keep, so C.4's red is "cert-ca.sh
writes 0440"; no play writes these files in slice 3. `check/cert_artifacts_absent.py` takes
`--inventory`, `--settings` (KEY=VALUE files), `--descriptors` (a `listdescriptors false`
answer) and `--journal` (a `GET /internal/v1/journal` answer). It hashes the SPKI of every
certificate and private key in each file a setting names, reads every `*_LEAF_KEYS` list, computes
each descriptor's BIP-380 checksum and refuses one that differs from the given one (spike 15:
`getdescriptorinfo` gives `8fhd9pwu` for the BIP's example, as the script does), and compares the
launch hash. A setting naming a file it cannot read is an unknown and fails. The inventory's keys
are `spki_sha256`, `launch` and `descriptor_checksums`. Code review round 1 (build 2): a value
naming a file, absolute or relative (relative to the settings file's folder), is read whatever its
setting's name; certificates and private keys are parsed as PEM (any `PRIVATE KEY` label, and
`PUBLIC KEY`) or as DER; a file that yields no key fails when its setting's name ends in `_CA`,
`_CERT` or `_KEY` (the settings that must hold one), and a file under any other name that yields a
key is compared too. The inventory must hold all three lists, each non-empty and well formed
(`spki_sha256` and `launch` 64 hex digits, `descriptor_checksums` 8 BIP-380 checksum characters),
else the gate fails before it compares. `check/cert_artifacts_absent_selftest.py` proves this
offline with keys it makes (DER, relative paths, an encrypted key, an empty or partial
inventory), with no exchange. **Stated limit:** the house address is not
compared, since no mainnet setting names one. Offline, C.7's "real leaf and CA of W6" are the ones
cert-ca.sh makes in the run, and C.8's wallets are the recorded `listdescriptors false` answers of
two throwaway testnet4 wallets (spike 15, `check/fixtures/pilot_*_wallet_descriptors.json`),
since the CI host has no Bitcoin Core outside the slice 2 container.

**Slice 4: compose overlay.** K.1 `custody_overlay_keeps_plan_1x_settings_and_adds_both_listeners`
(merged model; red: `!override` drops keys). K.2 `net_publishes_9443_on_the_private_address_and_9444_on_loopback_only`
(red: `0.0.0.0:9443`). K.3 `the_unit_merges_the_seven_files_in_order` (red: six).

**Slice 5: the custody play, unit, wallet and health** (in the container with Docker, the real
image, the local exchange test environment and a regtest node in place of testnet4).

| # | Check | Red how |
|---|---|---|
| S5.1 | `the_unit_starts_the_image_by_digest_and_says_lease_held` | no unit |
| S5.2 | `the_container_user_reads_the_passphrase_and_cookie_and_nothing_else` (`docker inspect` `User`; `/proc/<pid>/status` `Uid` and `Groups`; reads succeed; `/etc/fbx-custody/tls/client.key` readable, others not) | `RuntimeDirectory` left root's |
| S5.3 | `passphrase_exists_only_while_the_service_runs` | no `ExecStopPost` |
| S5.4 | `a_wrong_passphrase_fails_the_start` | no check before start |
| S5.5 | `no_secret_in_argv_environ_inspect_logs_or_backup_output` (`check/pilot_secret_paths.py` extended with a seeded passphrase and private descriptor: `/proc/*/cmdline`, `/proc/*/environ`, `docker inspect`, the service log, `journalctl`, the play log, the wallet script's output, the backup folder and `/tmp`; it plants a known private descriptor first and must find it) | the passphrase as an env value; a `backupwallet` file |
| S5.6 | `wallet_stages_resume_and_stop_as_stated` (killed after each stage, then rerun; intent without `created`: a fresh encrypted empty wallet is adopted, while one unencrypted, one with a transaction and one born before the intent each stop; changed checksums stop; review round 1: the backup deleted, the backup changed, the evidence changed, an unjournaled backup, a kill on either side of the backup's journal line, and a rerun with another recipient) | no stages; no hash check on resume; the backup written before its line |
| S5.7 | `the_backup_restores_the_same_addresses` (review round 1: no private key text or key bytes in any file a disk-backed file system took during or after the drill; a datadir not on `tmpfs` refused; evidence with duplicated, reordered or substituted addresses refused; the restore evidence written only on success; the custody play refuses restore evidence of another backup before any change) | no restore drill; the datadir in `/tmp`; ownership alone |
| S5.8 | `health_is_zero_for_each_cause` (unit stopped; exchange gone; a stale lease line; node with `setnetworkactive false`; a stale tip from a stub explorer; a certificate 29 days from expiry) | `blocks = headers` alone |
| S5.9 | `page_alarm_stays_ok_when_quiet_and_fires_on_a_page` (on mock data in `terraform test`, and live in slice 7) | missing data breaching |
| S5.10 | `unlock_probe_fails_on_a_wrong_passphrase_and_leaves_the_wallet_locked` | no timer |
| S5.11 | `rollback_touches_only_what_this_rollout_made` (`check/pilot_cert_rollout_selftest.py` on a container host: a unit, a file and a secret file present before W4 to W10 are left or restored byte for byte; a partial rerun does the same; S5.11b-g: a cut journal, W6's play scope, a crash then another actor, a later edit, forged lines, `clean`, review round 3; S5.11h-j: a `restored` line without the host's proof and no W step after removed backups, a held lock and a change between the read and the write, a `systemctl` answer outside fact 28; S5.11k-l: the plays of W4 and W10 write only journaled or reported objects; review round 4) | rollback by name; each round 3 and round 4 rule removed alone |

**Slice 6: the smoke** (`check/pilot_custody_smoke.py <origin>`, from the build machine). It uses
plan 1x's smoke identities and a funder wallet `fbx-smoke-funder` on the testnet4 node (not
encrypted, never the custody wallet), filled by the operator from a public faucet. Times are bounds
that fail, never retries. Each check has a self-test against recorded answers and a break, run once
in slice 7 before testers.

| # | Check | Break → red line |
|---|---|---|
| E.1 | `house_address_is_shown_and_journaled` (one `house` label; equals the journaled address) | a second label → `FAIL E.1: 2 house addresses` |
| E.2 | `deposit_address_belongs_to_the_custody_wallet` (`getaddressinfo` `ismine` true) | another wallet → `FAIL E.2` |
| E.3 | `deposit_is_credited_at_6_confirmations_not_before` (20,000 sat; pending at 1-5 with the balance unchanged; credited once within 60 min of the 6th) | service stopped → `FAIL E.3: not credited` |
| E.4 | `withdrawal_reaches_completed_paying_exactly` (a session-made withdraw key from the build machine's `/32`; 12,000 sat; pays exactly that, fee at most 5,000, change to the house) | fee cap 1 → `FAIL E.4: not sent in 30 min`; the operator changes the wallet's passphrase on the node while the service runs (`walletpassphrasechange`, both read from stdin), so the passphrase the service holds in memory is wrong at its next real signing call → within 10 minutes the service prints its `page` line for the failed signature, the page alarm goes to `ALARM` (read with `describe-alarms`), and nothing is sent → `FAIL E.4: sign failure paged, not sent`; the operator changes the passphrase back, the alarm returns to `OK`, then a full green run. Editing the runtime file would not do: the service read it at start, and a restart with a wrong file is refused by the pre-start check |
| E.5 | `exchange_restart_keeps_one_credit` (`systemctl restart fbx-pilot` at 2-4 confirmations; `lease lost`, then `lease held` within 120 s; one credit) | any double or missing credit fails |
| E.6 | `custody_restart_during_a_withdrawal_pays_once` (a custody restart while the withdrawal is `sending` ends in exactly one payment; the line says which side of the broadcast it tested; `lease standby` then `lease held` within 60 s) | `FAIL E.6: 2 sends` |
| E.7 | `node_restart_pages_and_recovers` (a `cause=node` page and the page alarm; healthy again within 15 min) | `FAIL E.7: no page` |
| E.8 | `reconciliation_is_clean` (3a-3 slice 4's record shows no difference; the wallet's change since the run's start equals deposits minus withdrawals minus fees, from `getbalances` and `gettransaction`) | an unjournaled send to the house → `FAIL E.8` |
| E.9 | `network_bounds_match_the_plan` (section 5's port table from each source; both groups by `describe-security-groups`) | a rule tcp 9443 from the operator's `/32` → `FAIL E.9` |
| E.10 | `mainnet_instance_and_volumes_unchanged_and_node_syncing` (M.1 over the whole rollout) | none needed |

Slice 6 as built (build 2). Each E check is a judge in `check/pilot_custody_smoke.py` over the
answers the live run gathers; `check/pilot_custody_smoke_selftest.py` runs every judge on recorded
answers (spike 16: a local Core 30.2 regtest node's `getaddressesbylabel`, `getaddressinfo`,
`gettransaction` and `getbalances`, and read-only `describe-security-groups` and
`describe-alarms`, sanitized, in `check/fixtures/pilot_custody_smoke_answers.json`) and on each
break, which must give its red line. The live run needs, besides the origin: `--reconciliation`
(3a-3 slice 4's record's differences for the run, a JSON list, since that record's form is
fbx-custody's), `FBX_W0_TIME` for M.1, the session-made withdraw key from S-5 at
`~/.config/fbx/pilot-cert-smoke-withdraw.key` (the `fbx_request.py` key form), the operator leaf
at `~/.config/fbx/pilot-cert-operator.pem` and `.key`, and slice 5's health lines at
`/var/log/fbx-custody/health.jsonl`. It reads the cert custody group from the instance itself
(exactly one group, `fbx-pilot-cert-custody`). Service lines and their times come from
`logs filter-log-events` on `fbx-pilot-cert-custody-service`, and the page alarm's states from
`describe-alarm-history`. **Port table change:** the custody leaf never leaves the cert custody
instance, so E.9 tries it from there against `172.31.33.120:9444` and wants no connection (9444
is published on loopback alone); its refusal on the operator listener is C.2's offline proof.
Code review round 1 (build 2), each with a self-test break:
- **E.1** reads the journaled house address from the running exchange: `GET
  /internal/v1/rail_state?rail=BTC/bitcoin-testnet4` (its `house.address`), asked from the cert
  custody instance with the custody leaf, since the operator listener has only its four `POST`
  routes (`internal.rs:164-169`) and a `POST house_address` would write. No evidence file.
- **E.3** needs the balance (`btc_available`, satoshis) to rise by exactly 20,000 at the credit,
  and the credited record's `amount` to be 20,000 sat.
- **E.6** (review round 2: the claim narrowed) proves that a custody restart during a withdrawal
  ends in exactly one payment, not recovery at the prepared boundary: a deployed service has no
  pause hook, so the smoke cannot hold it there. That boundary is proven in fbx-custody's
  `kill_at_every_point_pays_once`. When the withdrawal's public state is `sending` (polled each
  second), the smoke runs `systemctl stop fbx-custody` and waits until `systemctl is-active`
  answers `inactive`. At that moment it reads the attempts' journaled txids
  (`GET /internal/v1/withdrawals` on the custody listener) and asks the node about each:
  `getmempoolentry`, and the wallet's `gettransaction`. Not found in both (RPC error -5) for every
  txid is `before_broadcast`; found in either for any is `after_broadcast`; no journaled txid,
  or any other answer, is unknown and fails `FAIL E.6: the broadcast side is unknown`. It then
  starts the unit. Both sides pass when exactly one send results, and the line ends
  `(tested: before_broadcast)` or `(tested: after_broadcast)`. A withdrawal never seen `sending`
  fails `FAIL E.6: no restart during the withdrawal`. Review round 3 added three rules: once the unit is inactive the withdrawal's journaled state is read, and one already completed, failed or cancelled fails "the restart did not land during the withdrawal"; any unexpected node answer makes the side unknown even when another query found the transaction; the unit is started again in a `finally` path after any attempted stop, and the probe's failure is reported first.
- **E.8** takes `--reconciliation` as `{"at": <Unix seconds>, "differences": [...]}` (until 3a-3
  slice 4's record form is merged). The smoke reads it after the run's last transaction, waiting
  at most 3,600 s for a record whose `at` is later than every run transaction's `time` and
  `blocktime`; an older one fails.
- **E.9** counts every exchange-group rule whose port interval holds 9443 or 9444, or whose
  protocol is `-1`.
- **E.5, E.6, E.7** measure from the restart: the first lease line and `lease held` within the
  bound of the restart (E.6's restart is the unit's start after the stop), and E.7's `cause=node` page within 600 s of it. The periodic `lease held`
  line before the loss never counts.

**Not built here:** no live path of the smoke has run (slice 7).

**Slice 5 as built (build 3, steps 2 and 3).** `testnet4-wallet.sh create <aws> <region>
<parameter> <age recipient>` runs as root on the instance; `restore <descriptors.age> <age
identity> <evidence.json>` runs on the build machine. The stages file holds one JSON line per
stage (`intent` with the host's time and tip height, `created` with the sorted public checksums,
`labelled` with the house address, `recorded` with the evidence's SHA-256, `backed_up` with the
ciphertext's SHA-256); a file that is not a prefix of those five in order stops the run. After
the intent line the script waits for the next second before `createwallet`, so a fresh wallet's
`birthtime` is never before the intent. A rerun of `labelled` reuses a single existing `house`
label and stops on two. The evidence (`/srv/bitcoin-testnet4/fbx-wallet-evidence.json`, root
0600, since the node's group may read the cookie alone) holds the chain, the birth height (the
intent's height), the checksums, the public descriptors, the house address and the first 20
receive addresses of the active `wpkh` descriptor; the operator fetches it into
`deploy/pilot-cert/evidence/testnet4-wallet.json`. The restore drill starts its own throwaway
node with `-connect=0` on a free loopback port in a `mktemp -d` datadir it removes, imports with
the in-memory filter, and requires the public descriptors equal and the house and all 20
addresses `ismine`. `age` on the instance is Ubuntu 24.04's `age` package, installed by W4's
node play. S5.6 kills by journal: for each stage the stages file is cut back to the lines before
it while that stage's effects are kept (the worst crash), and the rerun must end with the same
house address, evidence and a locked wallet.

Health (`/usr/local/lib/fbx/custody-health`, every minute) judges in this order and writes the
first failing `cause`: `unit`, `lease` (no `lease held` line in `docker logs --since 90s
fbx-custody`, Docker's own timestamps, since the service log has none), `peers`, `sync`,
`explorer` (unreachable or not a number), `tip`, `stale_tip`, `cert` (`cert_days`, the smaller
of the client certificate's and the server CA's whole days left, is in every line it can read).
The unlock probe is `custody-passphrase probe`, every 15 minutes, writing
`/var/log/fbx-custody/unlock.jsonl`. The CloudWatch agent's second configuration
(`fbx-custody.json`, loaded with `append-config`) ships `service.log`, `health.jsonl` and
`unlock.jsonl` to `fbx-pilot-cert-custody-service`, where the healthy, cert-days, unlock and page
filters read; so `/var/log/fbx-custody` is 0750 `root:cwagent` and those files 0640 `root:cwagent`
(ruling, build 3 review round 1: custody logs are not world-readable; the agent runs as `cwagent`,
whose group the agent's package makes, fact 26; the play makes the group if it is missing, and the
health and probe units write with `UMask=0027`). S5.9 proves the agent's user reads each file
and another unprivileged user reads none; S5.5 proves they hold no secret. S5.8's "exchange gone"
passes on a stale lease or a stopped unit and prints which it saw (ruling). S5.8 runs four throwaway regtest peers on loopback
and a stub explorer; S5.9's offline half is the shipping configuration and the page filter's
term on the service group (T.5 holds its missing-data rule); its live half stays in slice 7.

**Slice 5 as built (build 3, step 4: S5.11).** `deploy/pilot-cert/rollout.sh <rollout id> W4 <commit> | W5 | W6 <commit> | W7 | W8 | W9 | W10 <commit> sha256:<digest> | rollback` covers W4-W10 and R10-R4 alone; W0-W3, W11 and R3-R1 are refused (exit 2) and stay by hand until slice 7. Each host step has a fixed list of objects (units, non-secret files, secret files) per host. On its first begin, the step's host part (`deploy/pilot-cert/rollout-host.py`, sent over SSH to `sudo -n python3 -I -`) journals each object's prior state: a unit's load state, enabled and active state; a file's mode, owner, group, SHA-256 and content (base64); a secret file's mode, owner, group and SHA-256, its bytes copied to `/root/fbx-rollout/<id>/<step>/` (0700, files 0400, never overwritten). A rerun keeps the first prior line, so a partial run then a rerun rolls back to the state before the first. Then an intent line names the objects, then the step writes, then its end line holds the exit. W5 makes each key on its host (reused on a rerun only when its SHA-256 is one this rollout journaled), signs it with `cert-ca.sh` (an issued certificate for the same key is reused) and makes the operator leaf on the build machine, refusing one it did not make. W10 also journals the TLS files, since the custody play changes the client key's owner and mode. Rollback stops units that were absent or inactive before, disables units that were absent before, removes files that were absent, rewrites changed files from the journal or the backup (checked by SHA-256), reloads systemd, puts each prior unit back to its enabled and active state, then compares every object with its prior line and stops for the operator on any difference; it runs every R step and exits 1 if any failed. R7 keeps and reports the wallet, its volume and backups and the evidence files. Review round 3 replaced the rollback rules of this paragraph with those in section 7 (journal rules, result lines, revert only the step's own result, W6 the overlay alone, `clean`). **Stated limits:** packages, the Bitcoin Core binaries, the AWS CLI tree, users, groups, directories and logs a step made are reported, not removed; the selftest's plays are stubs that write the listed objects on a real systemd host (the plays themselves are N.1-N.7 and S5.1-S5.10), and both hosts are one container.

**Slice 7: apply and run** (section 7, by the main session, after the owner's yes to the spend).

**Slice 7, rollout findings (build 4, rollout c1-20261126 stopped at W1).** Seven findings, each a
failing check then its code:

| # | Check | Red how |
|---|---|---|
| M.1b | `baseline_window_is_the_3_h_before_w0` (`check/mainnet_node_readonly_selftest.py`: the recorded answers judged with `--baseline` just after the last line pass; the same instant as `--since` fails as at W0) | no `--baseline` |
| T.7 | `every_security_group_description_is_in_ec2s_set` (`check/sg_descriptions.py` over every `.tf` under `deploy/`: each group's, nested rule's and rule resource's `description` is a literal string of at most 255 characters from fact 29's set; its self-test plants an apostrophe, 256 characters, a non-literal and a Unicode dash) | main.tf's apostrophe |
| T.4b | `cert_role_reads_only_its_own_parameter_with_the_managed_policy` (`check/iam_param_reads.py`: every role in the module's `terraform test` state, with every inline policy, attachment and inline block bound to it, the managed policy's pinned `v2` document from `check/fixtures/aws_managed_policies/`, evaluated for `ssm:GetParameter`, `GetParameters`, `GetParametersByPath`, `GetParameterHistory` and `DescribeParameters` on the passphrase, `/fbx-pilot/hot/…`, a sibling, a prefix, a path and another region: only `GetParameter`/`GetParameters` on the passphrase allowed; an attached policy with no pinned copy, or a matching statement with a `Condition`, is a refusal. `--live` with credentials also fails if AWS's default version or document differs from the pin) | no deny |
| W3 | `push_custody_image_pushes_one_digest_and_refuses_like_push_images` (`check/push_custody_image_selftest.sh`: another account refused before any call; a missing checkout, a non-commit or another argument count is usage; the build runs in a fresh worktree at the commit; a present tag is not pushed again; the printed digest is `describe-images`'s and a missing one fails) | no script |
| S-1 | `s1_gate_judges_sysstats_samples` (`check/s1_gate_selftest.py` on a real 5 s `sadf -j` recording: passes; a 16 s gap, 299 MiB, a swap-in, 61% used, the mount missing, an OOM line in the kernel log, no samples: each fails) | no judge |
| I.1 | `a_missing_variable_fails_at_once` (`check/pilot_cert.sh` and `check/pilot_deploy.sh`: `tf.sh plan` and `pilot-tf.sh plan` through a terraform shim that runs the real Terraform on a module with a variable left unset, stdin an open pipe, exit non-zero inside 60 s; and every `plan`/`apply` they run carries `-input=false`), and `check/runbook_tfvars.py`: every variable with no default is set by the wrapper or listed in the runbook's tfvars block | the prompt waits (exit 124); `exchange_ami` not listed |
| T.4b r1 | `param_reads_are_contained_by_pattern` (`check/iam_param_reads_selftest.py`: no sample ARNs; an Allow of a read on `parameter/secret`, a deny with a narrow exception, `ssm:*`, `Resource` `*` each fail with a witness ARN, a `NotAction` or `NotResource` Allow fails closed, a deny it cannot prove covers an Allow fails closed) | the seven probes |
| T.4b live | `live_role_is_the_module_role` (`check/iam_param_reads_selftest.py` on the recorded IAM answers of `fbx-pilot-cert-custody`, 2026-11-26: the rollout's role, without the deny, differs from the module and fails; the module's own set passes; an extra attachment, an extra inline policy, a permissions boundary each fail) | no `--live-role` |
| W3 r1 | `an_existing_tag_is_taken_only_with_its_commits_label` (`check/push_custody_image_selftest.sh`: an origin not fbx-custody, a dirty tree, a commit not on `origin/main` refused before Docker; a tag in ECR whose label is another commit, or no label, refused with no image line; a failed `describe-images` stops; the build carries the label) and the same for `push-images.sh` in `check/pilot_deploy.sh` | the tag taken as is |
| S-1 r1 | `s1_covers_the_sync_and_the_hour_after` (`check/s1_gate_selftest.py`: samples that start after `--sync-start` or end before the hour after `--sync-end`, one good sample, an empty kernel log, one that starts after the start or ends before the hour, an end before the start: each fails) | no coverage |
| S-1 r2 | `s1_judges_the_mount_from_the_nodes_start` (`check/s1_gate_selftest.py`: samples before `--sync-start` without the mount pass; a sample at or after `--sync-start` without it fails; samples that start after `--sync-start` still fail; a gap before the start still fails) | the mount required in every sample |
| P.1 | `the_plan_names_every_resource_kind_w1_makes` (`check/plan_w1_kinds.py`: section 7's W1 row and section 3 name each resource kind of `deploy/pilot-cert/terraform`, and `pilot_cert_plan.py`'s list equals the module's addresses) | no "key pair" |

## 7. AWS writes, rollout and rollback

**No spending write before the owner's yes** (owner question 1).

**Inputs (build 4, finding 6).** `~/.config/fbx/pilot-cert.tfvars` exists (empty before W9;
`wallet_birth_height` from W9); `~/.config/fbx/pilot-cert-ssh.pub` gives `ssh_public_key` (`tf.sh`
sets it); `cert_custody_ami` has its default. No other variable lacks a default, and
`check/runbook_tfvars.py` keeps it so. `tf.sh` runs `plan` and `apply` with `-input=false`, and
refuses a caller argument that names `-input` (review round 1, finding 7; `pilot-tf.sh` too, and
`deploy/pilot/tf.sh` passes `-input=false` the same way). `deploy/pilot-cert/rollout.sh
<rollout id> <step>` follows plan 1x's code-review rules:
- **Journal first.** Before each write it appends to `~/.config/fbx/pilot-cert-rollout-<id>.jsonl`
  (0600, no secrets) the **prior state** of every object the step may touch: absent, or present.
  A present non-secret file's **content** goes into the journal (base64); a present secret file
  is copied to a root-only backup path on its host, `/root/fbx-rollout/<id>/` (0700, files 0400),
  and the journal holds only that path and the file's SHA-256. A unit's prior state is journaled
  too: whether it exists, is enabled and is active. The step then appends an **intent** line with
  what it will make. Only then does it write, and it appends the result (ids, digests) and the
  exit code (finding 9).
- **Rollout journal rules (build 3, review round 3).** Each line is appended, then the journal file
  and its folder are synced (`sync FILE DIR`, fact 27) before the step may write. A journal with a
  line that is not a whole JSON record of this rollout is refused as its own failure ("not a
  whole record"), never read as "no prior". The objects of each step and host are a fixed list
  compiled into `deploy/pilot-cert/rollout-host.py`; the host part reads no path, unit or backup
  name from the journal: it validates the whole journal it is sent (every line's rollout, step,
  event and fields; exactly one prior line per step and host; its objects equal the list) and
  derives each backup path from the rollout id, step and object. After each run of a step, even a
  failed one, a **result** line holds each object's resulting state (a file's presence, SHA-256,
  mode, owner and group; a unit's existence, enabled and running state). A crash inside the step
  leaves no result line.
- **Rollout journal rules (build 3, review round 4).** Before any step the build machine checks
  the whole journal with the host's own rules (every line's rollout, step, event, fields and time;
  a malformed line is a refusal naming it). A `restored` line lets a later rollback skip that step
  and host only when it carries the host's verification digest (the SHA-256 of the rollout id,
  step, host and each object's compared state, as the host's answer gave it after it read every
  object back equal to its prior), that digest equals the one computed from the step's prior
  line, and no line of that W step follows it; otherwise the host is asked again. A `restored`
  line also records how many secret backups the host removed; once one is above 0, every W step
  of that rollout id is refused (its priors name backups that are gone): the operator starts a
  new rollout id. A `systemctl is-enabled` or `is-active` answer counts only as one of the
  word and exit pairs of fact 28; any other is a refusal. Each host call holds an exclusive
  `flock` on `/root/fbx-rollout.lock` (root's, 0600, opened without following links) for its
  whole run, so two rollouts cannot interleave; a held lock is a refusal. Just before it changes
  an object, rollback reads that object again (a file through the same directory descriptor it
  then writes or unlinks through; a unit by `systemctl`) and stops for the operator, the object
  untouched, if it differs from what it classified.
- **Limit (review round 4).** The host has one operator and no other deployer, so no lock is
  shared with other writers (an operator's editor, a package upgrade). Between the re-read and
  the rename or unlink there is still a window of a few system calls in which such a writer's
  change would be overwritten; the plan accepts it for this pilot.
- **Revert only the step's own result.** Rollback first reads every object: one equal to its
  prior is left; one equal to a journaled result of that step and host is put back; any other
  (a file another actor made after a crash, a unit someone else started, a later edit) stops that
  step for the operator before it touches anything. Files are written through a directory file
  descriptor: no symlinked path component, the temporary file made with `O_EXCL | O_NOFOLLOW`,
  the rename through that descriptor and the folder synced. Every `systemctl` call's exit status
  is checked; a failed stop, enable, disable, reload or restart fails the step and the step never
  says restored; a rerun restarts a unit whose earlier rollback failed. After a step is verified
  back, its backup files and empty folders under `/root/fbx-rollout/<id>/` are removed. After a
  completed rollout (W10 ended 0 and accepted) the operator removes every backup with
  `deploy/pilot-cert/rollout.sh <id> clean`, which refuses before that.
- **W6 is the overlay alone.** W6 runs `deploy/aws/ansible/pilot-custody-overlay.yml` through
  `pilot-play.sh <commit> overlay=custody custody_leaf_keys=… operator_leaf_keys=…`: the custody
  tasks of plan 1x's play (same text, checked) and the stack's restart, nothing else. S5.11 lists
  every object that play can write from the play itself (every task's module and target, the task
  names cross-checked with `ansible-playbook --list-tasks`) and fails on any outside W6's list,
  and runs that real play on its test host.
- **W4 and W10 play scope (build 3, review round 4).** The node play (W4) and the custody play
  (W10) also make objects the journal reports and does not remove: packages, the node's and the
  custody service's users, the agent's group, directories, downloads under `/var/cache/fbx`, the
  data volume's filesystem and `bitcoin.conf`, Bitcoin Core in `/usr/local/bin`, the AWS CLI, the
  custody image, the agent's merged configuration, the custody logs, Docker running,
  systemd-timesyncd masked and ssh restarted on its settings. `REPORTED` in
  `deploy/pilot-cert/rollout-host.py` lists them by step; R4 and R10 print that list as kept.
  S5.11k and S5.11l read every task of the play the step runs (module and target, templates
  rendered from the play's own variables, loops expanded; a command or shell task counts as a
  read only with `changed_when: false`, else the check's own table names what it writes), cross-
  check the task names with `ansible-playbook --list-tasks`, and fail on an object on neither
  list, on one on both, or on a listed one the play never writes. Limit: R4 and R10 leave these
  objects; a host that must lose them is rebuilt (R1 destroys the instance).
- **Build or buy (round 3).** Searched for a tool that journals and rolls back host files and
  units: etckeeper keeps `/etc` alone in git (secrets would enter its history; no `/opt`,
  `/usr/local` or unit state); Ansible has no host rollback (its rollback modules are for network
  devices). None fits; the journal stays hand-rolled.
- **Absent means a confirmed not-found.** Every AWS read checks its exit status.
- **Act only on what is proved.** Every R step, stopping and disabling units included, acts only
  on what the journal shows this rollout made or changed. It deletes an object only if the journal
  shows it absent before **and** (for AWS objects) this module's `state list` holds it. A changed
  pre-existing file is restored from the journal or the backup path, and its SHA-256 checked. A
  pre-existing unit goes back to its journaled enabled and active state.
- **Stop when unclear.** An intent line with no result means a crash mid-write: an object that
  differs from its prior is not accounted for, so that step stops for the operator.
- **Keep one, clean the rest.** When one object must be kept (the wallet, its volume, the
  passphrase, a pushed image a later rollout uses), rollback reports it and goes on with every
  independent clean-up. It never stops before the listener, the 9443 rule and the instance are
  gone (finding 10).

| Step | Write | Gate before the next | Monthly cost |
|---|---|---|---|
| W0 | none: M.1 baseline, `mainnet_node_readonly.py --baseline <W0>` (the 3 h before W0, section 4); the owner's yes recorded | journal line | 0 |
| W1 | `deploy/pilot-cert/tf.sh plan`, then `apply`: group, 9443 rule, role and profile, key pair, instance, data volume and attachment, ECR repository, two log groups, filters, six alarms | `check/pilot_cert_plan.py` passes; `python3 -I check/iam_param_reads.py --live --live-role fbx-pilot-cert-custody deploy/pilot-cert/terraform` (the pin is AWS's default version; the deployed role's policies are the module's and pass); T.4 live; `plan -detailed-exitcode` exit 0 after | section 7 table |
| W2 | `aws ssm put-parameter` of the passphrase | `describe-parameters`: version 1, `SecureString` | 0 |
| W3 | `push-custody-image.sh <fbx-custody checkout> <commit>` | the digest from `describe-images` | 0.02 |
| W4 | `ls -l /dev/disk/by-id` read over Session Manager first, recorded (the device names the play's link rule accepts: the volume's link and any `_1` alias of the same device); S-1's sampler started before the node (section 8); then `play.sh` node part: volume by id (N.3), node, timer, agent, the AWS CLI 2.40.0 pinned by SHA-256 (fact 23), the wallet script, and LLMNR and mDNS off (the play itself fails if anything listens on 5355 or 5353) | N.1-N.8; then the sync and gate S-1 | 0 |
| W5 | client and server keys made on each host; CSRs fetched; `cert-ca.sh` signs; certificates installed (finding 5) | SPKI digests journaled; each key 0400 on its host | 0 |
| W6 | the custody overlay play alone on the exchange host (`pilot-play.sh <commit> overlay=custody …`) | K.1-K.3; then `curl --cert` from the cert custody instance gives 200 on `GET /internal/v1/journal`; certificate inventory written | 0 |
| W7 | `testnet4-wallet.sh` stages 0-4 | the evidence file; one `house` label; `unlocked_until` 0; wallet fields added to the inventory | 0 |
| W8 | stage 5, the restore drill (build machine), its datadir on `tmpfs` | descriptors and the ordered addresses equal; `evidence/testnet4-restore.json` written | 0 |
| W9 | `tf.sh` apply of the prune alarm with the birth height | plan check | 0.10 |
| W10 | `play.sh <commit> custody sha256:<digest>`: it refuses without restore evidence for the fetched backup and the wallet evidence (stage 5), and the play refuses unless the host's stages file holds those hashes; it takes the journal's launch hash from the inventory file (`evidence/cert-artifacts.json`, `launch`), and the play asks `GET /internal/v1/journal` with the client leaf and stops before the unit unless the exchange answers that hash; the house address call | `lease held` fresh; `fbx-pilot-cert-health` `OK` | 0 |
| W11 | the smoke twice, the breaks once before testers; then M.1 | every E line `PASS` | 0 |

**Build 5:** the order from W5 to W11 is section 16.3's table, which adds plan 1x's relaunch,
W5 again, W7a, W10a and W10b to these rows.

**Rollback, in this order**, each step doing nothing when its W step never began:

| Step | Undoes | Undo |
|---|---|---|
| R10 | W10 | `fbx-custody` and its timers back to their journaled state (stopped and disabled when absent before); remove each file the journal shows made here; restore any it changed |
| R7 | W7, W8 | keep the wallet, its volume and its backups; report them. Never deleted by a script |
| R6 | W6 | the overlay's files and `fbx-pilot.service` back to their journaled prior state, each only when it equals W6's journaled result; the stack restarted |
| R5 | W5 | remove each key and certificate file journaled as made here; the CA directory stays on the build machine and is reported |
| R4 | W4 | the node's unit and timer back to their journaled state (stopped and disabled only when the journal shows them absent before W4); files as R10; leave the data volume's content |
| R3 | W3 | `batch-delete-image` only for a tag journaled absent before W3 |
| R2 | W2 | `delete-parameter` only if journaled absent before and R7 kept no wallet; else keep and report |
| R1 | W1, W9 | if a wallet is kept: journal the data volume's id, `terraform state rm` the volume (so destroy detaches and keeps it, tagged `fbx-keep=testnet4-wallet`), then destroy the rest. Otherwise destroy everything the journal and `state list` both name. The plan for that destroy must pass `pilot_cert_plan.py` with only those deletes |

**Cost added** (rates from fact 10; CloudWatch rates from 1p section 18: US$0.10 an alarm, US$0.30
a metric, US$0.50/GB of logs):

| Item | Per month |
|---|---|
| `t3a.small`, 730 h, standard credits | 13.72 |
| Public IPv4 address, 730 h | 3.65 |
| Root 20 GB gp3 | 1.60 |
| Data volume 60 GiB gp3 (an estimate; gate S-1) | 4.80 |
| 7 alarms, 7 metrics, logs under 0.1 GB | 2.85 |
| ECR, one image under 0.2 GB | 0.02 |
| Internet egress, a non-listening node and image pulls in: about 5 GB out at US$0.09 (an estimate; gate S-3) | 0.45 |
| Traffic to the exchange: same zone, private address | 0.00 |
| **Total** | **about US$27.09** |

The modelled monthly total is plan 1x section 7's US$165.89 plus this, so **about US$192.98**
against the US$150 budget. The measured month to date is US$75.83 (fact 9). The first sync's
inbound traffic has no charge (no NAT gateway in this path).

## 8. Measured gates and spikes at slice start

1. **S-1 sync, disk and memory** (W4). During the whole sync and the first hour after, a sampler
   appends `MemAvailable` from `/proc/meminfo` with a timestamp **every 5 s**, and also `vmstat 1`,
   `/proc/pressure/memory` and `journalctl -k`; `df` and `du` of the datadir run every 10 minutes.
   Pass: every `MemAvailable` sample at least 300 MiB, and **no gap over 15 s between samples** (a
   missing sample fails, round 2 new 2); no OOM kill; no swap-in; the data
   volume at most 60% used once synced; CPU credit balance above 0 at the end. The sync's time and
   bytes are recorded.
   **As built (build 4, finding 5): the sampler is sysstat** (fact 32), already on the image, so
   no new code runs on the host. Before the node starts, over Session Manager:
   `sudo systemd-run --unit fbx-s1-sadc /usr/lib/sysstat/sadc -S XALL 5 /var/tmp/fbx-s1.sa` (every
   5 s: `MemAvailable`, swap paging, memory pressure, each mount's use). At the end:
   `sudo systemctl stop fbx-s1-sadc`, `sadf -j /var/tmp/fbx-s1.sa -- -r -W -q ALL -F MOUNT >
   s1.json` and `journalctl -k -b -o short-iso > s1-kernel.txt`, both fetched, then
   `python3 -I check/s1_gate.py s1.json s1-kernel.txt --mount /srv/bitcoin-testnet4 --sync-start
   <start> --sync-end <tip reached>` (UTC, `YYYY-MM-DDTHH:MM:SSZ`). An hour after the tip, before
   `systemctl stop`, `sudo sh -c 'echo fbx-s1-end > /dev/kmsg'` puts a line in the kernel log
   (fact 33), so its last line lies past the hour; `-b` starts it at boot, before the node. The judge
   fails on any interval but 5 s, a gap over 15 s (a sadc restart included), a `memory.avail`
   under 300 MiB, any `pswpin` above 0, the mount missing from a sample or above 60% in the last,
   an OOM line (`Out of memory` or `oom-kill`) in the kernel log, or no samples. `vmstat 1` and
   the 10-minute `df`/`du` are replaced by these samples. Review round 1 (finding 4): the judge also
   takes `--sync-start` and `--sync-end` (the tip reached, from the node's measure line), and fails
   unless the samples run from at or before the start to at least an hour after the end with no
   gap, and the kernel log's first and last lines lie at or before the start and at or after that
   hour (swap-in is `pswpin`; `df` is `%fsused`
   every 5 s). Rollout c1-20261126 (finding: 63 samples, 15:09:31Z-15:14:41Z, before
   the W4 play mounted the volume, failed the judge, `rollout-1zb-c1-20261126.txt`): the sampler
   still starts before the node so the whole sync is covered, and the judge applies the mount
   rule (the node's data) only to samples at or after `--sync-start`, the node's recorded start
   (bitcoind's start in its log). Before it, samples must exist with no gap, in UTC, every 5 s,
   with `memory.avail` at least 300 MiB and no swap-in; a sample at or after the start without the
   mount still fails. Stays by hand: the CPU credit balance (`AWS/EC2` `CPUCreditBalance`, read-only),
   the sync's time and bytes. A miss stops W5. The owner then decides on a 4 GiB type (`t3.medium`, US$0.0416/h, fact 10) or a larger volume,
   and sections 3 and 7 are amended from the log.
2. **S-2 the passphrase write** (W2) reads `file:///dev/stdin`. Afterwards it appears in no shell
   history, CLI log or `ps`. The role reads it with `aws/ssm` and no KMS grant of its own.
3. **S-3 traffic**: `AWS/EC2` `NetworkIn` and `NetworkOut` of the instance (per interface; it has
   one) over the first week after the sync. The cost line is amended. A month projected above
   US$1 of egress pages the owner.
4. **S-4 the house address**: who journals it on a test journal at the deploy commit of fbx-custody
   (the operator or the service); E.1 follows.
5. **S-5 the withdraw key flow**: the exact `/v1/keys` and `/v1/keys/{id}/confirm` bodies for a
   session-made key with `withdraw` true and one IP range (fact 20).

## 9. Out of scope

Mainnet (its wallet, ceremony, offline CAs, verifier, signing gate) and anything on
`fbx-pilot-custody`; USDT and Ethereum rails; real money; plan 1x's parts (Kratos, SES, Caddy, DNS,
smoke identities, the phase marker); tester USDT on a rails journal (plan 1za); the rails launch
itself (gap map item 9); the custody service's code (3a-3); deposit and withdrawal screens; a
management relay and 1p's operator path (this phase uses plan 1x's SSH exception).

## 10. For the owner (each with a recommended default)

1. Approve a new `t3a.small` certification custody instance with a 60 GiB data volume, about
   US$27.09 a month, destroyed at the mainnet cutover? Nothing that costs money is applied before
   your yes. Default: yes.
2. With plan 1x the model is about US$192.98 a month against `fbx-pilot-monthly` US$150. Raise it
   to US$200? Default: yes, and lower it again if the measured month stays under US$150.
3. Keep the testnet4 passphrase in SSM SecureString with the free `aws/ssm` key? Default: yes;
   mainnet keeps 1p's key.
4. Certification CAs made with OpenSSL on the build machine, separate from the ceremony's offline
   CAs, and listed in the inventory that the mainnet launch must refuse? Default: yes.
5. Encrypt the testnet wallet backup to a build-machine `age` key, since your two `age` keys do
   not exist yet (gap map owner item 13)? Default: yes.
6. At the cutover, delete the cert data volume (and so the testnet wallet) once testers have
   withdrawn? Default: yes, after one last backup.
7. Fee cap on testnet4 `FBX_BITCOIN_FEE_CAP=5000` sat? Default: yes.
8. The rails journal replaces plan 1x's no-rail certification journal before testers are invited
   (plan 1x's wipe path)? Default: yes. Build 5 makes it a step (section 16.3, plan 1x W10);
   questions 9 to 12 are in section 16.5.

## 11. Done when

| # | Claim | Command | Outcome |
|---|---|---|---|
| 1 | Slices 1-6 hold offline | `check/pilot_cert.sh`, `check/pilot_deploy.sh`, `python3 -I check/pilot_custody_tls.py` | every line `PASS`, exit 0, in CI |
| 2 | Each check fails without its own code | revert each slice's code commit and rerun | that slice's checks fail by name |
| 3 | The cloud matches the code | `AWS_PROFILE=fbx-pilot deploy/pilot-cert/tf.sh plan -detailed-exitcode`, then `show -json \| python3 -I check/pilot_cert_plan.py` | exit 0; `PASS` |
| 4 | The host matches the code | `deploy/pilot-cert/play.sh <commit>` twice | second run `changed=0` |
| 5 | The mainnet instance was never targeted | `python3 -I check/mainnet_node_readonly.py --since <W0 time>` | `PASS M.1` |
| 6 | The sizes hold | gate S-1's log | every line under its bound |
| 7 | The node is synced and pruned | `python3 -I check/bitcoin_synced.py --chain testnet4` | `PASS` |
| 8 | Custody is healthy | `fbx-pilot-cert-health` and the last health line | `OK`; `healthy` 1 |
| 9 | A tester can deposit and withdraw, every run | `python3 -I check/pilot_custody_smoke.py https://pilot.fbatchex.com` twice | E.1-E.10 `PASS`, exit 0 |
| 10 | No secret leaked | `python3 -I check/pilot_secret_paths.py --host cert-custody` and `--host exchange` | every line `PASS` |
| 11 | Testnet artifacts are listed | `python3 -I check/cert_artifacts_absent.py --self-test deploy/pilot-cert/evidence/cert-artifacts.json` | `PASS`, every listed value refused |
| 12 | Spend is as stated | `aws budgets describe-budgets` a month after W1 | the rise within US$27.09 |

## 12. Review round 1 (Codex, 14 findings, all taken)

| Finding | What changed |
|---|---|
| 1 shared-host resource fence | the ruling: a new instance; nothing on `fbx-pilot-custody` (sections 3, 4) |
| 2 volume identification | by EBS id under `/dev/disk/by-id`, four checks before `mkfs`, fail closed (section 3; N.3) |
| 3 testnet trust boundary | artifact inventory, `cert_artifacts_absent.py`, the mainnet blocker (section 5; C.7, C.8; Done when 11) |
| 4 backup secrets | bounded unlock on stdin, straight into `age`, `walletlock` on any exit, no session transcript (fact 7); restore drill (section 5; S5.5, S5.7) |
| 5 W6 before the client key | W5 makes the keys, CSRs and certificates before W6's connection gate (section 7) |
| 6 runtime directory | explicit `install -o fbx-custody`; container identity tested (section 5; S5.2) |
| 7 health stays green | fresh lease line, peers, an explorer-checked tip, certificate days, a passphrase check before each start (section 5; S5.4, S5.8) |
| 8 page alarm's missing data | not breaching for the page alarm; the heartbeat breaches (section 5; T.5, S5.9) |
| 9 rollback ownership | journal prior state and intent; delete only what the journal and state prove (section 7) |
| 10 rollback stops early | keep the wallet, clean the rest (section 7, R7 and R1) |
| 11 wallet recovery | journaled stages, resume on matching checksums, W9 and W10 wait for the restore drill (section 5; S5.6) |
| 12 size and cost | estimates labelled; gates S-1 and S-3; no spending write before the owner's yes (sections 3, 7, 8, 10) |
| 13 M.1 | narrowed to "never targeted", checked by id in every plan and SSM target, plus read-only AWS evidence (section 4) |
| 14 spike claims | facts 12 and 14 say what they do not prove; gate S-1 (sections 1, 8) |

## 13. Review round 2 (Codex: 9 of 14 fixed, 5 not fixed, 2 new; all taken as ruled)

| Finding | What changed |
|---|---|
| 3 artifacts searched as strings | the gate hashes the SPKI of every configured PEM file, reads the wallet's public descriptors and the launch hash, and compares with the inventory (section 5; C.8) |
| 4 `backupwallet` wrote plaintext | no `backupwallet` file; private descriptors piped from the RPC into `age`; the scan covers the backup path and `/tmp`; spikes 11 and 11b (section 5 stages 4-5; fact 21; S5.5) |
| 7 no ongoing signing readiness | part taken: an unlock probe every 15 minutes with its alarm; a failed real signature pages (E.4). Part rebutted, as a stated limit: no standing signing probe, since without a funded coin it cannot run and so would fail and page falsely (section 5; S5.10) |
| 9 a digest cannot restore | prior content in the journal for non-secret files, a root-only backup path for secret ones, units' prior state; every R step acts only on what this rollout made or changed (section 7; R4, R10; S5.11) |
| 11 a crash inside `createwallet` | an intent line first; adoption only when encrypted, `txcount` 0 and `birthtime` not before the intent; spike 11 (section 5; S5.6) |
| New 1 wallet fields before the wallet | the certificate inventory at W6, the wallet fields after W7 (sections 5, 7) |
| New 2 no `MemAvailable` sampling | sampled from `/proc/meminfo` every 5 s; a gap over 15 s fails (section 8, S-1) |

## 14. Review round 3 (Codex: 6 of 7 fixed, 1 not fixed, 1 new; both taken)

| Finding | What changed |
|---|---|
| 7 E.4 did not exercise a failed signature | E.4 gains a second break: a wrong passphrase must page and send nothing (section 6) |
| New: the restore drill lacked the conversion | stage 5 names the in-memory filter between `age -d` and `importdescriptors` (section 5) |

## 15. Review round 4, final (Codex: 1 fixed, 1 not fixed; taken)

| Finding | What changed |
|---|---|
| 7 the wrong-passphrase break could not reach a signing call, and no alarm was read | the break changes the wallet's passphrase on the node under the running service, and E.4 reads the page alarm as well as the line (section 6) |

## 16. Build 5: from W5 to W11 (rollout c1-20261126 gaps, 2026-11-28)

Rollout c1-20261126 passed W0 to W5 and stopped before W6
(`/home/oem/claude/fbx-next/design-review-2026-11-18/rollout-1zb-c1-20261126.txt`, section
"RESUME 2026-11-28, W5-W11"). This section names every step from that live state to W11 `PASS`.
Lines are read at `17d329f8`, the commit on the exchange host. New spikes are in `spikes/`, files
`32-build5-*.txt`. A claim marked **OPEN** is not proven; a builder settles it first.

**Update 2026-11-29: the pilot journal is wiped today for plan 1j, not for this rollout.** The
owner approved a wipe of the pilot journal for the plan 1j slice 1 deploy (procedure:
`~/claude/fbx-next/design-review-2026-11-18/deploy-1j-wipe-procedure.md`). That relaunch stays
at record format 1 **without rail terms**: `FBX_LAUNCH_TERMS` is only in
`deploy/aws/compose.pilot-custody.yaml:16`, which a play without `custody_leaf_keys` drops
(`deploy/aws/ansible/pilot.yml:143-148`), and with the setting absent the writer launches as
before (`crates/fbx-api/src/launch_terms.rs:143-145`, `Start::AsBefore`). So:
- **The custody rollout still needs its own wipe and relaunch** (1x W10 in 16.3), with the terms.
  Today's wipe does not replace it.
- **c1's W5 exchange-side files are gone.** The wipe removes `/opt/fbx/state`, and with it
  `/opt/fbx/state/secrets/tls`, W5's exchange files (fact 40; the procedure's item 7 measured them
  present before the wipe). So W5 must run again after a wipe. 16.3 already runs W5 after the
  1x W10 relaunch; running it between today's wipe and that relaunch would be undone by the
  second wipe, so it runs once, after the last wipe.
- Testers invited onto today's format-1 journal lose it at the custody relaunch (16.6).

### 16.1 Facts read for this build

| # | Question | Evidence | Answer |
|---|---|---|---|
| 34 | What the terms file holds | plan 1z section 5; `check/pilot_smoke.py:40-46` | two operator Ed25519 public keys, the one rail `BTC/bitcoin-testnet4` and fixed limits. **No wallet value**: the house address is posted later, unsigned, through the operator listener (section 5, "House address") |
| 35 | Terms on a journal launched without them | `crates/fbx-api/src/launch_terms.rs:157-160` | exit 2, "needs an empty journal: this one was launched at record format 1" |
| 36 | Terms and the listeners | `crates/fbx-api/src/main.rs:39`, `:1241-1277` | the setting is read on its own; it needs no custody listener |
| 37 | The terms file's mode | `launch_terms.rs:77-101`; `deploy/compose.yaml:16` | a regular file, owned by the process's uid, no group or other bits. The exchange runs as `FBX_UID`, the host's `fbx` user |
| 38 | The TLS files' mode | `crates/fbx-api/src/internal_tls.rs:13-18` | any group or other bit is refused. The owner is not checked, but only the owner can read a 0400 file, so it must be `fbx` |
| 39 | What W5 wrote | `deploy/pilot-cert/rollout.sh` `leaf` and `ca_to` (`install -m 0444 -o root -g root`); the W5 gate in the evidence file | exchange: `custody-ca.pem`, `operator-ca.pem`, `internal.pem` 0444 root; `internal.key` 0400 `fbx`. W5's own gate checks only the two keys |
| 40 | What the wipe removes | `deploy/aws/pilot-wipe.sh`; `deploy/compose.identity.yaml` (database `kratos` in the same server); `deploy/make-secrets.sh` (`journal` and `identity` databases) | the volume `fbx_postgres`, so the journal, the key store (accounts tied to identities, API keys) and every Kratos identity and session; and `/opt/fbx/state`, so every secret, W5's TLS files included. The phase marker `/opt/fbx/phase` and `/opt/fbx/caddy` stay. The next play makes new secrets (`deploy/aws/ansible/pilot-phase.yml:88-102`) and copies the SMTP file again |
| 41 | Can a new journal reuse the test bucket | `crates/fbx-api/src/main.rs:55`, `:1299`; `crates/fbx-journal/src/segment.rs:39-42`; `crates/fbx-io/src/store.rs:164-197`; `deploy/aws/terraform/pilot/stack.tf:172-196` | **yes, as it is**. Each launch draws a random 128-bit generation, and every segment and snapshot key starts with it, so a new journal never writes a key the old one holds. A put is create-only; a key with other bytes would be an integrity breach, which this rules out. `git grep -n "\.snapshots()" -- 'crates/*/src'` finds no caller, so a start lists no old object. The old objects keep their 1-day lock and expire by the bucket's rule (current versions at 2 days, then noncurrent ones 1 day later) |
| 42 | The faucet before and after the terms | `crates/fbx-server/src/book.rs:1899-1935`, `:347`, `:357-372`; `crates/fbx-core/src/engine.rs:10-13`, `:524-547` | without terms (today) `ledgers` is `None`, so a claim mints 0.1 BTC and 10,000 USDT, once per account per UTC day. With terms it pays from the houses and answers `faucet_empty` unless both cover 0.1 BTC and 10,000 USDT |
| 43 | Public testnet4 faucets | web search 2026-11-28 ("bitcoin testnet4 faucet amount per request tBTC"): vendor and blog pages name mempool.space's testnet4 faucet and coinfaucet.eu with amounts from 0.00001 to 0.01 tBTC a request, rate-limited | **OPEN**: no faucet page was read. 0.1 tBTC per claim (plan 1za option (a)) is far above what one request gives |
| 44 | How a reconciliation ends | fbx-custody `2d534ab` (the W3 image), `crates/fbx-custody-service/src/main.rs:75-79`; its plan 3a-3 lines 1322-1336; fbx-exchange `crates/fbx-journal/src/custody_kinds.rs:519-531` | the service posts `reconcile` once a minute. The exchange journals a `reconciliation` record with `asset`, `cut` and `difference`. The service prints only pages, so a clean run leaves no line. No `GET` route answers the record (`crates/fbx-api/src/internal.rs:136-161`); the journal table has `kind` and `line` (`crates/fbx-io/src/db.rs:679`, `:886`) |
| 45 | The pilot caps against the smoke | plan 1z section 5; `custody.rs:118-129`; spec 1c section 3, "Net deposits"; `check/pilot_custody_smoke.py:26-27` | `day` 50,000 sat is per account per UTC day of withdrawals, `exchange_day` 50,000 for all accounts, `net` 50,000 the exchange-wide net deposits since launch. One smoke run deposits 20,000, withdraws 12,000, deposits 20,000, withdraws 12,000 (`check/pilot_custody_smoke.py:458-475`): N goes 0, 20,000, 8,000, 28,000, 16,000. Run 2 ends at 32,000, so the third run's first deposit makes 52,000, which is `over_limit` suspense, and E.3 fails |
| 46 | Docker's tmpfs and swap | `spikes/32-build5-a-…`, `-b-…`, `-c-…` (Docker 29.10.1, Linux 7.0) | `--tmpfs …:noswap` is refused ("invalid tmpfs option"). `--memory 1g --memory-swap 1g` gives the container `memory.swap.max` 0. Under it a 120 MiB write to a tmpfs in a 64 MiB container is killed (`oom_kill 1`, `memory.swap.current` 0); without it the same write puts 61 MB in swap. A container with `SYS_ADMIN` can mount its own `noswap` tmpfs |
| 47 | An Ed25519 public key as 64 hex | `spikes/32-build5-d-…` (OpenSSL 3.6.2); `check/page_e2e.py:77-81` | the last 32 bytes of `openssl pkey -pubout -outform DER` (44 bytes), as `page_e2e.py` does |
| 48 | The session lifespan | `docs/pilot-runbook.md` step 13; `deploy/aws/kratos.pilot.yml.j2:66` | step 13, `pilot-play.sh <commit>` with no `session_lifespan`, puts it back to `24h` (the template's default). The host is at `2m` today because the operator stopped at step 11 |
| 49 | A plain play after W6 | `deploy/aws/ansible/pilot.yml:143-148` | a play without `custody_listeners` removes `custody-listeners.conf` and restarts the stack: the listeners go |
| 50 | Who pays a withdrawal's network fee | spec 1c section 4, "Money moves"; `check/pilot_custody_smoke.py:465`, `:473` | the house pays it from the custody wallet. The smoke's withdrawals go back to the funder |
| 51 | How the overlay mounts the terms | `deploy/aws/compose.pilot-custody.yaml:16`, `:19`; Docker's bind-mount page and the Compose container spec (both read 2026-11-29) | the setting and the bind mount are unconditional. The mount is short syntax, and "the short syntax creates a directory at the source path on the host if it doesn't exist"; the long syntax with `create_host_path: false` prevents it. So an unconditional mount with no file gives the exchange a directory, not "no terms" |
| 52 | What a `reconciliation` line holds | `crates/fbx-journal/src/custody_kinds.rs:2168-2184` (body); `crates/fbx-journal/src/record.rs:867-876` (envelope); `record.rs:1208-1210` (time format) | the body has `asset`, `cut` (`{"gen", "seq"}`), `difference`, `heights` (`[{"block": {"hash", "height"}, "rail"}]`), `holdings`, `owed` and the final and foreign lists. **No `at`.** The time is the envelope's `time`, `YYYY-MM-DDTHH:MM:SS.ffffffZ`, beside `seq`, `generation` and `kind` |
| 53 | Where the caps' usage lives | `crates/fbx-server/src/ledgers.rs:2061-2063` (`net`), `:2398-2456` (`request_check`: `daily`, `exchange_daily`); `net_by` called at `:2292`, `:2322`, `:2335`, `:3537`, `:4210` | the writer's own state. N moves on a credit, a credit out of suspense, a removal, a completion or paid-twice record and their reversals. A request counts toward the day when it is booked, before it is sent. No route answers N or the day's sums (`crates/fbx-api/src/internal.rs:132-161`; `rail_state` answers pauses, house and wallets only, `internal_protocol.rs:1771-1784`) |
| 54 | The funder's fees | `check/pilot_custody_smoke.py:360` (`sendtoaddress` with no fee setting); `:129-130` (`FEE_CAP_SAT` 5,000 judged on the custody withdrawal's fee) | the funder's own send fee is not capped or checked anywhere. The 5,000 cap is the custody withdrawal's, paid by the house (fact 50) |

### 16.2 The decisions, gap by gap

**Gap 1: the terms file and the journal.**
- **Decision.** Relaunch the certification journal with the terms: plan 1x's wipe, then plan
  1x's play, which now writes the terms file. This happens before any tester is invited.
- **Where the content comes from.** The builder's `deploy/aws/launch-terms.sh <key 1> <key 2>`
  writes plan 1z section 5's file to `~/.config/fbx/pilot-launch-terms.json` (0600) with the two
  operator public keys, rising (fact 47), and `faucet_assets` `["USDT"]` (gap 5). It takes the
  keys as 64 hex. Nothing else varies. The owner makes the keys with `ssh-keygen -t ed25519` on
  his two devices and `fbx-operator key <file>.pub` prints each as 64 hex
  (`docs/pilot-runbook.md`, "Operator keys and signed records", plan 1zq); tests use keys
  OpenSSL generates, the same raw 32 bytes (fact 47).
- **No cycle.** The file holds no wallet value (fact 34), so it needs nothing from W7. The order
  is: terms, relaunch, W5 again, W6, W7. W7 still follows W6, which writes the inventory with the
  new launch hash.
- **The terms leave the custody overlay for their own conditional overlay.** The setting and
  the mount leave `deploy/aws/compose.pilot-custody.yaml` (fact 51) and go into a new
  `deploy/aws/compose.pilot-terms.yaml` that holds nothing else. The mount is long syntax with
  `create_host_path: false`, so a missing file stops the start instead of mounting a directory
  (fact 51). The play adds that overlay to the stack's file list **only when the host holds
  `/opt/fbx/state/secrets/launch-terms.json`**, as it adds the custody overlay only with
  `custody-listeners.conf` (`deploy/aws/ansible/pilot.yml:129-148`). With no host file there is
  no setting and no mount: the format-1 path (16.6), and `judge` starts as before
  (`launch_terms.rs:143-145`). With the host file, the first start after the wipe launches at
  format 2 (fact 36), and W6 adds only the listeners. Draft 1 of this section put both lines in
  the base `compose.pilot.yaml`, which could not start a format-1 host (review finding 1).
- **The play's rule.** It runs first in the play, before `make-secrets.sh` (review finding).
  When the build machine holds `~/.config/fbx/pilot-launch-terms.json`, the play copies it to
  `/opt/fbx/state/secrets/launch-terms.json` (0400 `fbx`) in the certification phase. It
  **refuses before any change** on a host whose `/opt/fbx/state/secrets/master_key` exists while
  the host's terms file is absent ("this journal was launched without terms: wipe it first"), and
  when the host's file differs. With no file on the build machine, the play leaves the terms out
  and the host stays at format 1: that is the trading-only path (16.6). So a play never restarts
  a format-1 journal with the terms (fact 35), and the first play after a wipe launches with them.
  The overlay follows the **host's** file, never the build machine's: a later play on a format-2
  host whose build machine has lost its copy keeps the host's file and the overlay, and refuses
  ("the host was launched with terms the build machine does not hold") rather than dropping
  them. L.2b tests four starts: a fresh format-1 start, a fresh format-2 start, a restart of
  each, and a play on a format-2 host with the local terms file missing.
- **Every play after W6 keeps the listeners** (fact 49). Runbook steps 11 to 13 pass
  `custody_leaf_keys=… operator_leaf_keys=…` from W5's journal. `pilot-play.sh` refuses a play
  without them on a host that has `custody-listeners.conf` (check P.2).
- **Bucket.** Reused as it is: no new prefix and no new generation setting (fact 41).
- **Rejected.** (a) Upgrading the format-1 journal: plan 1z refuses it on purpose (its section 3
  table), and changing that is a tier A rule change. (b) Dropping only the `journal` database:
  accounts in the key store would point at a journal that never saw them; no script or check does
  it, and plan 1x keeps "restart or wipe, never mixed". (c) Keeping the terms in the overlay and
  stopping the stack between the play and W6: a race with the first start.

**Gap 2: the exchange-side TLS modes.**
- **Decision.** `rollout.sh`'s `leaf` and `ca_to` take the mode and owner per host: the exchange
  gets 0400 owned by the owner of `/opt/fbx/state/secrets` (as `internal.key` already is). The
  custody side stays as section 5's table says.
- **The W5 gate.** It reads seven files, the exchange's four (`internal.key`, `internal.pem`,
  `custody-ca.pem`, `operator-ca.pem`) and the custody side's three (`client.key`, `client.pem`,
  `server-ca.pem`), and fails on any mode or owner other than the table's. Today it reads only the two keys (fact 39).
- **Live fix.** The wipe removes today's files (fact 40), so W5 runs again after the relaunch.
  It makes a new server key, since a key is reused only when this rollout journaled its SHA-256
  and the file is there. The custody leaf and both CAs do not change. W5 takes no commit, and a
  rerun keeps the first prior line (section 6, S5.11).

**Gap 3: W7 and W8 on a build machine with no sudo.**
- **What the drill checks** (`deploy/pilot-cert/testnet4-wallet.sh` `restore`): the memory folder
  is `tmpfs` or `ramfs`; the core limit is 0; and, when `/proc/swaps` lists a device, the folder's
  mount carries `noswap`. `/dev/shm` here is `tmpfs` without `noswap` and this box has a swap
  file, so the drill refuses it. That is right: fact 46's control run shows a tmpfs's pages reach
  swap.
- **Decision.** Run the drill, and `age-keygen`, in a pinned container on the build machine:
  `deploy/pilot-cert/drill.sh keygen|restore`. The image is Ubuntu 24.04 by digest, Bitcoin Core
  30.2 from the 9b installer's pins (`deploy/pilot/bitcoin_install.py`) and Ubuntu's `age` (the
  instance's package). It runs with `--network none --memory 1g --memory-swap 1g --ulimit core=0`,
  a `--tmpfs` memory folder, the ciphertext, identity and evidence read-only, and the output folder
  alone writable.
- **The drill's new proof.** `restore` accepts swap when its own cgroup's `memory.swap.max` reads 0.
  This is stronger than `noswap`: it keeps the decrypted keys off swap in `age`, Python and
  `bitcoind` too, not only in the folder (fact 46).
- **Owner.** The build machine's user is in the `docker` group, which is root on this box in
  effect; the plan states it. Nobody needs sudo.
- **Rejected.** (a) The owner runs `sudo mount … noswap` before each drill: it works, but it needs
  the owner each time. (b) The DL380 servers: they run every PR's CI jobs as the same user, so the
  wallet's backup identity would sit on a machine that runs unreviewed code. (c) `swapoff` here:
  it needs sudo, and the memory notes record thrashing without swap.

**Gap 4: what W11 needs.**
- **The reconciliation record.** Slices 1 to 4 of 3a-3 are merged in fbx-custody (#23) and are in
  the deployed image, but the record lives only in the journal (fact 44). Decision: the builder's
  `check/pilot_reconciliation.py` reads the newest `reconciliation` line for BTC over SSH, with a
  read-only transaction (`docker exec` of `psql` on `journal`, as `pilot-reset-identity.sh:21`
  reads `identity`). It parses the whole line with the journal's envelope (fact 52), not the body
  alone:
  - `at` is the envelope's `time`, parsed as `YYYY-MM-DDTHH:MM:SS.ffffffZ` in UTC to Unix
    seconds; any other form fails.
  - It keeps the line only if its `generation` is the running journal's (seq 1's), its `kind` is
    `reconciliation` and its body's `asset` is BTC.
  - **The cut covers the run:** the body's `cut.seq` is at least the seq of the run's last
    custody record (the last `completed` or credit the smoke caused, read in the same
    transaction), and `cut.gen` is the running generation.
  - **The chain reading covers the run:** the `heights` entry for `bitcoin-testnet4` has a
    `block.height` at least the height of the block that holds the run's last transaction
    (`gettransaction`'s `blockheight` on the custody wallet).
  - `differences` is empty when `difference` is `"0"`, else one entry naming `difference`,
    `holdings` and `owed`.
  A record whose time is after the run but whose cut or height is older fails ("stale cut" or
  "stale chain reading"). The smoke calls it in place of a file. Rejected: a new `GET` route, a
  product change for a read the smoke alone needs.
- **The withdraw key.** `check/pilot_custody_smoke.py enrol` makes one persistent custody-smoke
  identity: an invited `smoke-custody-<id>@pilot.fbatchex.com` address, registered and verified
  through `kratos_flows.py` as `pilot_smoke.py` does, and TOTP enrolled. It then makes the
  session key with `withdraw` true and the build machine's `/32` (spike S-5, still **OPEN**). The
  key, password and TOTP secret go to `~/.config/fbx/pilot-cert-smoke-*` (0600). It runs after
  the relaunch, because the wipe removes identities and keys (fact 40).
- **The funder.** `testnet4-wallet.sh funder` makes `fbx-smoke-funder` (not encrypted, never the
  custody wallet) and prints one receive address. The operator fills it from public faucets: a web
  form, by hand. The smoke's withdrawals come back to it (fact 50), so per run it spends only its
  own send fees.
- **Two fees, kept apart.** The **funder's** fee is what `sendtoaddress` pays for each deposit
  send; today nothing caps it (fact 54). The builder passes an explicit `fee_rate` on every
  funder send and checks the sent transaction's fee against a new `FUNDER_FEE_CAP_SAT`
  (recommended 2,000 sat), refusing the run if it is over. The fee rate and a one-in, two-out
  send's size are **OPEN** until spiked on the regtest node of spike 16. The **custody
  withdrawal** fee is the house's, capped at `FEE_CAP_SAT` 5,000 per withdrawal
  (`pilot_custody_smoke.py:28`, `:129-130`).
- **The funder's gate, one figure for 16.2 and 16.3: 194,000 sat.** Draft 1 said 150,000 here
  and 250,000 in W10a; both are replaced. The sends are counted, not guessed:
  - sending runs: run 1 and run 2, the two live breaks (E.3's stopped service, E.4's wrong
    passphrase), each break's green run, and 2 runs held back for a failed or interrupted run:
    8 runs, each with 2 deposit sends (`pilot_custody_smoke.py:463`, `:471`);
  - house funding (W10c): 80,000 sat, so the house covers 16 withdrawals (8 runs × 2) at the
    5,000 cap; plus that send's own funder fee, 2,000;
  - the float: 40,000 sat, one run's two deposits, which come back by the withdrawals;
  - funder fees: 16 sends × 2,000 = 32,000;
  - stranded deposits: 2 × 20,000 = 40,000, for runs interrupted after a deposit and before its
    withdrawal (the deposit is credited later and stays in the account until a later run).
  80,000 + 2,000 + 40,000 + 32,000 + 40,000 = **194,000 sat**
  (`python3 -c "print(80000+2000+40000+16*2000+2*20000)"`). That is 0.00194 tBTC, a few faucet
  requests (fact 43, **OPEN**). A run after the 8th needs a new W10a top-up.
- **The house pays the network fees** (fact 50). W10c sends 80,000 sat from the funder to the
  house address (journaled as `house_funded`, outside N). Gate: the house balance on
  `GET rail_state` or the journal's `house_funded` line, read only.
- **The caps** (fact 45). Decision: the smoke withdraws what it deposits (20,000 sat each, so
  `WITHDRAW_SAT` becomes 20,000), and each run puts N back where it began. One full run uses
  40,000 of the account's 50,000 `day`, so one run per UTC day.
- **The cap guard reads the exchange, not the smoke's own runs.** Draft 1 counted N and the
  day's withdrawals from earlier smoke runs in the rollout journal. That misses a run that sent
  coins and then failed or was cut off (the smoke sends at `pilot_custody_smoke.py:360` before
  its checks finish, `:463-475`), and any move outside a run. The usage lives only in the
  writer's state (fact 53). Decision: a new read-only route on the **operator** listener,
  `GET /internal/v1/limits_usage?asset=BTC&account=<id>`, answers from the writer's ledgers the
  fields `request_check` and `over_net` already use: `net` (N), the account's `day` sum and its
  UTC day, the exchange's `exchange_day` sum and its day, the caps in force, and the journal
  position they are read at. Before each run the guard:
  - reads that route; adds every funder send to this account's deposit address that the
    exchange has not yet credited (the funder's `listtransactions` against `GET /v1/deposits`
    by txid), since an unconfirmed deposit is not in N yet;
  - counts a requested withdrawal not yet completed: it already counts toward the day (fact 53);
  - refuses the run if N plus pending deposits plus 40,000 passes `net`, or the day sums plus
    40,000 pass `day` or `exchange_day`;
  - **fails closed**: a route error, a position older than the newest journal seq, or a funder
    send it cannot match refuses the run before any send.
  Rejected: (a) the smoke's own run records (the finding); (b) re-deriving N in Python from the
  journal's records, which copies five `net_by` paths (fact 53) and drifts from the writer;
  (c) raising the caps by `limits_change` for the smoke (two owner signatures twice, and the
  live caps are what 5.14 pins). The route is tier A (it reads money state) and changes nothing.

**Gap 4, review finding: the guard on testers.** L.4 stops 1x W10 when a tester identity exists.
After trading-only invites (16.6) the owner overrides it with `testers_told=yes`, which the
rollout journals beside the identity count; without it the step stops.

**Gap 5: the exchange's own faucet.**
- **What funds it.** After the relaunch, the houses (fact 42). Plan 1za option (a) funds the BTC
  house by a real deposit to the house address and the USDT house by one `gain` signed by both
  operators. Each claim takes 0.1 tBTC from the house, and `pilot_smoke.py` 5.5 claims twice a run.
- **Can a tester get test coins?** USDT and BTC only together, and only while the BTC house holds
  0.1 tBTC a claim. Public faucets give far less a request (fact 43, **OPEN**). So in practice a
  tester gets **no** faucet coins on the rails journal unless the owner finds tBTC in bulk.
  Testers can still get BTC by a real deposit from a public faucet, which is the pilot's point.
- **Decision for this plan.** W11 does not use the faucet: no E check claims. But 1x runbook
  steps 11-13 need 5.5 to pass after W11 (16.3), and today's faucet answers `faucet_empty`
  unless both houses cover a claim (`crates/fbx-server/src/book.rs:1913-1915`, fact 42). So the
  faucet is a **prerequisite slice, not a note**:
  - **The owner's choice** (question 11): answered 2026-11-29, yes: a USDT-only faucet once the
    custody terms are present, with BTC by real deposits.
  - **The rule (overseer ruling 2026-11-29, second; it replaces the "no rail" rule).** The
    assets the faucet pays are declared in the journal's launch terms, in an optional field
    `faucet_assets`: a list of asset ids, rising and unique, each `BTC` or `USDT`.
    - **Field absent:** today's behaviour exactly, on any journal, with rails or without. A claim
      pays 0.1 BTC and 10,000 USDT and needs both houses.
    - **Field present:** a claim pays exactly the listed assets, at today's amounts. It needs and
      draws only those assets' houses.
    - **An empty list:** a claim is refused with the typed reason `faucet_closed` and writes
      nothing. The page shows it in words, as every refusal code (`check/page_e2e/browser.py`
      `refusal_words`): "The faucet is closed on this exchange; ask the operator for test
      funds." on the trading form, and "The faucet is closed on this exchange; test funds come
      from the operator." on the funds form.
    - **Refused when the terms load:** an asset that is not a faucet asset, a repeat, a list out
      of order, or `null`.
    - **The pilot:** the custody launch terms list `["USDT"]` (the owner's answer). A claim there
      pays 10,000 USDT and never needs or touches the BTC house.
  - **The boundary is the launch.** The terms are journaled in the format-2 `launch` (or the
    `format_upgrade`), which carries `faucet_assets` when the terms do. That is the journaled
    activation boundary plan 1za requirement 1 asks for. A record without the field has the same
    bytes and hash as today, so every existing journal and test vector replays unchanged
    (`~/claude/fbx-next/design-review-2026-11-18/faucet-usdt-answers.md`, step 0, with file and
    line). New vector lines go in a new file, `crates/fbx-journal/tests/record_lines_faucet.json`.
    No existing vector line changes.
  - **Slice FA (new), built before step B's commit C**, so the relaunched image has it. Test
    first: FA.1 to FA.3 in 16.4. Tier A: it changes what a claim credits on terms that list the faucet's assets.
  - **Funding, step W10d (new), before W11:** one USDT `gain` to the USDT house signed by both
    operator keys (question 9), of at least 20 claims × 10,000 USDT = 200,000 USDT
    (`USDT_FAUCET_MICROS`, `book.rs:1910`; 20 claims is a recommendation: 2 a smoke run, as
    5.5 claims twice, for 2 runs, plus 16 for testers). Gate: the USDT house balance in the
    journal's `house_balance` line, read only.
  - **The smoke (Q-FA3, ruling 2026-11-29, kept):** on a journal whose terms drop BTC from the
    faucet, 5.5 expects USDT only (FA.3), and 5.5's seller gets its BTC from the real testnet
    deposit. So 5.5 runs after the custody smoke's deposit check has credited that account. The
    smoke change is outside slice FA.
  If the owner picks option (a) instead, slice FA is empty, and W10d is a BTC house deposit of
  0.1 tBTC a claim, which public faucets do not give (fact 43).

### 16.3 The new step order

The rollout id stays `c1-20261126`; plan 1x's stays `p1-20261126`. "Commit C" is the merge of
build 5's slices.

The mainnet **certification profile** of spec 1m sections 1-9 is not this rehearsal and has its own
budget: one 10,000-sat customer deposit, 30,000 sat of BTC including the house fee allowance, one
5 USDT deposit, and at most 0.003 ETH of gas (spec 1m section 3). **The profile's rehearsal journal
carries `pilot_rules` and `certification_profile`**, so spec 1m Done-when 33's designation and
lifetime-halt rows run on it, on testnet4 and Sepolia, before the mainnet journal; it holds no real
money and is destroyed at the mainnet cutover. Its first mainnet transfer, the house funding
included, is refused until W11's two full runs are green on the BTC deposit and withdrawal on
commit C and plan 1zr section 9's Sepolia rehearsal is green on the USDT deposit, top-up, sweep and
withdrawal on the build that includes plan 1zr's S6; W10a's 194,000 testnet satoshis fund this
rehearsal only and never the profile.

| Step | Write | Gate before the next | Monthly cost |
|---|---|---|---|
| Q | owner: question 11, the faucet (16.5, first) | answered | 0 |
| FA | slice FA (the faucet the owner picked; 16.2, gap 5) merged, test first | FA.1-FA.3 `PASS` in CI | 0 |
| B | build 5's slices (16.4) merged; CI green on C, which includes FA | every check below `PASS` in CI; D.1 on the designated swap runner | 0 |
| O | owner: two operator public keys (question 9); then `launch-terms.sh` writes the terms file | the file decodes: `python3 -I check/pilot_launch_terms.py --file ~/.config/fbx/pilot-launch-terms.json` | 0 |
| 1x W1 | `pilot-rollout.sh p1-20261126 W1 C` | four digests | about 0.03 (one more image set) |
| 1x W10 (new) | relaunch: refuse unless every Kratos identity is a smoke one (or the owner's `testers_told=yes`); journal the old journal's seq 1 and last seq (read only); `pilot-wipe.sh`; `pilot-play.sh C` (terms in, lifespan `24h`) | `/v1/markets` 200, and again after `RECORDS_OUTAGE`, as W8 asks; `/v1/rails` equals the pins (5.14's judge); `check/pilot_launch_terms.py --host` reads seq 1 and finds a format-2 launch equal to the file; Kratos `session.lifespan` `24h` | 0 |
| W5 (again) | `rollout.sh c1-20261126 W5` at C | all seven files at section 5's mode and owner | 0 |
| W6 | `rollout.sh c1-20261126 W6 C`: the overlay alone | as before, plus `GET journal`'s `rails`, `limits` and `markets` equal the file (plan 1z section 7); `mainnet` false | 0 |
| W7a (new) | `drill.sh keygen` writes `~/.config/fbx/pilot-cert-age.key` (0600) and `.pub` | both there; `.pub` is the key's recipient; neither existed before | 0 |
| W7 | as before | as before | 0 |
| W8 | `drill.sh restore` (16.2, gap 3) | as before | 0 |
| W9, W10 | as before; W10 posts the house address | as before | as before |
| W10a (new) | `testnet4-wallet.sh funder`; operator fills it from public faucets | funder trusted balance at least 194,000 sat (16.2, gap 4) | 0 |
| W10b (new) | `pilot_custody_smoke.py enrol` | the key answers `GET /v1/balance` 200 from the `/32`; files 0600 | 0 |
| W10c (new) | 80,000 sat from the funder to the house address, at `fee_rate` with the funder fee cap | 6 confirmations; `house_funded` 80,000 in the journal | 0 |
| W10d (new) | the faucet's funding: one USDT `gain` of 200,000 USDT signed by both operators (option (b); 16.2, gap 5) | the USDT house's `house_balance` line at least 200,000 USDT | 0 |
| W11 | the smoke, one run a UTC day: run 1; the breaks with their green runs; run 2; then M.1. Before each run the cap guard reads `limits_usage` (16.2, gap 4) | every E line `PASS` in two full runs; each break's red line; no run refused by the guard | 0 |
| CP (new) | spec 1m's certification profile: one owner seat, signup closed, `market_halt` on, `limits_changed` to 10,000 sat / 5,000,000 micro-USDT; then one 10,000-sat deposit, a 20,000-sat house allowance, one 5 USDT deposit, at most 0.003 ETH gas | refused before W11 is green on the BTC deposit and withdrawal and plan 1zr's Sepolia rehearsal on the USDT ones; then every spec 1m Done-when 33 row passes; no replenishment | 0 |
| 1x 11-13 | expiry run, breaks, back to `24h`, each play with both leaf-key lists (fact 49) | 16 `PASS`, which needs owner question 11 for 5.5 | 0 |
| 1x 15 | testers told | after 1x step 13 | 0 |

**Rollback rows.**

| Step | Undoes | Undo |
|---|---|---|
| R-1x W10 | the relaunch | none: the old format-1 journal is gone, by design. A failed relaunch is run again (wipe, then play); its only inputs are C and the terms file. Before testers it costs nothing |
| R5 (again) | the second W5 | as R5; the first W5's prior lines stay the ones it restores to |
| R6 | W6 | as before. The terms stay: they are plan 1x's now |
| R7a | W7a | none by script: the age key is the backup's identity and is kept and reported, as R7 keeps the wallet |
| R10a | W10a | the funder wallet is kept and reported (it holds faucet coins) |
| R10c | W10c | none: the house's coins stay; reported |
| R10d | W10d | none: the USDT `gain` stays in the journal; reported. A second `gain` needs both operators again |
| R10b | W10b | `pilot-reset-identity.sh abandon` of the custody-smoke address, then its local files removed |
| RCP | CP | none: the one-shot real-money journal stays with spec 1m section 9's retention; its residual house funds are reported, and no replenishment or second funding follows |

### 16.4 What the builder builds

Each row is a failing check first, then its code.

| # | Check | Red how |
|---|---|---|
| L.1 | `launch_terms_sh_writes_plan_1z_section_5s_file` (`check/pilot_deploy.sh`: two keys made by OpenSSL, in either order; the output equals plan 1z section 5's file with the keys rising, mode 0600; a key not 64 hex or two equal keys refused; and the real binary launches an empty test journal with it, through `check/test_env.sh`) | no script |
| L.2 | `the_play_installs_the_terms_and_refuses_a_journal_launched_without_them` (`check/pilot_play.py` in its container: a fresh host gets the file 0400 `fbx` and the exchange's `FBX_LAUNCH_TERMS`; a host with `master_key` and no terms file is refused before any change; a host whose file differs is refused; after `pilot-wipe.sh` the play passes) | the overlay alone mounts the file |
| L.2b | `the_terms_overlay_follows_the_hosts_file` (`check/pilot_play.py` in its container, the real `docker compose config` and a real start of the exchange image on a test journal: (1) a fresh host with no terms file starts at format 1, no `FBX_LAUNCH_TERMS`, no mount, and seq 1 is a format-1 launch; (2) a fresh host with the file starts at format 2 equal to the file; (3) a restart of each keeps its format; (4) a play on the format-2 host with the build machine's file removed keeps the host's file and overlay and is refused; (5) the overlay's mount with the file removed stops the start, never mounts a directory) | the overlay mounts unconditionally (fact 51) |
| L.3 | K.1 changed: `the_custody_overlay_adds_only_the_listeners` (no `FBX_LAUNCH_TERMS` in the custody overlay; `compose.pilot-terms.yaml` holds only the setting and its long-syntax mount with `create_host_path: false`) | the overlay keeps the two lines |
| L.4 | `relaunch_refuses_a_host_with_a_tester_identity` (`check/pilot_rollout_selftest.py`: an identity that is not `smoke-*` stops 1x W10 before the wipe unless `testers_told=yes`, which is journaled; the journal's head is journaled first) | no guard |
| L.6 | `the_terms_rule_runs_before_make_secrets` (`check/pilot_play.py`: on a fresh host with a terms file, the refusal check reads no `master_key` the same play made) | the rule after `make-secrets.sh` |
| L.5 | `pilot_launch_terms_reads_seq_1_and_compares` (`check/pilot_launch_terms_selftest.py` on recorded lines: a format-2 launch equal to the file passes; a format-1 launch, other keys, other limits each fail) | no judge |
| T5.1 | `w5_installs_exchange_files_0400_fbx_and_its_gate_reads_all_eight` (`check/pilot_cert_rollout_selftest.py`; the gate reads seven files, four exchange and three custody: the name's "eight" is kept so the check id does not change) | `install -m 0444 -o root` |
| D.1 | `drill_container_has_no_swap_and_no_network`, **on the designated swap runner only** (a CI job with its own runner label, `swap`, on one host with active swap; its first step fails if `/proc/swaps` lists no device, never skips; inside, `memory.swap.max` 0, no interface but `lo`, `ulimit -c` 0; a planted write beyond the memory limit is killed and `memory.swap.current` stays 0). Which DL380 has swap is **OPEN** (`swapon --show` on each, not run here); the owner names it, else one gets a swap file | `--memory-swap` left out |
| D.1b | `drill_container_works_without_host_swap_and_fails_closed` (ordinary CI, any runner: the drill container still reads `memory.swap.max` 0; `restore`'s judge, run on recorded `/proc/swaps` and cgroup files as the existing guard reads them (`deploy/pilot-cert/testnet4-wallet.sh:190-200`), accepts no swap device, accepts swap with `memory.swap.max` 0, refuses swap with `max`, and refuses an unreadable `/proc/swaps` or cgroup file) | the guard knows only `noswap` |
| P.2 | `a_play_without_the_leaf_keys_keeps_the_custody_listeners` (`check/pilot_deploy.sh`: `pilot-play.sh` on a host with `custody-listeners.conf` and no keys is refused before Ansible) | the drop-in removed (fact 49) |
| D.2 | S5.7 extended: `restore_accepts_swap_max_0_and_refuses_swap_max_max` (with swap active: a cgroup with `memory.swap.max` 0 passes, `max` is refused before any node) | the `noswap` rule alone |
| D.3 | `drill_keygen_never_overwrites_and_writes_0600` | no `keygen` |
| F.1 | `funder_is_unencrypted_and_never_the_custody_wallet` (in the slice 5 container: `funder` makes `fbx-smoke-funder`, a rerun reuses it, a wallet named `fbx-pilot-testnet4` is refused) | no subcommand |
| R.1 | `reconciliation_reader_maps_the_newest_btc_record` (recorded whole journal lines, envelope included: `at` from the envelope's `time`; difference `"0"` gives no differences; another gives one; no record, or only one older than the run, fails; a fresh record whose `cut.seq` is before the run's last custody record fails "stale cut"; a fresh record whose `bitcoin-testnet4` height is below the run's last block fails "stale chain reading"; another generation's line is ignored; a malformed `time` fails; the SQL runs in a read-only transaction) | no reader |
| K.4 | `enrol_makes_one_withdraw_key_bound_to_the_32` (on the local identity stack, as `pilot_identity_local.py`; settles S-5's bodies first) | no `enrol` |
| E.11 | `smoke_runs_inside_the_caps` (`pilot_custody_smoke_selftest.py` on recorded `limits_usage` answers and funder transactions: N or a day sum too high refuses the run before any send; an uncredited funder send to the deposit address counts toward N; a requested, uncompleted withdrawal counts toward the day; a route error, a stale position or an unmatched send refuses; withdrawals equal deposits; a house below 2 x 5,000 is refused) | `WITHDRAW_SAT` 12,000 and no guard |
| E.12 | `limits_usage_answers_the_writers_own_sums` (fbx-api HTTP test on the operator listener against a real test journal: after a credit, a credit out of suspense, a request, a completion and a reversal, `net` and the day sums equal what `request_check` and `over_net` use; the custody listener and the public listener answer 404; the route writes nothing) | no route |
| F.2 | `funder_sends_carry_a_fee_rate_and_the_fee_cap` (self-test on recorded `sendtoaddress` and `gettransaction` answers: a send without `fee_rate` is refused before sending; a fee over `FUNDER_FEE_CAP_SAT` refuses the run) | no fee setting (fact 54) |
| FA.1 | `a_faucet_listing_usdt_pays_usdt_only_and_never_needs_the_btc_house` (fbx-server, the rule in 16.2 gap 5: terms with a BTC rail and `faucet_assets` `["USDT"]`; a claim credits 10,000 USDT and no BTC, draws only the USDT house and does not need the BTC house, answers `faucet_empty` when the USDT house is short, once per account per UTC day; a replay gives the same balances and records). `a_faucet_listing_no_asset_refuses_every_claim_with_a_typed_reason` (`[]`: `faucet_closed`, writes nothing, even with both houses funded). Journal crate: terms without the field decode and re-encode every existing vector line byte for byte; a list loads into the `launch` and `format_upgrade` and back; a bad list is refused at load and in a line; under format 2 a claim may credit one of the two. Python: `journal_lines.py` passes the new vector file, and its self-test refuses a claim off the list, a bad list and a claim under `[]` | no field (`book.rs:1913-1915` needs both houses) |
| FA.2 | `a_format_1_faucet_is_unchanged` (a format-1 journal still mints 0.1 BTC and 10,000 USDT; a replay of a recorded format-1 journal gives the same state) | none needed: the existing tests and vectors guard it, unchanged (`git diff` shows no vector file) |
| FA.3 | `pilot_smoke.py` 5.5 on terms whose `faucet_assets` is `["USDT"]` expects USDT only (`pilot_smoke_selftest.py` on recorded answers) | 5.5 expects both assets |
| S.1 | `check/pilot_smoke.py`'s terms read: a missing terms file is `FAIL 5.14` and every later check still runs (`pilot_smoke_selftest.py`, the `cat` exiting 1) | the read aborts the run (rollout p1-20261126, 2026-11-27) |
| S.2 | `pilot_smoke.py --trading-only` (16.6): 5.14-5.16 replaced by one check that `/v1/rails` answers no rail; the count is 14; refused once the host has a terms file | no flag |

Owner-only: question 11 (the faucet, first), question 9 (the keys), the funder's faucet
requests if a site needs a personal login, question 10, and naming the swap runner (D.1).

### 16.5 For the owner (each with a recommended default)

11. **Answered 2026-11-29: yes.** How testers get coins on the rails journal (plan 1za question
    1)? A USDT-only faucet once custody is present, with BTC by real deposits from public
    faucets. The custody launch terms list `faucet_assets` `["USDT"]` (16.2, gap 5). Option (a)
    needs 0.1 tBTC in the house per claim, which public faucets do not give. Slice FA and step
    W10d follow the answer (16.2, gap 5; 16.3).
9. Which two Ed25519 keys sign this testnet journal (plan 1z question 1)? Default: the two
   `ssh-keygen -t ed25519` keys of `docs/pilot-runbook.md`, "Operator keys and signed records"
   (plan 1zq), one on each device. You send only the two `.pub` lines; `fbx-operator key`
   prints each as the 64 hex `launch-terms.sh` takes. They later sign the USDT `gain` and any
   `limits_change`.
10. Wipe the pilot host's journal, identities and keys and relaunch with the terms, before any
    tester is invited (question 8)? Default: yes. Nothing of value is lost today.
12. Run the drill in a container under the `docker` group, which is root on this box in effect?
    Default: yes.
13. Which CI host is the designated swap runner for D.1? Default: one DL380 with a swap file,
    labelled `swap`.

### 16.6 Trading-only first

**Works for an invited tester today** (format-1 journal, invites enforced, rollout p1-20261126):
- Sign-up by invitation with the SES code, and sign-in with password and TOTP: 5.1 to 5.4 `PASS`
  live on 2026-11-27.
- The faucet: on this journal a claim mints 0.1 BTC and 10,000 USDT, once per UTC day (fact 42).
  From the code; **not run live** (5.5 never ran).
- Orders and fills: `/v1/markets` answers 200 (16 of 16, 2026-11-27); a live order **not run**.

**Does not work:** deposits and withdrawals. No custody runs, and the journal has no rail.

**Before inviting:**
1. Session lifespan back to `24h`: 1x runbook step 13 (`pilot-play.sh <commit>`; fact 48), with
   no terms file on the build machine, so the play keeps the format-1 journal (16.2, gap 1).
2. A green trading smoke. Today the smoke aborts at the terms read (S.1), so S.1 and S.2 must
   land first. Then `pilot_smoke.py --trading-only` twice, 14 `PASS`, and the 1x breaks.
3. The testers are told that the journal will be wiped once, before deposits open.

**What the later wipe costs them** (fact 40): their identities and sessions, their accounts,
balances, open orders, history and API keys. They register again with the same invited address
(the invite list comes from `~/.config/fbx/pilot-invites`) and enrol TOTP again. Their records
stay in the test bucket until it expires them. On the rails journal the faucet is empty until
owner question 11 is done, so trading pauses until then.

**Cost of trading first:** two smoke checks to build (S.1, S.2), a second smoke cycle, and one
tester-visible reset. **Recommended:** invite for trading only if the custody steps will take
more than a few days; otherwise go straight to the relaunch.

### 16.7 Codex review round 1 and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/plan-1zb-s16-codex1.txt` (Codex,
section 16 only; 6 findings). The overseer's default ruling was ACCEPT unless the code proves a
finding wrong. Each was checked in this worktree; none was wrong.

1. **ACCEPTED.** The overlay's setting and mount are unconditional
   (`deploy/aws/compose.pilot-custody.yaml:16`, `:19`), and a short-syntax mount of a missing
   file makes a directory (fact 51). Changed: a separate `compose.pilot-terms.yaml`, long syntax
   with `create_host_path: false`, added only when the host holds the terms file; new L.2b tests
   fresh format-1 and format-2 starts, their restarts, and a missing local file (16.2 gap 1,
   16.4).
2. **ACCEPTED.** The faucet needs both houses (`crates/fbx-server/src/book.rs:1913-1915`), yet
   1x 11-13's 5.5 followed W11 with no faucet slice. Changed: question 11 is first in 16.5 and
   marked open; slice FA (FA.1-FA.3, test first) and step W10d (its funding) are explicit steps
   before W11 in 16.3 (16.2 gap 5).
3. **ACCEPTED.** The guard counted only the smoke's own runs, though the smoke sends before its
   checks finish (`check/pilot_custody_smoke.py:360`, `:463-475`). Changed: a read-only
   operator route `limits_usage` answers the writer's own N and day sums
   (`crates/fbx-server/src/ledgers.rs:2061`, `:2398-2456`); the guard adds uncredited sends and
   fails closed; E.11 rewritten, E.12 new (16.2 gap 4, fact 53).
4. **ACCEPTED.** 150,000 sat in 16.2 and 250,000 in W10a disagreed, and the 5,000 cap is the
   custody withdrawal's fee, not the funder's (`pilot_custody_smoke.py:129-130`, `:360`).
   Changed: one gate, 194,000 sat, derived from counted sends (8 runs, 16 sends); the house gets
   80,000 for 16 withdrawals; funder sends carry `fee_rate` and `FUNDER_FEE_CAP_SAT`; F.2 new
   (16.2 gap 4, 16.3, fact 54).
5. **ACCEPTED.** The reconciliation body has no `at` (`crates/fbx-journal/src/custody_kinds.rs:2168-2184`).
   Changed: the reader parses the envelope's `time` (`record.rs:867-876`, `:1208-1210`) and
   checks that `cut.seq` and the testnet4 height cover the run; R.1 adds the stale-cut and
   stale-height cases (16.2 gap 4, fact 52).
6. **ACCEPTED.** D.1 failed on any runner without swap. Changed: D.1 runs only on a designated
   swap runner (owner question 13); new D.1b tests the no-swap branch and fail-closed reads on
   ordinary CI (16.4).

Also added from the overseer, not from the review: the 2026-11-29 plan 1j wipe (format 1, no
rail terms) does not replace this rollout's own wipe and relaunch, and c1's W5 must run again
after it (start of section 16).

### 16.8 Build 5 deploy slices: Codex review round 1 and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/1zb-gaps-codex1.txt` (Codex, PR #247 at
`e54f5141`; 5 findings). The overseer ruled on each; each ruling was checked against the code.

1. **A forced restart could start the journal without the terms (taken, the second way).** The
   terms copy notified the restart (`deploy/aws/ansible/pilot-phase.yml:141-149`) before
   `host.env` set `FBX_TERMS_COMPOSE` (`:216-241`), and `force_handlers` runs the restart after a
   failure in between. A host upgraded from `main` has a worse gap: its unit and its custody
   drop-in name no terms at all (`git show 0973c7c6:deploy/aws/fbx-pilot.service`), and the play
   rewrote them only after the phase tasks. The overseer preferred the unit working the terms out
   from the file at start. That needs a start script in the base unit and both drop-ins, and the
   rollout rig, which plants the real unit (`check/pilot_cert_rollout_selftest.py:248-250`),
   would plant the script too. **The plan takes the overseer's second way instead**, with the
   same guarantee: in one play, before the terms reach the host and before `make-secrets.sh`,
   (a) the unit and both drop-ins are written (`pilot-unit.yml`, from the phase tasks), and
   (b) `host.env` names `compose.pilot-terms.yaml` whenever the build machine holds the terms
   file. So from the moment the file can exist on the host, every start names it, and a start
   with `host.env` naming it and no file fails (fact 51). Check **L.7**
   `a_failed_play_never_starts_the_journal_without_its_terms` (`check/pilot_play.py`, a systemd
   test host with a recording `docker`): a wiped host with `main`'s unit, a stale custody
   drop-in and an old `host.env` gets a terms file and a play that fails after the copy; every
   `compose up` the forced restart makes while the host holds the file names the overlay, and
   one is made. K.3 adds: the custody drop-in is written or removed before the terms are copied.
2. **A refused play changed the host (taken).** `pilot.yml` ran `pilot-common.yml` and made
   Caddy's directories before the terms rule. The phase assert and the terms rule move to a new
   `pilot-terms.yml`, the play's first import; it holds only `stat` and `assert`. The other
   refusals stay where Docker is installed. Check **L.8**
   `a_refused_terms_play_changes_nothing_on_a_fresh_host`: the rule is the first task, its file
   reads only, and a production play with a terms file on a never-played host leaves `/opt`,
   `/etc/systemd/system` and the `fbx` user as they were. The test host now runs the tasks of
   `pilot.yml` itself up to the phase tasks, `pilot-common.yml` replaced by its user and
   directory tasks, so the order under test is the play's.
3. **An interrupted first play could not be rerun (taken, adapted).** `master_key` was made
   (`pilot-phase.yml:134-139`) before the terms were copied, and the rule reads `master_key` as
   a launched journal. Copying the terms into the secrets folder first does not work:
   `make-secrets.sh` refuses a folder that is not empty (`deploy/make-secrets.sh:6-11`) and
   renames its whole folder into place (`:58`). So `make-secrets.sh <dir> [<terms file>]` takes
   the terms as an optional second argument and puts them in the same rename: `master_key` and
   `launch-terms.json` appear together or not at all. The play stages the build machine's file
   in `/opt/fbx/state` for it, then removes the staged copy. Check **L.9**
   `an_interrupted_first_play_reruns_with_its_terms`: a `make-secrets.sh` that exits 1 just after
   making the secrets stops the first play; the rerun passes and installs the terms.
4. **`mv -n` could report success for other terms (taken).** `launch-terms.sh` refuses when its
   work file is still there after the move: another run made the file in between. L.1 adds the
   race through an `mv` on `PATH` that makes the destination first.
5. **Preflight missed base tools (taken).** `rollout.sh` itself calls `bash`, `cat`, `chmod`,
   `cp`, `dirname`, `mkdir`, `mv`, `paste`, `rm`, `sed`, `tail`, `touch` and `tr` (lines 50,
   57-58, 125, 155, 240, 260-266, 284, 309, 325, 339-346, 367), and preflight named none. They
   join its base list. PF.1 adds: preflight with each of them missing fails and names it.

Not changed: the custody overlay play (`pilot-custody-overlay.yml`, W6) keeps its own copy of
the custody tasks; it writes the same drop-in with `$FBX_TERMS_COMPOSE`.

### 16.9 Build 5 deploy slices: Codex review round 2 and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/1zb-gaps-codex2.txt` (Codex, PR #247 at
`dff7322e`; 3 findings). The overseer ruled on each. Each ruling was checked against the code at
`934859e9`. None was wrong. One detail of ruling 1 was corrected (the reboot), as noted below.
The invariant all three serve is: **an exchange never starts on a journal without its declared
terms**.

1. **The unit systemd has loaded can be `main`'s (taken).**
   - **The gap.** `pilot-unit.yml:1-6` writes the new unit with no daemon-reload. The first
     reload is the restart handler (`pilot.yml:139-143`) or the last task (`pilot.yml:116-121`).
     Until then systemd runs the unit it loaded at boot.
   - **How it happens.** Take a host upgraded from `main` and wiped with `pilot-wipe.sh`, which
     stops the unit. A reboot before the play loads `main`'s unit from disk. That unit fails with
     no secrets: `docker compose config` with an empty secrets folder exits 1 with
     `env file .../kratos-database.env not found` (Compose 5.8.1, run 2026-12-02). So
     `Restart=on-failure` (`fbx-pilot.service:15-16`) retries every 30 s with `main`'s
     `ExecStart`, which never names `$FBX_TERMS_COMPOSE`. Then `make-secrets.sh` makes
     `master_key` and the terms (`pilot-phase.yml:153-158`), and the next retry starts that
     journal without the terms overlay.
   - **The correction.** A reboot reads the unit files from disk, so a reboot after the unit
     task runs the new unit. A reboot before it runs `main`'s unit only while the host holds no
     secrets, and that start fails as shown above. The rest of the ruling stands.
   - **The guard: `ConditionPathExists=!/opt/fbx/terms-pending` in `fbx-pilot.service`.**
     systemd skips a start whose condition is false. A skip is not a failure, so
     `Restart=on-failure` does not retry it. Why not a mask:
     - `systemctl mask` refuses a unit whose file is in `/etc/systemd/system` ("File ... already
       exists", systemd-devel 2019-03-22; Launchpad bug 1868909).
     - `/etc` ranks above `/run` in the unit search path (`man 5 systemd.unit`), so a
       `--runtime` mask in `/run` would not hide the `/etc` file. This was not spiked here.
     - A runtime mask is also gone after a reboot. The file the condition reads stays.
     The condition is negative so that a host already holding a journal needs no new file and
     never stops. The rollout rig plants the real unit and has no such file
     (`check/pilot_cert_rollout_selftest.py:251`).
   - **The order in the phase tasks**, only on a host with no `master_key` when the play began:
     1. Write `/opt/fbx/terms-pending`.
     2. Stop `fbx-pilot` if its unit file exists. A stop cancels a pending automatic restart.
     3. Write the unit and the drop-ins.
     4. `daemon-reload` at once, before `host.env`, the secrets or the terms. This step runs on
        every host.
     5. Place the secrets and the terms, and check them (item 2).
     6. Remove `/opt/fbx/terms-pending`. This step runs on every host.
   - **What this guarantees.** From step 1 until step 6, no start runs on the new unit, whether
     it comes from a restart, from `force_handlers` or from a reboot. The old unit can no longer
     restart itself after step 2. A failed play leaves the file in place, so the stack stays
     down until a rerun finishes. That is fail-closed.
   - **Check L.7** `a_play_cut_at_any_task_never_starts_the_journal_without_its_terms`
     (`check/pilot_play.py`). It is red on `934859e9`.
     - **The host.** A systemd Debian 13 test host upgraded from `main` and wiped: `main`'s real
       unit with `Restart=on-failure`, `main`'s custody drop-in and an old `host.env`. A test
       drop-in sets `RestartSec=1` and `StartLimitIntervalSec=0` so that the restart loop runs
       within the check. A recording `docker` fails `compose up` while `master_key` is absent,
       so the loop really runs.
     - **What it does at each cut.** The play is cut after every task from the phase marker
       to just before Kratos's SMTP file. After each cut, the unit gets 3 s to restart itself.
       Then, from the first task after the unit's own tasks, comes a `systemctl start` with no
       `daemon-reload`, which runs whatever unit systemd has loaded. Last comes a simulated
       reboot (`daemon-reload`, then a restart).
     - **Why the start without a reload.** The stop and the reload each close the gap alone,
       so without that start a build missing the reload would pass. Between the unit task and
       the reload, a hand-made start still runs `main`'s unit. That start finds no secrets and
       fails (the fact pinned above), so the check leaves those few cuts out.
     - **What it asserts.** No `compose up` ever runs while `master_key` exists unless it
       names `compose.pilot-terms.yaml` and the terms file exists. Once the play has written
       the unit, no `compose up` runs at all until the last cut. At the last cut, the
       simulated reboot starts the stack with the overlay, so the guard does not block for
       good.
     - **Non-vacuous.** Before each cut, the old unit has restarted itself at least twice.
   - **K.3:** keeps its order rule, under the terms task's new name (item 2).
2. **The terms source was read three times and checked once (taken as P2).**
   - **The gap.** The terms rule checks the build machine's file
     (`pilot-terms.yml:7-14`, `:29-36`). The play then copies the source again to stage it
     (`pilot-phase.yml:144-151`) and a third time over the installed terms (`:165-173`). Neither
     copy is compared with the checksum the rule checked.
   - **The fix.**
     - **One copy from the source.** The staged copy takes Ansible `copy`'s own `validate`: the
       file is written only if its SHA-256 is the one checked. A `stat` of the staged file then
       asserts the same checksum, because `copy` skips `validate` when the destination already
       holds the same bytes.
     - **The second copy goes.** After `make-secrets.sh`, the installed file's SHA-256 must
       equal the checked one. A `file` task then sets 0400 `fbx` (renamed "The launch terms,
       0400 to the fbx user").
     - **The last read.** The source is read once more, by `stat` only, before
       `/opt/fbx/terms-pending` is removed. A file that changed, appeared or went away refuses
       the play, and the pending file keeps the stack down.
   - **What "host unchanged from that point" means here.** No byte of the replaced file
     reaches the host. A replacement before the staging copy is refused there, before
     `make-secrets.sh`. A later one is refused before the stack may start, with the checked
     terms installed.
   - **Check L.10** `a_terms_file_replaced_mid_play_is_refused_and_never_reaches_the_host`.
     - **When it replaces the file.** After the terms rule, just before `make-secrets.sh`, and
       just after it.
     - **What it asserts.** Each play is refused. Nothing under `/opt` holds the replacement.
       The staged file is gone or equals the checked one. The installed terms, when present,
       equal the checked ones. `/opt/fbx/terms-pending` is still there, so no start can follow.
3. **Refusals ran after `pilot-common.yml` (taken).**
   - **The gap.** `pilot.yml:15-16` runs `pilot-common.yml` (packages, chrony, sshd, Docker, the
     `fbx` user, directories) before the input asserts in `pilot-phase.yml:1-69`. `force_handlers`
     (`pilot.yml:4`) then applies what was notified.
   - **The fix.** `pilot-terms.yml` becomes `pilot-inputs.yml`, still the first import. It
     holds every refusal and only reads, using `stat`, `slurp`, `find`, `assert`, `set_fact`
     and one `docker volume ls`. In order:
     - the phase;
     - every variable the play needs (`pilot_domain`, the four `images`, `registry`, the buckets,
       the regions, `aws_account_id`);
     - the invite file;
     - the SMTP file and its mode;
     - the custody settings' shape (moved from `pilot-unit.yml`);
     - `stack.tf`'s test expiry;
     - the terms rule;
     - the phase marker;
     - an unmarked host's state.
   - **An unmarked host's state** is read before Docker is installed. If `/usr/bin/docker` is
     there, Docker must answer `docker volume ls`; if not, `/var/lib/docker/volumes/fbx_postgres`
     must be absent. One behaviour changes: a never-played host with Docker installed but
     stopped is now refused ("Docker did not answer"). Before, the play started Docker first.
   - **Check L.8** `a_refused_play_changes_nothing_on_the_host`.
     - **The structure.** The first import holds the terms rule and only read-only modules.
     - **The refusals.** On one Debian 13 test host, each refusal runs in turn: terms in
       production, no invite file, a 0644 SMTP file, no `pilot_domain`, an unknown phase,
       malformed `custody_listeners`, a marker of the other phase, an unmarked host holding
       secrets, and Docker down.
     - **What it compares.** A manifest of the host taken before and after each refusal: path,
       type, mode, owner, size and file mtime for the whole root filesystem, minus `/proc`,
       `/sys`, `/dev`, `/run`, `/tmp`, `/var/log`, `/var/cache`, `/var/lib/docker`,
       `/root/.ansible` and `__pycache__`. It adds the SHA-256 of every file under `/etc`,
       `/opt`, `/root`, `/usr/local` and `/var/lib`, and the Docker volumes. The two must be
       equal.

Test plumbing:
- Every non-systemd test host gets the recording `systemctl` that 3.7 already used. It now
  answers `show` as loaded and inactive, so the play's stop and daemon-reload run there.
- The harness passes `registry`.
- `run_play` can leave out a variable.

Wrong builds (each must turn its check red at run time): L.7 without the daemon-reload, and
without the stop; L.10 with the second copy from the source back; L.8 with the invite asserts
back after `pilot-common.yml`; K.3 with the old task name.

#### 16.9.1 Codex review round 3 (`1zb-gaps-codex3.txt`, 3 findings, all taken)

1. **A source re-read on a journal host refused after changes (P2).** The last read of the
   build machine's terms ran on every host. On a host whose journal existed before the play,
   it refused after `host.env` and the unit were written, and `force_handlers` restarted the
   stack. The terms were the checked ones, but the message "stays stopped" was false there.
   Changed: the last read runs only on a new journal, where `/opt/fbx/terms-pending` holds the
   stack. On a journal host, no task reads the source after the rule. The installed terms
   stay the checked ones, and the next play refuses the difference (L.2). L.10 adds this case:
   the play passes, the host keeps the checked terms, and the next play is refused.
2. **L.7 stubbed the restart handler and waited a fixed 3 s (P2).** Changed:
   - The handler stays a stand-in at each cut. Run for real, it ended every cut with a
     `daemon-reload` that replaced `main`'s loaded unit. That hid the very gap the cut looks
     for: a play still running past that task, whose handlers have not run (red run
     2026-12-01: on `934859e9`, L.7 found only a handler exit). The simulated reboot is the
     handler's own two steps (`daemon-reload`, then a restart, `pilot.yml:139-143`), so it
     also covers `force_handlers` after a failure at that task.
   - The wait for the unit's own restart reads the unit's state. If systemd holds a pending
     automatic restart (`activating`/`auto-restart`), L.7 waits, up to 30 s, until two more
     `compose up` calls are recorded. If not, none can come.
   - The reboot stays a simulation: `daemon-reload`, which re-reads every unit file as a boot
     does, then a restart. The guard file lives in `/opt`, which a reboot keeps.
3. **L.10 accepted any failure (P3).** Changed: each case must fail with its own refusal:
   - "failed to validate" when the file changes before the staging copy;
   - "changed during the play" when it changes after.

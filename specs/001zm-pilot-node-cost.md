# Plan 1zm: the pilot custody node at a lower cost

Status: draft plan, 2026-12-02. Risk tier A (the custody node and its only way in). It amends
spec 1p (`specs/001p-pilot-host-and-operations.md`) sections 4, 7, 11, 17 (decision 15) and 18.
Owner decision 2026-12-02, after November's bill: (1) resize the node now, no week of measuring;
(2) replace the NAT gateway with a NAT instance, rehearsal first; (3) alert at about US$240 until
the savings land. Two slices, applied separately: **A** (resize, built in this pull request) and
**B** (NAT instance, planned here, built after this plan is approved).

## 1. Facts, each with the command that reads it

Read-only, 2026-12-02, `--profile fbx-pilot --region us-east-1` on every `aws` call.

| # | Fact | Command |
|---|---|---|
| F1 | `fbx-pilot-custody` i-011bee10bcf21df2a is `m7i.large`, `us-east-1a`, x86_64, `uefi-preferred`, IMDSv2 required, hop limit 1, no public address, no user data, `DisableApiStop` false; node volume vol-0f0ed20744403daa4 on `/dev/sdf` with `DeleteOnTermination` false | `aws ec2 describe-instances --instance-ids i-011bee10bcf21df2a`; `aws ec2 describe-instance-attribute --attribute userData` (null) and `--attribute disableApiStop` |
| F2 | Memory 7.8 GiB, `bitcoind` RSS 4.2 GiB, no swap, `dbcache=4000` (`deploy/pilot/ansible/pins.json`) | the owner's brief of 2026-12-02 (read on the node) |
| F3 | CPU, 7 days to 2026-12-02 04:00Z: average 1.46% and 1.76%, maximum 30.4% (one 5-minute peak); the busiest hour averaged 2.8% | `aws cloudwatch get-metric-statistics --namespace AWS/EC2 --metric-name CPUUtilization --dimensions Name=InstanceId,Value=i-011bee10bcf21df2a --period 604800 --statistics Average Maximum`, and `--period 3600` |
| F4 | `t3a.medium`: 2 vCPU, 4096 MiB, AMD, x86_64, Nitro, NVMe, EBS-optimised by default (350 Mbps, 2,000 IOPS baseline), burstable, offered in `us-east-1a`. `t3a.large`: 8192 MiB, 695 Mbps, 4,000 IOPS. `m7i.large`: 8192 MiB, Intel, 650 Mbps, 3,600 IOPS | `aws ec2 describe-instance-types --instance-types m7i.large t3a.medium t3a.large`; `aws ec2 describe-instance-type-offerings --location-type availability-zone --filters Name=location,Values=us-east-1a` |
| F5 | On-demand Linux, us-east-1, effective 2026-11-01: `m7i.large` US$0.1008/h, `t3a.large` US$0.0752/h, `t3.medium` US$0.0416/h, `t3a.medium` US$0.0376/h, `t3a.micro` US$0.0094/h, `t3a.nano` US$0.0047/h, `t4g.nano` US$0.0042/h; T3a surplus credits US$0.05 per vCPU-hour | `aws pricing get-products --region us-east-1 --service-code AmazonEC2` with `instanceType`, `location=US East (N. Virginia)`, `operatingSystem=Linux`, `tenancy=Shared`, `preInstalledSw=NA`, `capacitystatus=Used`; `usagetype=CPUCredits:t3a` |
| F6 | NAT gateway US$0.045/h and US$0.045/GB processed; public IPv4 US$0.005/h; interface endpoint US$0.01/h and US$0.01/GB; gp3 US$0.08/GB-month; alarm US$0.10/month; internet egress US$0.09/GB (first 10 TB) | `aws pricing get-products` with `usagetype` `NatGateway-Hours`, `NatGateway-Bytes`, `USE1-PublicIPv4:InUseAddress`, `USE1-VpcEndpoint-Hours`, `USE1-VpcEndpoint-Bytes`, `EBS:VolumeUsage.gp3`, `CW:AlarmMonitorUsage`; `AWSDataTransfer` to `External` |
| F7 | The account's default credit mode for `t3a` is `unlimited` | `aws ec2 get-default-credit-specification --instance-family t3a` |
| F8 | Only the private route table rtb-097e80f7f46f4b9f1 (subnet `10.81.1.0/24`) routes through nat-096bf837aecf6067a; the private subnet holds one interface, the node's; neither subnet has IPv6 | `aws ec2 describe-route-tables --filters Name=route.nat-gateway-id,Values=nat-096bf837aecf6067a`; `aws ec2 describe-network-interfaces --filters Name=subnet-id,Values=subnet-0977919a4dcb0a936`; `aws ec2 describe-subnets` |
| F9 | The node is `Online` in Session Manager (agent 3.3.4793.0) | `aws ssm describe-instance-information` |
| F10 | Budgets: `fbx-pilot-monthly` is **US$200** (not 150), account-wide, from the node module; `fbx-pilot-records-monthly` US$60, filtered to the tag `fbx-part=records` | `aws budgets describe-budgets --account-id 688090942172`; `deploy/pilot/terraform/alarms.tf` `aws_budgets_budget.account`; `deploy/aws/terraform/pilot/main.tf` `aws_budgets_budget.pilot` |
| F11 | The CloudWatch agent publishes only the node volume's `disk used_percent` and ships the measurement log; it publishes no memory metric | `deploy/pilot/ansible/cloudwatch-agent.json.j2` |
| F12 | The node AMI ami-08b275ac6cc5dbefb is Canonical's (owner 099720109477) `ubuntu-noble-24.04-amd64-server-20261108` | `aws ec2 describe-images --image-ids ami-08b275ac6cc5dbefb` |
| F13 | fck-nat: AMIs by account 568608671756, Amazon Linux 2023 based, latest `fck-nat-al2023-hvm-1.4.0-20261109-x86_64-ebs`; last release v1.4.0 on 2026-02-03; not archived | `aws ec2 describe-images --owners 568608671756 --filters Name=name,Values=fck-nat-al2023-*-x86_64-ebs`; `gh api repos/AndrewGuenther/fck-nat/releases` |

## 2. Slice A: resize the node

### 2.1 Choice: `t3a.medium` with `dbcache=1000`, standard credits

**Memory.** Bitcoin Core 30.2's model (sources: `doc/reduce-memory.md`, `src/node/caches.cpp`,
`src/kernel/caches.h`, all at tag v30.2):

- `dbcache` is the total for the caches. The block filter index's cache comes out of it
  (`min(total/8, 1024 MiB)` split between indexes), then the block tree (at most 2 MiB) and the coins
  database (at most 8 MiB); the rest is the UTXO cache. So `blockfilterindex=1` adds no cache on top.
- The mempool is capped by `maxmempool` (default 300 MB = 286 MiB). Its unused part is lent to the
  UTXO cache, so cache plus mempool together stay under `dbcache + maxmempool`.
- `listen=0` caps connections at 11 outbound (8 full relay, 2 block-relay-only, 1 feeler).
- Thread stacks are 8 MiB of address space each, not resident memory.

Arithmetic for `t3a.medium` (MiB; the starred items are estimates the checks in 2.5 measure):

| Part | MiB |
|---|---|
| Memory the kernel reports, 4,096 less about 200* (F2: 8,192 shows as 7.8 GiB) | 3,890* |
| `dbcache` (UTXO cache, filter index 125, block tree 2, coins database 8) | 1,000 |
| mempool at `maxmempool` default | 286 |
| `bitcoind` outside its caches: block index of about 925,000 headers, 11 peers' buffers, LevelDB tables, allocator slack* | 500* |
| Ubuntu, journald, chrony, sshd, SSM agent, CloudWatch agent* | 400* |
| Docker and the fbx-custody service, not yet on the node (1zb's estimate for a node with them: 0.4 GiB together with the agents)* | 300* |
| **Sum** | **2,486** |
| **Left for the page cache and margin, no swap** | **about 1,400 (36%)** |

Bitcoin Core warns only above 75% of memory (`ShouldWarnOversizedDbCache`, 3,072 MiB here).
`dbcache=1000` is the round value that keeps about a third of memory free with the custody service
on. The doc says a smaller `dbcache` matters little after the first sync (F2's 4,000 was the sync
value; spec 1p section 7 said "sized during the first sync and lowered after").

**Why not `t3a.large`** (8 GiB, no configuration change): it costs US$27.45 a month more
(US$54.90 against US$27.45, F5) to hold memory the node at its tip does not need. **Why not
`t3.medium`**: US$2.92 a month more for Intel, which the binary does not need (below).

**CPU and credits.** `t3a.medium` earns 24 credits an hour (20% of each vCPU as a baseline) and
holds at most 576. F3's 1.5% average is far below the baseline even if an older AMD core needs
twice the time, so the balance stays full. The account's default for `t3a` is `unlimited` (F7),
where a busy day bills US$0.05 per vCPU-hour above the baseline; the instance sets
`cpu_credits = "standard"` explicitly, as the certification instance does
(`deploy/pilot-cert/terraform/main.tf`), so it never buys credits. **What throttling means:** at
zero credits the node runs at 20% of each vCPU. At the tip a block arrives about every 10 minutes and
most of its transactions are already checked in the mempool, so 20% keeps up. A full re-sync would
not: after a lost node volume, raise the type for the sync (a stop/start, section 2.3) and lower it
after. A new alarm, `fbx-pilot-node-cpu-credits`, pages when the balance stays below 144 (six hours
of earning) for 15 minutes, from `AWS/EC2` `CPUCreditBalance`, which EC2 publishes every 5 minutes
for every T instance at no charge; the alarm costs US$0.10 a month. At full load on both vCPUs the
node spends a net 96 credits an hour (120 spent, 24 earned), so 144 leaves about 90 minutes before
throttling. **The balance starts at 0 after the type change** (credits are not carried over from
`m7i.large`), so the node starts at its baseline and the alarm is in `ALARM` for about 6 hours
after step 4 of 2.4; that page is expected. Missing data pages (fail closed), so a planned stop
pages too.

**AMD and the release binary.** `bitcoin-30.2-x86_64-linux-gnu.tar.gz` is one reproducible x86_64
build for every x86_64 CPU; it picks its SHA-256 code at start from what the CPU reports, and AMD
EPYC (Zen) has the SHA extensions. Nothing in `bitcoin_install.py` or the builder keys depends on
the CPU maker. Check after the change: `grep "SHA256 implementation" /srv/bitcoin/debug.log | tail -1`.

**IMDS and EBS.** `metadata_options` stays as is (IMDSv2 required, hop limit 1; F1); a type change
does not touch it. Both types are EBS-optimised by default (F4: `EbsOptimizedSupport=default`);
`ebs_optimized` stays unset, as today. `t3a.medium`'s 2,000 IOPS baseline is below the volume's
3,000; at the tip the node does a few reads a second.

### 2.2 What changes

| File | Change |
|---|---|
| `deploy/pilot/terraform/node.tf` | `instance_type = "t3a.medium"`; `credit_specification { cpu_credits = "standard" }` |
| `deploy/pilot/terraform/alarms.tf` | `fbx-pilot-node-cpu-credits`: `AWS/EC2` `CPUCreditBalance`, `InstanceId`, Minimum below 144 for three 5-minute periods, missing data breaching, through the alarm topic |
| `deploy/pilot/ansible/pins.json` | `bitcoin_dbcache_mib` 4000 → 1000 |
| `deploy/pilot/terraform/tests/node.tftest.hcl` | runs `the_custody_instance_is_a_t3a_medium_on_standard_credits` and `a_spent_cpu_credit_balance_pages` |
| `check/bitcoin_conf_selftest.py` | the rendered `bitcoin.conf` must say `dbcache=1000` (it accepted any number before) |
| spec 1p | sections 4, 7, 11, 18 and decision 15 name the new type, `dbcache` and costs |

Each touched test fails on `main`'s code (shown in the pull request by a wrong build: tests
committed before the code).

### 2.3 Stop and start, not replacement

The pinned provider is `hashicorp/aws` 6.73.0 (`deploy/pilot/terraform/.terraform.lock.hcl`). Its
`internal/service/ec2/ec2_instance.go` at tag v6.73.0:

- `instance_type` is `Optional`, `Computed`, not `ForceNew`. A `CustomizeDiff`
  `ForceNewIf(instance_type)` replaces only when the old and new types share no architecture;
  `m7i.large` and `t3a.medium` are both x86_64 (F4), so it does not.
- The update calls `modifyInstanceAttributeWithStopStart` with the new type: stop, modify, start.
- After it, `credit_specification` changes go through `ModifyInstanceCreditSpecification` on the
  existing instance (`d.HasChange("credit_specification") && !d.IsNewResource()`), so the instance
  is already a `t3a` when its mode is set.
- `user_data` would stop and start, or replace with `user_data_replace_on_change`; node.tf sets
  neither, and the instance has none (F1). `lifecycle` ignores only `ami`.

What survives a stop and start: the instance ID, its private address 10.81.1.158 (on the interface),
the root volume and the node volume (EBS), the role, the Session Manager registration. The mount
names the node volume by ID (`srv-bitcoin.mount.j2`, `/dev/disk/by-id/nvme-Amazon_Elastic_Block_Store_…`),
so the NVMe device order does not matter. The offline tests run on mock providers, which never call
the provider's diff code, so they cannot show this; the gate that does is the operator's saved plan
through `check/pilot_node_plan.py`, which fails on any `delete` action (a replacement is
`delete`/`create`).

### 2.4 Operator steps (owner runs; the builder does not)

On the build machine, `AWS_PROFILE=fbx-pilot`, on the merged commit `<c>`:

1. `deploy/pilot/play.sh <c>` while still on `m7i.large`: writes `dbcache=1000` and restarts
   `bitcoind` (handler `Restart bitcoind`). **This comes first**: on 4 GiB with `dbcache=4000` the
   cache would grow until the kernel kills `bitcoind`. Expect `changed` on `bitcoin.conf`, about a
   minute while the old cache flushes.
2. `deploy/pilot/tf.sh plan`, then
   `deploy/pilot/tf.sh show -json | python3 -I check/pilot_node_plan.py` must print `PASS`
   (no deletion), and `deploy/pilot/tf.sh show` must list `aws_instance.custody` as
   `~ update in-place` with `instance_type` and `credit_specification`, plus one new alarm.
   Anything else: stop.
3. Session Manager: `sudo systemctl stop bitcoind` (a clean flush before the stop).
4. `deploy/pilot/tf.sh apply`. **Expected downtime** about 3 to 5 minutes for stop, modify, start;
   `bitcoind` then loads its block index (a few minutes) and catches up the blocks it missed.
5. Checks (all must hold):
   - `aws ec2 describe-instances --instance-ids i-011bee10bcf21df2a --query 'Reservations[0].Instances[0].[InstanceType,PrivateIpAddress,State.Name]'`
     gives `t3a.medium`, `10.81.1.158`, `running`;
     `aws ec2 describe-instance-credit-specifications --instance-ids i-011bee10bcf21df2a` gives `standard`.
   - `aws ssm describe-instance-information` shows the node `Online` within 10 minutes.
   - On the node: `findmnt /srv/bitcoin`; `systemctl is-active bitcoind`;
     `bitcoin-cli -datadir=/srv/bitcoin getblockchaininfo` (`blocks` = `headers` within 30 minutes);
     `grep dbcache /srv/bitcoin/bitcoin.conf` gives 1000; `free -m` and
     `ps -o rss= -C bitcoind`, at 1 hour, 24 hours and 7 days: `available` at least 1,000 MiB and
     `journalctl -k | grep -ci oom` 0.
   - `aws cloudwatch describe-alarms --alarm-names fbx-pilot-node-disk fbx-pilot-node-measure-missing --query 'MetricAlarms[].[AlarmName,StateValue]'`: both `OK` within 2 hours; `fbx-pilot-node-cpu-credits` `OK` within 8 hours (the balance earns 24 an hour from 0).
   - Memory, measured, not spot-checked: install `sysstat` (Ubuntu's, as 1zb fact 32) and run
     `sadc -S XALL 5` for 7 days; `sadf -j` gives `MemAvailable` every 5 s. **Rollback trigger**:
     any sample under 500 MiB, any `oom-kill` line in `journalctl -k`, or `bitcoind` restarted by
     systemd; then step 6 at once.
6. **Rollback** (memory short, or the node misbehaves): check out the commit before `<c>`,
   `deploy/pilot/tf.sh plan` (back to `m7i.large`; the credit block's removal is a no-op by the
   provider's diff rule; the credit alarm goes) and `apply`, then `deploy/pilot/play.sh <that commit>`
   for `dbcache=4000`: the bigger instance first, the bigger cache after.
   Same stop/start, same 3 to 5 minutes. In a hurry, the same by hand:
   `aws ec2 stop-instances`, `aws ec2 modify-instance-attribute --instance-type m7i.large`,
   `aws ec2 start-instances`, and Terraform afterwards.

### 2.5 Not proven by this slice

The 500 MiB and 400 MiB estimates and the custody service's 300 MiB are estimates; the margin of
about 1,400 MiB is what absorbs an error in them. Step 5's 7-day sampling measures the first two
with a hard rollback trigger; the service's comes with 1zb, and question 2's memory alarm should be
in place before it. A reindex or re-sync is not run on this size (2.1). A memory alarm needs the agent to publish `mem_available` first
(F11): see section 5, question 2.

## 3. Slice B: replace the NAT gateway (plan; built after approval)

### 3.1 Build or buy (searched 2026-12-02)

Searched: "fck-nat NAT instance AMI", AWS's own NAT instance guide
(<https://docs.aws.amazon.com/vpc/latest/userguide/work-with-nat-instances.html>, read
2026-12-02: IP forwarding by sysctl, masquerade on the primary interface, source/destination
check off, route the private subnet to the instance), fck-nat's docs (<https://fck-nat.dev/stable/>)
and Red Hat's nftables NAT guide.

| Option | Monthly | Availability | Patching | Security for a custody network |
|---|---|---|---|---|
| (a) fck-nat AMI on `t3a.micro` | 6.86 + IPv4 3.65 + 8 GB root 0.64 = **11.15** | one instance; optional ASG mode | replace the AMI when its author publishes (last release 2026-02-03, F13) | a third party's image (one person's account, 568608671756) carries every packet of the custody node |
| (b) **our NAT instance**: the node's own Canonical Ubuntu AMI (F12), `t3a.micro`, nftables masquerade from user data | **11.15** | one instance; EC2 simplified automatic recovery for a host failure | Ubuntu's unattended upgrades, as the node; the same AMI pin | no new image supplier; a few lines we can read |
| (c) no NAT: a public IPv4 on the node, no inbound rule | **3.65** | no extra part | none | loses spec 1p section 4's "no public address": one security group or route mistake exposes the custody host directly to the internet; moving the node to the public subnet would replace the instance (`subnet_id` forces new) |
| (d) keep the gateway | 32.85 + 3.65 = **36.50**, plus US$0.045/GB | managed by AWS within the one zone | none | AWS's |

VPC endpoints do not remove the need: `bitcoind`'s peers, the explorers, the price sources and apt
need the internet anyway, and the three Session Manager endpoints alone (`ssm`, `ssmmessages`,
`ec2messages`) cost 3 × 7.30 = US$21.90 a month (F6), most of the saving. `check/pilot_node.sh`
also forbids `aws_vpc_endpoint` today.

**Pick (b).** Same cost as (a) without a new image supplier in the custody path; (c) gives up the
custody host's last network layer for US$7.50 a month; (d) is what the owner decided to drop.
`t3a.micro` (1 GiB), not `t3a.nano` (512 MiB): Ubuntu with the SSM agent and unattended upgrades
is tight in 512 MiB, for US$3.43 a month more. Standard credits, like the node.

**Saving:** 36.50 − 11.15 − 0.10 (the status alarm) = **US$25.25 a month**, plus US$0.045 per GB through the gateway (US$34.50
in November's sync month). Internet egress (US$0.09/GB) is the same either way.

### 3.2 Design

- `aws_instance.nat`: ami `var.custody_ami`, `t3a.micro`, public subnet, `source_dest_check = false`,
  standard credits, IMDSv2 required, hop limit 1, no key pair, its own role with
  `AmazonSSMManagedInstanceCore` only, root 8 GB encrypted gp3, `user_data_replace_on_change = true`.
- User data (cloud-init, a `templatefile` with the private subnet's CIDR as its one input):
  `net.ipv4.ip_forward=1` in `/etc/sysctl.d/`, and an nftables table `inet fbx_nat` with
  `postrouting` `ip saddr <private CIDR> oifname <primary> masquerade` and a `forward` chain that
  accepts only from the private CIDR out and established/related back; enabled
  `nftables.service` so it survives a reboot.
- `aws_security_group.nat`: inbound all protocols **from `10.81.1.0/24` only** (inline, no separate
  rule resource); outbound all. Nothing inbound from the internet.
- `aws_eip.nat_instance` on the instance. The gateway's address cannot move while the gateway holds
  it, so the address changes; nothing allowlists it today.
- Alarm `fbx-pilot-nat-status`: `AWS/EC2` `StatusCheckFailed` on the NAT instance pages; a dead NAT
  instance also silences the node's measurement log, so `fbx-pilot-node-measure-missing` pages
  within 2 hours as a second path.
- A variable `egress` with values `gateway` (today), `both` (instance up, route still through the
  gateway), `instance` (route through the instance, gateway kept) and `instance_only` (gateway and
  its address gone). Each step is one tfvars change and one saved plan.
- `check/pilot_node.sh`'s graph check changes with it: two instances (custody and NAT), the NAT
  instance alone in the public subnet with its own address, its security group's only inbound source
  the private subnet, and the private route table's default route to exactly one of gateway or
  instance.

**What the node loses while the NAT instance is down** (reboot, patch, host failure): peers drop
and reconnect when it is back (`bitcoind` keeps its chain); Session Manager, the CloudWatch agent
(metrics buffer, then resume), apt and the custody service's calls out wait. chrony uses Amazon
Time Sync at 169.254.169.123 and DNS uses the VPC resolver; neither goes through the NAT. The NAT
instance is cattle: `tf.sh apply -replace=aws_instance.nat` makes a new one without touching the
node, so losing it never needs a way into the node: `deploy/pilot/tf.sh plan -replace=aws_instance.nat`
then `deploy/pilot/tf.sh apply` (tf.sh takes extra arguments on `plan` only).

### 3.3 Tests (offline, on mock providers, as the existing ones)

`terraform test` runs: the NAT instance is in the public subnet with `source_dest_check` false and
standard credits; its security group accepts only `10.81.1.0/24`; its user data holds the masquerade
rule for `10.81.1.0/24` and the forward sysctl; for each `egress` value the private route table's
one default route points at the gateway or the instance as specified, and `instance_only` has no
`aws_nat_gateway`; the custody instance is unchanged in every mode. `terraform plan -json` shape
through `check/pilot_node_plan.py`: no deletion in `gateway` → `both` → `instance`. The graph check
of 3.2. None of these proves forwarding works; the rehearsal does.

### 3.4 Rehearsal in the pilot account (the operator runs it)

A throwaway root module `deploy/pilot/nat-rehearsal/` with local state, run by the operator:
VPC `10.99.0.0/16`, public and private subnets, internet gateway, the NAT instance exactly as 3.2
(same module code, same AMI, the same user data template given `10.99.1.0/24`), its address, and a test instance `t3a.micro` in the
private subnet with an SSM-only role. Prove, in order:

1. The test instance is `Online` in `aws ssm describe-instance-information` with no other way out
   (no gateway, no endpoint): Session Manager works through the NAT instance.
2. In a session on it: `curl -sSfI https://bitcoincore.org`, `nc -zv seed.bitcoin.sipa.be 8333`
   (or any resolved seed address), `sudo apt-get update`.
3. On the NAT instance: `sudo nft list ruleset` shows the masquerade; `sysctl net.ipv4.ip_forward` is 1.
4. `aws ec2 reboot-instances` on the NAT instance: time until the test instance is `Online` again;
   pass under 5 minutes and the rule present after the reboot.
5. Stop the NAT instance: the test instance goes `ConnectionLost`; start it: `Online` again.
6. `terraform destroy`; `aws ec2 describe-vpcs --filters Name=cidr,Values=10.99.0.0/16` empty and
   `aws ec2 describe-addresses` without the rehearsal's address.

Cost: two `t3a.micro` for 2 hours 3.8¢, one address 1¢, two 8 GB roots 0.4¢, under 1 GB out 9¢:
**about 15¢**. Teardown is step 6.

### 3.5 Switch in the pilot (after the rehearsal passes)

1. `egress = "both"`: plan (no deletion, PASS from `check/pilot_node_plan.py`), apply. The NAT
   instance comes up beside the gateway. Check 3.4 step 3 on it, and that it is `Online` itself.
2. Not in a Session Manager session. `egress = "instance"`: the plan changes only the private
   route. Apply. Within 10 minutes `aws ssm describe-instance-information` shows the node `Online`
   and `getpeerinfo` on it shows 10 connections.
   **Rollback without the node:** `aws ec2 replace-route --route-table-id rtb-097e80f7f46f4b9f1
   --destination-cidr-block 0.0.0.0/0 --nat-gateway-id nat-096bf837aecf6067a` from the build
   machine, then `egress = "both"` in tfvars and a plan that changes nothing. It needs only the
   operator's AWS credentials and the gateway, which still exists at this step; check it is
   `available` first (`aws ec2 describe-nat-gateways --nat-gateway-ids nat-096bf837aecf6067a`).
   Then open a **new** Session Manager session to prove the way in.
3. Soak 48 hours: both alarms `OK`, measurement lines arriving, the node `Online`.
4. `egress = "instance_only"`: the plan deletes only `aws_nat_gateway.pilot` and `aws_eip.nat`
   (the one planned deletion; the operator reads it in `tf.sh show`). After this the rollback is
   `egress = "both"`: one apply creates a new gateway with a new address, waits until it is
   `available` (the provider's create waits), then points the private route at it, because the
   route depends on the gateway. Check with a new Session Manager session to the node.

## 4. Budget

The account budget is `fbx-pilot-monthly`, `aws_budgets_budget.account` in
`deploy/pilot/terraform/alarms.tf`, amount `var.budget_usd`, set in the owner's
`~/.config/fbx/pilot-node.tfvars`. It is **already US$200**, not 150 (F10). The operator changes
that one line to `budget_usd = "240"`, then `deploy/pilot/tf.sh plan` (only
`aws_budgets_budget.account` changes, in place) and `apply`. It can go alone, before slice A. The
records budget `fbx-pilot-records-monthly` (US$60) counts only the records part's tag and stays.
November's steady rate, about US$6.90 a day (about US$210 a month), is why 200 forecasts over.

## 5. Savings, and for the owner

| Slice | Before | After | Saving a month |
|---|---|---|---|
| A | `m7i.large` 73.58 | `t3a.medium` 27.45 + credit alarm 0.10 | **46.03** |
| B | gateway 32.85 + address 3.65 = 36.50, + 0.045/GB | NAT instance 6.86 + address 3.65 + root 0.64 + status alarm 0.10 = 11.25 | **25.25**, + 0.045/GB |

Together about US$71 a month (46.03 + 25.25) off a rate near US$210: about US$139 after both, under the budget
the owner first approved.

**Questions (recommended default first):**

1. Run slice A as section 2.4 this week? Default: yes.
2. Publish `mem_available` from the CloudWatch agent and page below 500 MiB (US$0.40 a month)?
   Default: yes, as a follow-up slice, before the custody service goes on the node.
3. Build slice B as section 3 (our NAT instance from the Ubuntu AMI)? Default: yes.

## 6. Review

Codex (`gpt-6.1-terra`, medium, read-only), 2026-12-02, on this plan and the diff
(`/home/oem/claude/fbx-next/design-review-2026-11-18/node-cost-codex1.txt`):

| # | Finding | Answer |
|---|---|---|
| P1 | The memory margin subtracts estimates from an estimate; spot checks do not bound peaks | Accepted in part: the estimates stay, named as such, with about 1,400 MiB margin; 2.4 step 5 now samples `MemAvailable` every 5 s for 7 days with a hard rollback trigger (under 500 MiB, an OOM kill, a `bitcoind` restart). No reindex on this size |
| P1 | After `instance_only`, rolling back to `instance` keeps routing through the NAT instance | Fixed: the rollback is `egress = "both"` (new gateway, route after it is available) and a new Session Manager session; before the gateway goes, `replace-route` after checking the gateway is `available` |
| P2 | One-hour credit alarm too slow; the balance starts near 0 after the change, so the 2-hour OK check is wrong | Fixed: three 5-minute periods (test then code, two commits); 2.1 and 2.4 say the balance starts at 0, the alarm is expected for about 6 hours, OK within 8 |
| P2 | Rehearsal CIDR differs from the fixed rule; `tf.sh apply -replace` is refused | Fixed: the user data is a template of the private CIDR; `-replace` goes on `tf.sh plan` |
| P3 | Slice B saving omits the status alarm; the test does not pin period or evaluations | Fixed: US$25.25; the test pins period 300 and 3 evaluations |

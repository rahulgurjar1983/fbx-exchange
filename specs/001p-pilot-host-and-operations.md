# Spec 1p: the pilot host and its operations

Status: draft 4, 2026-11-16 (owner decisions 1 to 3 recorded; a pruned node). Pilot slice 9 of the plan Rahul approved on 2026-11-13: "Pilot host and operations: the format-2 launch with the pilot's rails, operator keys and every cap; Bitcoin Core mainnet synced and checked; key ceremony; wallet backup with a tested restore; paging; runbook." Risk tier A: it decides whether real money is safe on the day. Decisions already made and not reopened here (pilot plan, 2026-11-13): the pilot host, its node and wallet and the archive run on AWS; both operator keys are Rahul's, on two devices (key separation, not two-person approval; a lost key means a new journal); counsel's advice is recorded before funding (gate 3); Rahul's own servers are upside, not planned on.

## 1. Why, and what is in and out

Every other pilot slice builds software and hands something to "slice 9", "the host", "the runbook" or "the operator" without saying how. This spec collects each hand-off (section 3) and turns it into something built, checked and written down.

- **In.** The AWS accounts, networks and instances; secrets and keys; the key ceremony; Bitcoin Core on mainnet; the wallet's backups and restore drill; the launch's first records; the clock; paging; the runbook; stopping the pilot and what is kept.
- **Out.** The software the other slices build (1c, 1k, 1l, 1m, 1n, 1o, 3a-3, 3b); the rehearsal (slice 10) and the signing of the go/no-go checklist (slice 11), though this spec supplies their inputs (section 15); production custody (spec 3e).

## 2. Build or buy

Searched 2026-11-14. "Read" means the page was read that day; anything not read is in section 19. Statements involving unread behavior are proposals conditional on its spikes.

| Capability | What exists | Choice and why |
|---|---|---|
| Provisioning and drift | Terraform with `plan -detailed-exitcode`; Ansible with `--check --diff` (Rahul's named preference; the try host uses both, spec 1b) | **Reuse the try host's pattern** (`deploy/aws/`): Terraform for the cloud, Ansible for each instance, a pinned commit, images by digest. The proposed drift checks are conditional on spike 18 |
| Secrets on the host | AWS SSM Parameter Store `SecureString` (KMS; standard tier free); AWS Secrets Manager (rotation, per-secret price); sops; age; Vault | **SSM SecureString for the hot secrets**, as approved in 1m ("Build or buy"). AWS's page now recommends Secrets Manager for credentials ([Parameter Store](https://docs.aws.amazon.com/systems-manager/latest/userguide/systems-manager-parameter-store.html), read); the proposed choice and its rotation and replication tradeoffs are conditional on spike 18. Host-made secrets stay as `deploy/make-secrets.sh` makes them (1b) |
| Verifying Bitcoin Core | The project's `SHA256SUMS` signed by builders whose keys are in `bitcoin-core/guix.sigs`; `contrib/verify-binaries/verify.py` (`bin`, `--trusted-keys`, `--min-good-sigs`; exit 0 only when signatures and hashes pass) ([verify-binaries](https://github.com/bitcoin/bitcoin/blob/master/contrib/verify-binaries/README.md), [download](https://bitcoincore.org/en/download/), read) | **`verify.py bin`** with a pinned list of builder fingerprints and `--min-good-sigs`, run by Ansible; the playbook fails on any exit but 0 |
| "Synced and checked" | `getblockchaininfo` (`chain`, `blocks`, `headers`, `verificationprogress`, `initialblockdownload`, `pruned`, `warnings`); `getindexinfo` (`synced`, `best_block_height`); Esplora routes at two explorers (3a-3) | **A check script over those fields** plus the two explorers' hash at the node's height (section 7). The node is **pruned, without `txindex`** (owner decision 15): Core 30.2 refuses `-prune` with `-txindex` (measured 2026-11-16), and on a pruned 30.2 regtest node with `-blockfilterindex=1`, `getrawtransaction <txid> 2 <blockhash>` still gives `vin[].prevout.scriptPubKey.address`, while the same call without the block hash fails with -5 (measured 2026-11-16). Assumeutxo is ruled out because indexes build from genesis anyway ([assumeutxo](https://github.com/bitcoin/bitcoin/blob/master/doc/assumeutxo.md), read) |
| Reaching a private instance | Session Manager port forwarding; SSH over Session Manager (`AWS-StartSSHSession` as the SSH `ProxyCommand`); Ansible's `community.aws.aws_ssm` connection (needs an S3 bucket for files, boto3 and a collection outside ansible-core) | **SSH over Session Manager**: the playbooks keep the try host's SSH connection and pinned host key (1b), the security group keeps no inbound rule, and `sshd` listens on loopback only. Needs `session-manager-plugin` 1.2.896.0 on the operator's machine: AWS's `ubuntu_64bit/session-manager-plugin.deb`, SHA-256 `53f51fcc67314a4bf85888a38a3967cd41f8d0f28a60a9469a63acf935ba713e` (measured 2026-11-16); `deploy/pilot/play.sh` refuses any other version and prints the pinned install |
| The instance image | Debian 13 (the try host's; its AWS image has no Session Manager agent); Ubuntu 24.04 LTS from Canonical (agent preinstalled); Amazon Linux 2023 (agent preinstalled, `dnf`) | **Ubuntu 24.04 LTS**, the AMI ID pinned in `deploy/pilot/terraform`: the agent is there at first boot, which a host with no inbound port needs, and Ansible's `apt` tasks match the try host's |
| Disk metric | CloudWatch agent (`disk` `used_percent`, and log files to CloudWatch Logs); a hand-written `put-metric-data` timer | **The CloudWatch agent** 1.300074.1b2005, its `.deb` pinned by SHA-256 (its AWS signature checked once, 2026-11-16). It also ships the sync's measurement log, from which metric filters make the prune metrics |
| Wallet backup and restore | `backupwallet` ("safely copies the current wallet file"), `restorewallet`, `listdescriptors` with `private`, `importdescriptors` ([managing wallets](https://github.com/bitcoin/bitcoin/blob/master/doc/managing-wallets.md), RPC pages, read) | **Both forms:** the `backupwallet` file (keeps labels, which 3a-1 uses to find an account's address) and the private descriptors (keeps the keys independent of Core's file format) |
| Backup encryption | age and `age-plugin-yubikey`; recipient behavior and version are conditional on spike 18 ([age](https://github.com/FiloSottile/age), read) | **age**, as 1m section 7 already chose, to two of Rahul's age keys |
| Key ceremony practice | Glacier Protocol: two quarantined machines, paper keys, about US$600 and 8 hours ([overview](https://bitcoinfacts.github.io/glacierprotocol.github.io/docs/overview/overview/), read); CCSS: written key generation procedure, key compromise policy, grant and revoke (aspect summaries found by search; the standard's own text not read) | **Take the parts that fit** (section 6): written steps, recorded evidence, verification on a second reading, a compromise procedure. Left out on purpose: quarantined hardware, dice, paper keys, multisig. The hot wallet signs online by design (1m), so cold-storage steps would protect nothing under a US$100 cap |
| Paging one person | CloudWatch alarms with `TreatMissingData` `breaching` ("missing data points are treated as bad") ([missing data](https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/alarms-and-missing-data.html), read); SNS SMS via AWS End User Messaging (Australia: long codes, sender ID registration required) ([countries](https://docs.aws.amazon.com/sms-voice/latest/userguide/phone-numbers-sms-by-country.html), read); healthchecks.io dead-man checks, free plan 20 checks ([docs](https://healthchecks.io/docs/), [pricing](https://healthchecks.io/pricing/), read); Alertmanager; PagerDuty | **CloudWatch and SNS in the backup region, plus healthchecks.io outside AWS** (section 11). Alertmanager runs on a host we watch, so it dies with it. A pager service adds a vendor for one person; Telegram (which Rahul already reads) and SMS through his existing Twilio account cover it |
| Clock | chrony on the Amazon Time Sync endpoint, which smears leap seconds ([EC2 time](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/set-time.html), read); the repo's `deploy/aws/chrony.host.conf` and `crates/fbx-api/src/chrony.rs` | **The try host's host chrony, unchanged,** on every pilot instance |
| Runbook form | Wiki pages; PagerDuty-style runbooks; a Markdown file in the repo | **One Markdown file with fixed fields per entry** and a check that the page list and the runbook match (section 12). Hand-rolled check: no tool links a page catalogue to runbook headings |
| Mutual TLS certificates | `step-ca`; OpenSSL | **OpenSSL with a pinned configuration**: four independent CAs and their leaves are planned without a CA server, subject to spike 18 |
| Operator keys | OpenSSL Ed25519 (`genpkey`, `pkeyutl -rawin`); YubiKey PIV; `ssh-keygen -Y sign` | **OpenSSL Ed25519 key files**, passphrase-encrypted, one per device (owner decision 4). `ssh-keygen -Y` signs a wrapped message, not the raw RFC 8032 message 1c defines |

Hand-rolled here, and why: the runbook check (no tool fits); the ceremony evidence check (`check/ceremony.py`, which reads our own evidence file); the node check (a few RPC fields and two HTTP reads, no tool combines them); the pager relay (one small function between SNS and Telegram).

## 3. The hand-off table

Every sentence found in the sources that gives work to slice 9, the host, the operator, the runbook, a page or an alarm. "Gap" means no section here can answer it alone; section 16 names who must.

| # | Source | The sentence (quoted or closely cut) | Answered in |
|---|---|---|---|
| 1 | 1b, sections 2 and Setup | the try host: Terraform state in its own bucket, Ansible, pinned host key, "no secret goes into Terraform state, Ansible variables, the override or git" | 4, 5 |
| 2 | 1b, Open | the budget's tag counts nothing until activated, "about a day after first use" | 14 (long lead) |
| 3 | 1l, 1 | "Terraform and Ansible deploy the same stack to the existing certification host and the new AWS pilot host" | 4 |
| 4 | 1l, 1 | invite list: "Only email addresses the operator lists may register"; `FBX_INVITES_DIR` | 5, 12 |
| 5 | 1l, 1 | "back up the Kratos database daily to S3 with encryption ... Test a restore and sign-in before funding ... Monitor backup failures and document restoration" | 8, 11, 12 |
| 6 | 1l, 1 | "The operator removes an account through Kratos's admin API" | 12 |
| 7 | 1l, 2 | "Request SES production access ... Record the region and approval in the runbook"; bounce and complaint "to an operator-monitored destination. Alert on failures" | 11, 14, 17 (decision 10) |
| 8 | 1l, 2 | SMTP credentials "through a protected host-only secret file"; "Document credential rotation, revocation and restart" | 5, 12 |
| 9 | 1n, 1 | "Record their names and regions in deployment configuration and the runbook" | 4, 12 |
| 10 | 1n, 1 | "A separate operator role applies and releases legal holds"; "Deployment roles, operator roles and replication roles are distinct from the host role" | 5 |
| 11 | 1n, 2–3 | Run the verifier on a small instance in the backup region; read active-chain definitions and publish its position through the exchange listener | 4, 5 |
| 12 | 1n, 3 | Custody reads the position from the exchange; there is no verifier endpoint or custody fallback | 4 |
| 13 | 1n, 3 | "The verifier's clock must be trusted" | 10 |
| 14 | 1n, 4 | page on pending over 60 s, failures, heartbeats, breaches, stale positions, RTC and S3 events, "missing alarm data treated as actionable" | 11 |
| 15 | 1n, 4 | the runbook "covers backup loss, replacement and primary-region loss" | 12 |
| 16 | 1n, 4 | "Before funding, perform a restore drill using the backup bucket in its region" | 8, 15 |
| 17 | 1n, 4 | "Ansible configures the pilot host to use the primary S3 bucket and its instance role" | 4 |
| 18 | 1n, Open | "Record the selected primary and backup regions, operator paging destination and measured cost inputs" | 17 (decisions 2, 5), 18 |
| 19 | 1o, 3 | "the operator CA's key stays offline (slice 9)"; listener settings "files owner-only" | 5, 6 |
| 20 | spec 3, The custody service | "mutual TLS on a private network in AWS" | 4 |
| 21 | spec 3 | "the operator is paged to fund the rail" (liquidity); "a negative balance freezes it ... and pages"; "Any difference pages" | 11; gap on who emits the first two (16.7) |
| 22 | 3a-3, 1 | "Host setup, secrets and the failover procedure (slice 9)" | 4, 5, 12 |
| 23 | 3a-3, 3 | "A page is one line on standard error ... carrying it to a person is slice 9's" | 11 |
| 24 | 3a-3, 3 and decided 8 | `FBX_BITCOIN_PASSPHRASE_FILE`: "slice 9 fills it", "from SSM, so the service holds no cloud credential" | 5 |
| 25 | 3a-3, 3 | at start it "prints that address for the operator's `house_address` call" | 9 |
| 26 | 3a-3, owner points 1 to 3 | the fee cap and fee rate; the explorers; the price sources | 7, 17 |
| 27 | 3a-3, owner point 12 | "never run `invalidateblock`, `reconsiderblock` or `preciousblock` on the service's node while the service runs" | 7, 12 |
| 28 | 3a-3, owner point 13 | "slice 9 disciplines and watches" the host's clock; the service reads the exchange's clock-health signal | 10; gap on the service's read (16.8) |
| 29 | 3a-3, needs 17 | "a recovery's cut is never before the verified run" | 12 |
| 30 | 1m, 1 | "The deployment names the one authorised pilot journal by its launch hash" | 9 |
| 31 | 1m, 1 | "The hot secrets' SSM policy names one instance id (`ec2:SourceInstanceARN`)" | 5, 19 |
| 32 | 1m, 1 | "Failover: the old instance is isolated (its security group emptied, then stopped) before the policy moves" | 12 (unsafe as written: section 12) |
| 33 | 1m, 1 | production configuration: no faucet, no certification liquidity, no key command | 9 |
| 34 | 1m, 1 and 1c, 2 | caps always on at launch; enrolment signed by both operators | 9 |
| 35 | 1m, 2 | "The operators check the proof before they sign" | 12 |
| 36 | 1m, 4 | the wallet passphrase "is an AWS SSM SecureString (KMS) that only the instance role reads"; "One BIP-39 seed in SSM like the passphrase" | 5, 6 |
| 37 | 1m, 4 | "A full node with `txindex`"; compare with "two public explorers" | 7 (a pruned node without `txindex` instead, owner decision 15; 16.13); 1m section 4 now says so |
| 38 | 1m, 5 | "Any one operator may pause by hand ... resuming needs both" | 12 |
| 39 | 1m, 6 | "SSH only from the operator's address, keys readable only by one instance" | 4, 5 |
| 40 | 1m, 7 | operator keys "made on Rahul's two devices"; backups "encrypted with `age` to two of Rahul's `age` keys"; "Copies go to S3 (versioned, Object Lock) and to one offline device" | 6, 8 |
| 41 | 1m, 7 | the restore drill "before funding and again whenever the wallet's descriptor range grows"; "once a quarter Rahul also opens each `age` key" | 8 |
| 42 | 1m, 9 | closing; "The runbook therefore says: never send more than the cap in one transfer" | 12, 13 |
| 43 | 1c, 4 | "Left to hands: ... the operators close it by hand with `house_adjusted`" | 12 |
| 44 | 1c, 5 | operator calls "from the operator command line" | 12; gap: no spec builds the command line (16.1) |
| 45 | spec 1, Records 7; 1 part 2, server loop | clock fault: "the on-call is paged" | 10, 11 |
| 46 | 1 part 2, server loop | records outage: "the on-call is paged" | 11 |
| 47 | spec 1, rule 13 | "monitoring reads the oldest executed but unconfirmed batch from the database and pages the on-call"; "API uptime has its own alarm" | 11; gap on the 30-second query (16.9) |
| 48 | spec 1 | integrity breaches "recorded and paged" | 11 |
| 49 | README, Roles | the operator "watches the clock, the records outage and the writer's lease, and answers pages" | 11 |
| 50 | 3b, Providers | "Reject a stale or unsynced provider and page"; a nonce gap "pauses and pages" | 11 |
| 51 | 3b, Keys | "Back up and restore the seed under 1m before funding" | 8 |
| 52 | 1k, 4 | "Restored keys still need their encrypted secrets from protected backups" | 8 |
| 53 | 1k, Open | "approve the maker's secure secret transfer channel" | 17 (decision 11) |
| 54 | prod-requirements, Operator | "Restore from snapshots plus the journal, tested every week" | 8; conflict listed in 16.4 |

## 4. The hosts

All pilot resources live apart from the try host and from the instances `dev-aws` and `fbx-demo`, which nothing here may read, change or reference: their own AWS account, **688090942172** (owner decision 1, answered "b" on 2026-11-16), their own Terraform state bucket and lock table (`fbx-pilot-tfstate-688090942172`, `fbx-pilot-tflock`, in `us-east-1`, versioned and encrypted, made by `deploy/pilot/state-bucket.sh`), every name prefixed `fbx-pilot-`, and the default tag `fbx-env = pilot`. Code lives in `deploy/pilot/` beside `deploy/aws/`, with its own state, apart from 1n's records module. That module deploys into the same account with its own key `fbx-pilot/records.tfstate` in the same bucket and lock table (1n section 7).

**Reaching the account.** The build machine's AWS CLI profile `fbx-pilot` assumes `OrganizationAccountAccessRole` in 688090942172. `deploy/pilot/tf.sh` and `deploy/pilot/state-bucket.sh` refuse to run unless `aws sts get-caller-identity` names that account, and the Terraform provider's `allowed_account_ids` holds only it, so a wrong profile fails before any read or write. Primary region `us-east-1`, backup region `us-west-2` (owner decision 2).

| Instance | Region, network | Runs | Disks |
|---|---|---|---|
| **Pilot host** | primary region; VPC `10.81.0.0/16`, public subnet, Elastic IP | the Compose stack of 1b and 1l: PostgreSQL (journal, key store, Kratos), Kratos, the exchange, the front, the namespace holder; host chrony | root 20 GB gp3; data volume for PostgreSQL (size to spike) |
| **Custody instance** `fbx-pilot-custody` | primary region, same VPC, private subnet `10.81.1.0/24` with no route from the internet and no public address; outbound through one NAT gateway in the public subnet `10.81.0.0/24`; `t3a.medium` on standard CPU credits (plan 1zm, 2026-12-02; `m7i.large` before); Ubuntu 24.04 LTS | Bitcoin Core (native, from the verified release, pruned, section 7); the custody service (fbx-custody image by digest, host network so the node's RPC stays on loopback, 3a-3 section 3); host chrony; the CloudWatch agent | root 20 GB gp3; node volume `fbx-pilot-node` **300 GiB gp3**, encrypted, kept when the instance is replaced. Its expected content: block and undo files capped by `prune=150000` (150,000 MiB, about 146.5 GiB), the chain state (about 12 GB) and the block filter index (about 15 GB), both measured in 19.1, and the wallet: about 172 GiB, 57% of the volume. The 70% alarm fires at 210 GiB, which leaves about 38 GiB of measured margin for growth and file system overhead before it pages; when it pages, the volume grows online (gp3 resizes without detaching). Raised from 250 GiB on 2026-11-16 after review: at 250 GiB the expected content was already near the alarm |
| **Verifier** | backup region; VPC `10.82.0.0/16`; peered with the primary VPC | 1n's verifier, calling the exchange's private verifier listener; host chrony | root 20 GB |
| **Management relay** | primary region, private subnet | Session Manager agent only, for operator port forwarding | root volume |
| **Drill instance** | backup region, made only for a drill, then destroyed | a restored Bitcoin Core and wallet (section 8) | from the node volume's snapshot |

**The trust boundary.** Only the custody instance holds the online wallet signing keys: its role alone may read the hot parameters (the wallet passphrase and the Ethereum seed) and decrypt with their KMS key, and the wallet file lives only on its node volume. Only the pilot host accepts internet traffic, on ports 80 and 443. The signing host is separate; a pilot-host compromise still exposes its own secrets and requests to permitted services. What is left: the custody instance reaches the internet outbound (peers, explorers, prices, providers), and anyone who can change IAM in the pilot account can open the hot parameters (1m section 1, "Anyone with AWS administrator rights can change the policy"). **Owner decision 1 (b) widens that last point, honestly:** the build machine holds standing credentials that assume `OrganizationAccountAccessRole`, an administrator role in the pilot account. So whoever controls this machine's AWS keys, or the organization's management account, can rewrite the hot-secret policy, read the hot parameters, and turn off or delete the CloudTrail trail that would record it. The separate account keeps pilot resources away from the default account's instances and limits a mistake to one account; it does not make the build machine less trusted than the custody instance.

**Reachable ports** (security groups, IPv4 only, nothing by prefix list; egress open):

| Port | On | From |
|---|---|---|
| 80, 443 | pilot host | anywhere |
| 22 | any instance | no inbound SSH: no security group rule; `sshd` listens on loopback, reached only through a Session Manager session (`AWS-StartSSHSession`) |
| 9443, custody listener (1o) | pilot host | the custody instance's private address |
| 9444, operator listener (1o) | pilot host, private interface | management relay only, via MFA-gated Session Manager remote-host port forwarding; host firewall rejects local-origin connections |
| verifier listener (1n) | pilot host, distinct private address | verifier instance over the peering; only 1n's two verifier calls |

**Network acceptance checks.** Run each from the stated source against the deployed addresses. For TCP, refused means no connection; for UDP, refused means no response to a probe and a verified deny rule, since silence alone is inconclusive. Accepted means a TCP connection followed by the appropriate authenticated TLS handshake. The custody instance has no inbound service port; test all its listening TCP and UDP ports discovered on the instance, including Bitcoin peer and RPC ports.

| Source | Destination | Port | Expected result |
|---|---|---|---|
| Pilot host, using its instance role | Custody instance | Every listening TCP and UDP port, including Bitcoin peer and RPC ports | Refused |
| Custody instance | Pilot host custody listener | TCP 9443 | Accepted with custody leaf |
| Each instance, including pilot host and relay | Pilot host operator listener | TCP 9444, direct connection | Refused |
| Operator device, MFA-authenticated Session Manager remote-host forwarding through relay | Pilot host operator listener | TCP 9444 through the session | Accepted with operator leaf |

On the relay, an egress firewall permits TCP 9444 only to the Session Manager agent's dedicated OS identity; other local identities cannot connect. The agent permits forwarding only through an authorized MFA session. Test a direct connection as an ordinary relay identity and the forwarding path separately; a privileged relay compromise can bypass this control and must be treated as an administrative compromise. Verify agent identity and firewall enforcement in spike 19.19.

**Administration.** No instance has a public address except the pilot host. Use AWS Systems Manager Session Manager, with individual IAM principals and a role requiring MFA for session start; use remote-host port forwarding through the management relay to the operator listener. No pilot-host role may start a session on the relay; its security group and host firewall reject other sources. The operator client key stays on the operator device, never an instance. A stolen session credential without MFA is insufficient; device or IAM administrator compromise remains serious; a privileged pilot-host attacker can alter its firewall, but lacks the operator client key. Session Manager behavior is conditional on spike 19.

**Users and modes.** As 1b on the pilot host: the `fbx` system user owns `/opt/fbx/state` (0700) and every secret file (0600); containers run unprivileged, read-only, all capabilities dropped. On the custody instance: `bitcoin` owns the datadir `/srv/bitcoin` (0700) on the node volume, the wallet directory inside it; `fbx-custody` runs the service, reads the RPC cookie through a group, and reads `/run/fbx-custody/` (tmpfs, 0700, files 0400) where the start fills the hot secrets.

**Start order and restarts.** Pilot host: chrony, Docker, then the stack's unit (1b's `fbx-try.service` pattern, renamed `fbx-pilot.service`), whose Compose order is PostgreSQL, the setup jobs, the Kratos migration, Kratos, the exchange, the front. Compose restarts a stopped container (`unless-stopped`); systemd restarts the unit on failure. Custody instance: chrony, then the node volume's mount `srv-bitcoin.mount`, then `bitcoind.service` (as `bitcoin`, restart on failure), the hourly `fbx-node-measure.timer` and the CloudWatch agent, then `fbx-custody.service`, whose `ExecStartPre` reads the hot parameters with the instance role into `/run/fbx-custody/`, and whose `ExecStopPost` removes them. The custody service waits for the exchange by itself (3a-3 section 3). The verifier: chrony, then its unit.

**Drift.** `deploy/pilot/tf.sh plan -detailed-exitcode` exits 0; `deploy/pilot/play.sh <commit> --check` ends `changed=0`; a second real run ends `changed=0` (1b's checks, per instance).

## 5. Secrets and keys

No secret goes into Terraform state, Ansible variables, logs, the evidence file or git (1b). Hot parameters live under `/fbx-pilot/hot/` with one customer-managed KMS key, `fbx-pilot-hot`.

| Secret | Made by, where | Lives | Read by | Lost | Stolen | Replaced |
|---|---|---|---|---|---|---|
| Operator key A, B (Ed25519) | Rahul, one per device, at the ceremony | each device, passphrase-encrypted; one offline encrypted copy each, kept apart (decision 4) | Rahul, signing | no two-operator record can be made: no resume, no new wallet, no closing. Withdrawals to active wallets still work while the rail is open (1m). New journal (1m section 6) | one key can pause (one signature). Both keys can add a wallet: the 24-hour delay and its page (section 11) are the defence | never in this journal (key rotation is format 3's, 1c section 8) |
| Bitcoin wallet passphrase | ceremony, on the custody instance | SSM `hot/bitcoin-passphrase`; the age backup | custody role, by `ExecStartPre` | the wallet file is unopenable; the descriptor backup still restores the keys | with the wallet file, every Bitcoin key: close the pilot (section 13) | `walletpassphrasechange` and a new backup; theft means closing |
| Wallet descriptors (private) | Core, at `createwallet` | the wallet file on the node volume; the age backups | Core only | restore from backup (section 8) | as above | a new wallet is a new house address: a new journal |
| Ethereum seed (BIP-39) | ceremony, on the custody instance | SSM `hot/ethereum-seed`; the age backup | custody role | restore from backup | every Ethereum address: close the pilot | as above |
| Key store master key (1k) | `make-secrets.sh` on the pilot host | `/opt/fbx/state/secrets/master_key`; the age backup | the exchange | API key secrets unreadable: revoke and make new keys (1k section 4) | with the identity database, API key secrets: revoke them all | new keys |
| Server, custody, operator and verifier CA keys (1o, 1n) | Rahul's offline device, OpenSSL | offline only | nobody online | reissue that CA and its leaves, redeploy | custody CA: a forged custody client (it cannot sign coins). Operator CA: `suspense_credit` (1o section 3) | reissue; the old CA leaves the trust files |
| Leaf keys: `internal_key`, custody client, operator client, verifier client | the offline device, then copied once | server on pilot host; custody on custody instance; verifier on verifier instance (all 0600); operator only on Rahul's devices | the exchange; the service; the verifier; the operator command line | reissue | as their CA | reissue from the CA |
| Database, writer, Kratos cookie and cipher, CSRF | `make-secrets.sh` on the pilot host (1b) | the secrets dir; Kratos's cipher and cookie also in the age backup (1l: never rotated on deploy) | their containers | identity restore fails without the cipher secret | Kratos sessions forged | the 1l rotation procedure |
| SES SMTP credentials (1l) | Rahul, an SMTP identity limited to the sender | `smtp.env` in the secrets dir | Kratos | mail stops; a page | mail sent as us | new credentials, restart Kratos (runbook) |
| Alchemy and Infura keys (1m decision 4) | Rahul's provider accounts | SSM `custody/` (not hot) | custody role | the rail pauses (providers disagree or fail, 1m) | quota abuse | provider console, then restart the service |
| Backup age keys (two) | Rahul, `age-keygen`, on two devices | offline; their recipients in `deploy/pilot/age-recipients` | Rahul, at a restore | one lost: the other decrypts. Both lost: backups are useless | one stolen plus an S3 read: every key | pause and treat possible ciphertext access as wallet-key compromise; migrate funds to new keys under section 12. Retained Object Lock versions remain decryptable with the old identity; re-encryption alone is insufficient |
| Pager credentials (Telegram bot token, Twilio token, healthchecks ping URLs) | Rahul | SSM `pager/` in the backup region | the pager function | pages stop: healthchecks.io notices (section 11) | false or noisy pages | provider console |
| Session Manager access | Rahul provisions per-person MFA IAM roles | operator device and AWS IAM | authorized person | access stops | revoke sessions and credentials; investigate host compromise | revoke and reissue per person |
| AWS deploy credentials | Rahul | the build machine's default-account credentials, which assume `OrganizationAccountAccessRole` in 688090942172 through the profile `fbx-pilot` (decision 1 = b: standing, not per session) | Terraform, Ansible, the operator | none | administrator of the pilot account: the hot-secret policy, so the hot keys, and the CloudTrail trail (section 4, trust boundary) | IAM in the default account; the role's trust in the pilot account |

**Verifier trust.** The offline `verifier_ca` is distinct from the server, custody and operator CAs. Its verifier client leaf and key live only on the verifier, owner-only (0600); the exchange listener for 1n's two calls has a distinct address, refuses incomplete or overlapping trust sets, and trusts only `verifier_ca`; custody and operator listeners trust only their own CAs. Each custody, operator and verifier listener also accepts only client leaves whose public keys are explicitly listed in that listener's settings, after the CA chain check. Rotate by issuing a replacement and replacing the listed key in the listener settings, then prove the replacement is accepted and the old leaf is refused; for CA compromise replace the trust anchor and leaves and remove the old CA and keys. Test rejection across trust sets in section 15. This requires the 1o slice 4b settings change in section 16.

**One instance.** The custody role's policy grants `ssm:GetParameter` on `hot/*` and `kms:Decrypt` on `fbx-pilot-hot` only with the condition 1m names on the custody instance's ARN (to spike, 19.4). Any read of a hot parameter by another principal pages (CloudTrail through EventBridge; 19.13).

**No parameter before the hot slice.** Until the slice that grants `hot/*` above, the custody role reads no SSM parameter: no playbook task, unit or script under `deploy/pilot` reads one, the CloudWatch agent loads its settings from a file (`-c file:`), and the instance has no user data (`grep -rnE 'ssm:|get-parameter|GetParameter|-c ssm|user_data' deploy/pilot/ansible deploy/pilot/*.py deploy/pilot/*.sh deploy/pilot/terraform/*.tf` finds nothing; `play.sh`'s `aws ssm start-session` runs on the operator's machine, not as the role). Yet `AmazonSSMManagedInstanceCore` v2, which Session Manager needs, allows `ssm:GetParameter` and `ssm:GetParameters` on `*` (1zb fact 30), so without a deny the node could read every parameter in the account. The role therefore carries a second inline policy, `fbx-pilot-node-no-parameter-reads`, that explicitly denies `ssm:GetParameter`, `ssm:GetParameters`, `ssm:GetParametersByPath` and `ssm:GetParameterHistory` on every parameter, and `ssm:DescribeParameters`: the same kind of deny 1zb gives the cert role (owner, 2026-11-27: "Yes, safety is key"). The hot slice narrows the read deny to a `NotResource` of exactly the parameters it grants, as 1zb does for the cert passphrase, and adds them to `MAY_READ` in `check/iam_param_reads.py`. Row 19 judges it offline with 1zb's T.4b check (no new tool; 1zb records its build-or-buy search): `python3 -I check/iam_param_reads.py deploy/pilot/terraform` passes only when every `terraform test` state's role, with the managed policy's pinned document, reads no parameter.

## 6. The key ceremony

Once, before the launch, Rahul and the builder through MFA-gated Session Manager; the steps live in `deploy/pilot/ceremony.md` and write `deploy/pilot/evidence/ceremony.json` (public values only; it is committed).

1. On device A and device B separately, Rahul runs `openssl genpkey -algorithm ed25519 -aes256` and writes the public half (64 hex); he makes one offline encrypted copy of each, stored apart.
2. He signs the RFC 8032 test message with each key, and `check/ceremony.py` verifies both signatures with `check/ed25519_rfc8032.py`, so each key is known to sign in the form 1c defines.
3. On two devices he runs `age-keygen`; the two recipients go into `deploy/pilot/age-recipients`.
4. On the offline device he makes the four CAs and their required leaf certificates with the pinned OpenSSL configuration (validity one year), copies each leaf key to its one place, and records each certificate's SHA-256.
5. On the custody instance, with the node synced (section 7), the ceremony script draws the wallet passphrase (32 random bytes, hex) and the BIP-39 seed in memory, writes both to SSM as version 1 through a policy that exists only for the ceremony (Terraform then removes it; step 10 proves it gone), and runs `createwallet "fbx-pilot" false true <passphrase> false true` (a blank-free, encrypted descriptor wallet), never printing either value.
6. It records: the wallet's birth height (the node's `blocks` when `createwallet` ran, which section 7's prune rule keeps from) and sets it as the Terraform variable `wallet_birth_height`; SSM parameter names, versions and last-modified times; the wallet's public descriptors (`listdescriptors false`) and their checksums; the house address of each rail (Bitcoin: the wallet's `house()`; Ethereum: index 0); the Ethereum index-0 address.
7. It makes the first backup (section 8) and records each ciphertext's SHA-256 and S3 version.
8. Rahul decrypts that backup on his own device with one age key, and `check/ceremony.py` confirms the descriptors and the seed's index-0 address equal step 6's; then with the other key.
9. Scan the shell history, playbook log and evidence for the passphrase and seed words; this detects matches in those artifacts only. Section 15 also requires seeded-secret checks.
10. Remove the temporary write policy. Attempt a write as the ceremony principal and require an explicit denial, or use the IAM policy simulator; require the intended custody role read to succeed. Record the principal, action, resource and results, without secret values.

**The second reading.** `python3 -I check/ceremony.py verify` reads the evidence and the live state, and passes only when: each hot parameter is still at version 1 (a later version means it was overwritten); the node's public descriptors equal the recorded ones; if launch exists, the two operator keys equal the launch's `operators`; the age recipients file is unchanged; every backup ciphertext's hash is in the bucket at the recorded version. It runs daily and pages on failure.

## 7. Bitcoin Core on mainnet

- **Version.** 30.2, the release CI tests against (3a-2, 3a-3); 30.x receives security fixes until after v33.0 ([lifecycle](https://bitcoincore.org/en/lifecycle/), read; the newest release is 32.1). Moving the pilot moves CI first. Owner decision 7.
- **Install.** Ansible downloads the release tarball, `SHA256SUMS`, `SHA256SUMS.asc` and Bitcoin Core's own `contrib/verify-binaries/verify.py` at the v30.2 tag's commit `4d7d5f6b79d4c11c47e7a828d81296918fd11d4d`, checked against its pinned SHA-256. `deploy/pilot/bitcoin_install.py` then imports into an empty GnuPG home only the builder keys in `deploy/pilot/bitcoin-builders/` (copied from `bitcoin-core/guix.sigs` at commit `f432c43b5fbd6b8355daf36127acb7a73d0308b7`), refuses unless their primary fingerprints equal the pinned list `deploy/pilot/bitcoin-builders/fingerprints`, and runs `verify.py --json --min-good-sigs 3 --trusted-keys <those keys> bin`. Before any check it copies the tarball, `SHA256SUMS`, `SHA256SUMS.asc` and `verify.py` once into a fresh directory of its own (mode 0700, owned by the user running it, root under Ansible), and from then on verifies, hashes and unpacks only those copies, so a file swapped in the release directory after the copy changes nothing. It installs `bitcoind` and `bitcoin-cli` only on exit 0, when the tarball's SHA-256 is in `SHA256SUMS` and **at least 3 distinct pinned builders** signed it: each signing subkey is mapped to its primary fingerprint, a builder counts once however many signatures it made, and only a signature whose status is good counts (not expired, not revoked). `verify.py` alone would pass weaker releases, which is why the installer recounts: it counts a good signature from any key in the keyring, trusted or not (so the keyring must hold the pinned keys alone), it counts repeated signatures from one key, and it counts signatures from expired and revoked keys as good. Unpacking refuses any member with an absolute path or a `..` part, any link whose target leaves the unpack directory, and any member that is not a regular file, a directory or such a link. The 30.2 `SHA256SUMS` carries 8 good signatures from the 8 pinned builders (measured 2026-11-16). The tarball's SHA-256 and the signers go in the evidence.
- **Configuration** (`/srv/bitcoin/bitcoin.conf`, owned by root, read by `bitcoin`; rendered from `deploy/pilot/ansible/bitcoin.conf.j2`): `chain=main`, `prune=150000` (MiB of block and undo files), `blockfilterindex=1` (the `prevout` read above, and faster `restorewallet` rescans, per its RPC page), no `txindex`, `server=1`, `rpcbind=127.0.0.1`, `rpcallowip=127.0.0.1`, cookie authentication, `listen=0` (no inbound peer can reach it anyway), `disablewallet=0` with no `wallet=` line, `assumevalid` left at its default (owner decision 8), `dbcache` 4,000 MiB for the first sync, lowered to 1,000 MiB after it (plan 1zm section 2.1 gives the memory arithmetic for `t3a.medium`). The playbook never calls `createwallet`; Core 30.2 creates no default wallet. No inbound P2P rule exists in the security group.
- **The keep-since-wallet-birth rule** (owner decision 15). A pruned node keeps only its newest block files, about 146.5 GiB of them, which at recent block sizes is more than a year of blocks (19.1 measures it). A rescan, a restore (section 8) and the custody service's `getrawtransaction <txid> 2 <blockhash>` need every block since the wallet's creation, so: **the wallet's birth height is recorded at the ceremony (section 6, step 6), which comes after the sync, and the node must keep every block from that height.** The node's measurement log publishes `pruneheight` hourly; once the birth height is set in the Terraform variables, an alarm pages when `pruneheight` reaches the birth height minus 4,320 blocks (about a month at 144 a day), and the custody service pauses every rail it would affect (fbx-custody's part, 16.13). Before that page fires, the operator grows `prune` or the volume, or closes the pilot.
- **The sync** is the long-lead item: it starts on day one of slice 9b (section 14). Its time and disk are measured, not assumed (19.1): `fbx-node-measure.timer` runs hourly and writes one JSON line with the time, `getblockchaininfo` (`blocks`, `headers`, `verificationprogress`, `initialblockdownload`, `pruned`, `pruneheight`, `size_on_disk`) and `du -sb` of `blocks`, `chainstate` and `indexes` to `/var/log/fbx-node/measure.jsonl`; the CloudWatch agent ships it to the log group `fbx-pilot-node-measure` (kept 400 days), whose metric filters make `PruneHeight` and `Blocks`. The node volume is snapshotted weekly; the snapshot holds no wallet secret beyond the encrypted wallet file, whose passphrase is only in SSM and the backups.
- **Disk.** The CloudWatch agent publishes the node volume's `used_percent` every minute; the alarm `fbx-pilot-node-disk` pages at 70% and on missing data. `fbx-pilot-node-measure-missing` pages when no measurement line arrives for two hours.
- **"Synced and checked"** is `python3 -I check/bitcoin_synced.py`, run on the custody instance, passing only when all hold at one reading: `chain` is `main`; `initialblockdownload` false; `blocks` equals `headers`; `verificationprogress` at least 0.9999; `pruned` true and, once the wallet exists, `pruneheight` below its birth height minus 4,320; `warnings` empty; `getindexinfo` says `basic block filter index` is `synced` at `blocks` and lists no `txindex`; `getnetworkinfo` gives the pinned version and at least 8 connections; the hash at the node's height equals the hash both explorers (mempool.space and blockstream.info, 3a-3 owner point 2) give for that height; each explorer's tip is within 2 blocks; the tip's header time is under 90 minutes old (the 1m section 4 rules, checked once). It exits 1 naming the first failure, and 2 when a tool or an explorer cannot be reached.
- **The wallet** is made only by the ceremony (section 6); the backend never creates one (1m).
- **Rules the custody spec hands over.** The service's settings are written by Ansible from owner points 1 to 3 of 3a-3: `FBX_BITCOIN_FEE_CAP` and the fee rate (owner), `FBX_CUSTODY_EXPLORERS` (mempool.space, blockstream.info), `FBX_CUSTODY_PRICES` (Kraken, Coinbase Exchange), `FBX_CUSTODY_WATCH_BLOCKS` 144. **Never run `invalidateblock`, `reconsiderblock` or `preciousblock` on this node while the service runs** (owner point 12): the operator's shell has a wrapper that refuses the three calls while `fbx-custody.service` is active, and the runbook entry stops the service first.

## 8. Wallet backup and the tested restore

**What.** One age file per kind, each encrypted to both recipients: the `backupwallet` file; the private descriptors (`listdescriptors true`, taken while the wallet is unlocked for that call); the wallet passphrase; the Ethereum seed; the key store master key; Kratos's cipher and cookie secrets; a daily `pg_dump` of the Kratos and identity databases (1l, 1k). The journal itself is not backed up here: it is the archive (1n).

**When.** The wallet files at the ceremony and whenever a descriptor's `range` end grows (a timer compares `listdescriptors` with the last backup each hour and pages "backup due"); the databases daily. A failed or late backup pages.

**Where.** A versioned, Object Lock (compliance, 7 years) bucket `fbx-pilot-keys` in the backup region, written by the custody and pilot host roles with create-only conditions and read by nobody but the drill role; and one offline device Rahul keeps (1m section 7). Never only on the host.

**The drill** (1m section 7, Done-when 19; 1l; 1n section 4), `deploy/pilot/drill.sh`:

1. Start an isolated drill instance in the backup region. A node snapshot may supply chain data, but remove its wallet directory and start with an empty one; disable broadcasting. The node is pruned (section 7), so a rescan reads only blocks the snapshot still holds: the drill fails if the snapshot's `pruneheight` is above the wallet's birth height.
2. Rahul opens one age identity on tmpfs (alternate identities). Restore the wallet-file backup into the empty directory. Independently start with another empty wallet directory and import only the descriptor backup into a new wallet. Neither run may use the live wallet or the other backup's wallet state.
3. For the wallet-file restore, check public descriptors, every journaled deposit and house address, and the labels needed for account lookup against the live wallet and journal. Separately, for descriptor recovery check derivation of those addresses and journaled change addresses and sign a PSBT without broadcasting. Also sign with the wallet-file restore without broadcasting.
4. Complete all rescans, align live and restored nodes at the same block hash, and compare confirmed balances at that hash. List unconfirmed transactions separately, without requiring mempools to match. Ethereum: derive each journaled address and sign an unsent EIP-1559 transaction. Restore identity and sign in (1l). Run the archive drill and recovery procedure in 1n section 4, including its active-chain walk, first gap, surviving verifier checkpoint and orphan rules; exercise establishing a new backup in isolation, without writing pilot buckets.
5. Destroy the instance and tmpfs; `check/drill.py` records results, block hash, rescan completion, unconfirmed transactions, times and hashes in `evidence/drill-<date>.json`, without secrets.

**How often.** Before funding and whenever a descriptor range grows (1m section 7); the archive drill before funding, after every backup replacement and at close (1n section 4). Weekly automated drills are production requirements, not the pilot cadence (1n, Left for production and For the owner before launch). Open each age key quarterly (1m) and record the check. Resolve discrepancies and repeat before proceeding.

## 9. The launch

**Checks before it** (`python3 -I check/pilot_prelaunch.py`, all must pass): section 15 pre-launch gate; the custody service's settings name no journal yet; the buckets are locked and the replication rule is installed before the first write (1n section 2); the server's settings are production with no faucet, no certification liquidity and no key command (1m section 1); both operators have checked the rendered launch line byte for byte (below).

**The first records, in order** (1m section 1; 1c sections 2 and 4):

1. `launch` (seq 1), format 2, `rule_version` 2: `rails` exactly `BTC/bitcoin` (minimum `"10000"`, token null), `ETH/ethereum` (`"0"`, null), `USDT/ethereum` (`"1000000"`, Tether's `0xdac17f958d2ee523a2206206994597c13d831ec7`); `operators`, the two keys of the ceremony; `limits` with BTC and USDT `day`, `exchange_day` and `net` at exactly 50,000 satoshis and 50,000,000 micro-USDT and the ceilings at their hard maxima; `markets` (owner decision 12).
2. `book_listed` for BTC-USDT (rule version 2).
3. The launch hash (SHA-256 of record 1's line) goes into `FBX_CUSTODY_JOURNAL` by a playbook run; the custody service starts and prints its Bitcoin house address (3a-3 section 3).
4. `house_address`, signed by both operators: `BTC/bitcoin`; `USDT/ethereum` and `ETH/ethereum` for the Ethereum index-0 address (two records, 1c section 4).
5. Rahul registers the four seats' accounts through the page (`account_opened` each); then `pilot_account_enrolled` for `retail-1`, `retail-2`, `maker` and `auditor`, each signed by both.
6. `owner_wallet_added` for each of Rahul's wallets, after he signs the BIP-322 or EIP-191 proof and both operators check it (1m section 2); each is active 24 hours later.
7. The maker's production key (1k section 5), and then the drill of section 8 before funding.

The renderer prints the exact launch line and its SHA-256 before anything is written; each operator checks it on his own device against the evidence file and signs nothing until it matches.

**Never changed after it:** the rails and token, the two operator keys, the caps' upper bound, the launch hash the custody service and deployment pin. A wrong one of these means a new journal.

**Throwing a wrong launch away** is allowed only before any `deposit_address` record. The archive's objects are under 7-year compliance retention (1n) and `check-records` refuses a bucket with two launch segments (1b section 4), so the old journal cannot be deleted or relaunched in place: stop both services, record the abandoned launch hash in the runbook, create a new bucket pair with a new suffix by Terraform, wipe the journal database, and launch again. The abandoned buckets stay locked (cents a month). After a `deposit_address` exists, a wrong journal is closed (section 13).

## 10. Clock

Every pilot instance runs host chrony exactly as the try host (`deploy/aws/chrony.host.conf`: the Amazon Time Sync endpoint as the only source, `systemd-timesyncd` masked), checked by row 6 of 1b's `try_host.py` ported to each instance. **The health signal** is the one the exchange already reads: chrony's tracking through its monitoring port, judged by the formula of `crates/fbx-api/src/chrony.rs` (error at most 1 ms, leap status Normal, synchronised).

| Reader | Bad clock stops |
|---|---|
| The exchange (spec 1 Records 7) | new orders and modifies; seals are journaled as skipped; pages |
| The custody service (3a-3 owner point 13) | pricing, so the funding stop turns on (1m section 3); needs the service to read the same signal (16.8) |
| The verifier (1n section 3) | its checkpoint is unusable, so custody actions stop at 5 minutes |
| Every instance's timer | publishes `ClockErrorNs` and `ClockSynced` each minute; the alarm fires above 1 ms for 2 minutes or on missing data |

## 11. Paging

**The routes.** Every page is sent independently to Telegram and Twilio SMS, except the external alerts listed below as owner-accepted single-path exceptions. Delivery depends on the shared upstream shipper and pager function; their failure can lose the original cause. Independent heartbeat and daily-test alerts detect silence with the delays below, not the lost cause.

- **Lines.** Each component writes one line, `page source=<component> cause=<token> detail=<text>` (3a-3's form, `source` added by the shipper from the unit or container name), to standard error. Containers use Docker's journald driver; Fluent Bit ships journald to a CloudWatch Logs group in the backup region (19.6, 19.7); a subscription filter on `page` runs `fbx-pilot-pager`, which sends each line independently to Telegram and SMS through Twilio (decision 5).
- **Metrics and events.** Heartbeats, the clock, disk, node tip age and backup age are CloudWatch metrics whose alarms treat missing data as breaching; S3 replication events, RTC alarms, SES bounce and complaint notifications and the budget go to the SNS topic `fbx-pilot-page`, which feeds the same function, which sends both destinations. Until slice 9c builds that pager, the node's alarms (section 7) go to the SNS topic `fbx-pilot-node-alarms` in the primary region, and it and the account budget (US$ amount and address from `~/.config/fbx/pilot-node.tfvars`, never committed) mail Rahul; 9c subscribes the pager function to that topic.
- **Outside AWS.** Each instance pings its own healthchecks.io check every minute (grace 5 minutes); the pager function pings `pager-daily` after it delivers the daily test page.

**External alert routes.** The API-down check and each instance and `pager-daily` heartbeat-silence alert independently deliver to both Telegram and SMS, with a receipt test for each alert on each destination. If a named service cannot deliver to either destination, record the particular alert, its single delivery path and the missing path as an owner-accepted exception in the runbook and gate evidence before funding; do not claim two-path delivery for it. Test receipt on its remaining path. Until capability and receipt are proved (19.9 and 19.20), the routes are conditional.

**Silence.** A host that is down stops its heartbeat line (alarm at 3 minutes) and its healthchecks.io ping (alert at 6 minutes, without AWS). A dead shipper stops the heartbeat line too. A dead pager (SNS, the function, Telegram) misses the daily 09:00 test page, which Rahul sees as no message, and healthchecks.io alerts at 25 hours. The primary region's loss leaves the pager in the backup region running.

**Every page any spec names:**

| Page | Source | Raised by | Stops by itself |
|---|---|---|---|
| clock fault | spec 1 Records 7 | exchange | orders, seals |
| records outage | 1 part 2, server loop | exchange | requests, seals |
| writer stopped (lease lost) | README Roles | exchange | everything |
| integrity breach (replay, two objects one key) | spec 1 | exchange, verifier | trading |
| batch unconfirmed 30 s | spec 1 rule 13 | monitoring query (16.9) | nothing |
| API down | spec 1 | external check of `/v1/markets` (healthchecks) | nothing |
| two-operator record journaled (wallet, enrolment, resume, limits, house) | this spec | exchange | nothing: Rahul confirms each within 24 hours |
| replication pending over 60 s, failed, RTC threshold, S3 event | spec 1, 1n | AWS | nothing (trading continues) |
| verifier heartbeat missing, stale position, breach, inventory finding, report missing | 1n | verifier, alarms | custody actions at 5 minutes |
| every `page rail=… cause=…` of the custody service (removals, stranger's spend, paid twice, refused broadcasts, reconciliation difference, funding stop, node rules, safety cancel waiting, fee cap, unbuildable cancel, authorized-only withdrawal, repeated refusals, decode errors, input without address) | 3a-3 | custody service | the rail pauses where 3a-3 says |
| provider stale, disagreeing or down; USDT check; nonce gap | 1m section 4, 3b | custody service | the rail pauses |
| liquidity wait; negative balance freeze | spec 3 | exchange or service (16.7) | the withdrawal waits; the account freezes |
| SES bounce or complaint | 1l | SES | nothing |
| Kratos or key backup failed or late; "backup due"; ceremony check failed | 1l, 1m, this spec | timers | nothing |
| hot parameter read by another principal | this spec | CloudTrail rule | nothing |
| host heartbeat; node volume at 70 % (`fbx-pilot-node-disk`); node measurement missing for two hours; node CPU credit balance under 144 (`fbx-pilot-node-cpu-credits`, plan 1zm); node tip over 30 minutes old; clock | this spec | alarms | the custody service pauses on node rules itself |
| node `pruneheight` within 4,320 blocks of the wallet's birth height (`fbx-pilot-node-prune`, from the ceremony on) | this spec, owner decision 15 | alarm | the custody service pauses the rails (16.13) |
| budget over its amount | 1b | AWS Budgets | nothing |
| daily test page | this spec | scheduler | nothing |

**What one person can do, honestly.** Rahul sleeps and travels; nobody else is on call. So every page that touches money already stops something by itself (the last column), and his target is to read each page within 12 hours. The one place a bound binds is the 24-hour wallet delay: an `owner_wallet_added` he did not make must be removed before it becomes active. Before being out of reach for more than 12 hours, he pauses each rail with one key (runbook "planned absence").

**The test page.** `deploy/pilot/page-test.sh` writes one line of each route from each instance and publishes one SNS message; `check/pages.py live` passes only when each arrives at both Telegram and SMS within 2 minutes, verified by destination receipt evidence, and each healthchecks.io check reports up. Test each page cause, not merely each route. Receipt and independent failure behavior are conditional on spike 20.

## 12. The runbook

`deploy/pilot/runbook.md`, one `##` entry per page cause and per procedure, each with the same fields: **Signal** (the page line or alarm), **Stops by itself**, **Check** (commands), **Do** (numbered), **Done when**, **Evidence** (what to commit under `deploy/pilot/evidence/`). The regions, bucket names, SES region and approval (1l), and the paging destinations are its header.

Entries: one per page of section 11's table, and these procedures:

- **Start and stop** each instance and stack; **deploy** a commit.
- **Pause a rail** (one key, `rail_paused` cause `operator`) and **resume** (both keys, only once `rail_state` shows the cause clear; 1m section 5).
- **Add a wallet:** Rahul signs the proof from that wallet, both operators verify it (1m: "the operators check the proof before they sign"), then sign `owner_wallet_added`; **remove** one.
- **Add or remove an invitee** (the invite file, 1l) and **remove an account** (Kratos's admin API).
- **Rotate** SMTP credentials, provider keys, pager credentials and a leaf certificate.
- **Restore from the second region** (spec 1 Records 3 failover, 1n section 4): follow all of 1n section 4, including the active-chain walk to its first gap, surviving verifier checkpoint, orphan handling and new backup; the cut is not before the verified run (3a-3 needs 17); every rail is paused after it (1m section 5).
- **Replace the backup region** (1n section 2; spec 1 "Losing a region").
- **Lose the pilot host:** a new instance by Terraform and Ansible, the journal restored from the archive, the identity database from its dump.
- **Lose the custody instance** (1m "Failover"). **Unsafe as written in 1m:** emptying a security group does not cut connections already tracked ("its tracked connections are not immediately interrupted", [connection tracking](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/security-group-connection-tracking.html), read). Stop or terminate the old instance and confirm `stopped` or `terminated` in the EC2 API; alternatively confirm its volume detached and the instance terminated. Only then move the policy and start a replacement. If confirmation is unavailable, stop and escalate an unresolved compromise to Rahul; a network ACL is not fencing and no second signer starts.
- **Lose an operator key:** use the offline copy if it exists (decision 4); otherwise stop new funding, withdraw what the open rails allow, and close the pilot (section 13); a new journal is the only way back (1m section 6).
- **Operator-key theft:** pause affected rails immediately and stop funding; revoke transport access. Open, funding-stop and closing rails permit withdrawals to active owner wallets under 1m; paused rails prohibit new prepares and first broadcasts, but permit status, prior-byte rebroadcasts and safety cancels. Resume needs both uncompromised operators and a cleared cause; a stolen operator key cannot be rotated in this journal. Escalate unsafe or inaccessible funds to Rahul.
- **Hot-wallet seed, descriptor or passphrase theft**, including one backup identity with possible ciphertext access: pause affected rails immediately and stop funding. The same state rules above apply; do not resume a compromised signer to move funds. Generate new keys in a new journal and migrate funds only by a safe authorized route. Escalate to Rahul for funds the protocol cannot safely move. Retained locked ciphertext remains decryptable with the old identity.
- **Host compromise:** pause affected rails immediately, stop funding and isolate the host; assume its accessible credentials and hot keys exposed, investigate, and follow the wallet-theft and fenced failover procedures as applicable. The same state-dependent withdrawal limits apply; escalate funds that cannot safely move to Rahul.
- **Uncertain receipt with two nonces live** (1c, "Left to hands"): keep the rail paused; both operators book it with `house_adjusted`.
- **Node maintenance:** stop `fbx-custody.service` before any `invalidateblock`, `reconsiderblock` or `preciousblock` (3a-3 owner point 12).
- **Planned absence**; **restore drill**; **quarterly age key check**.
- **Stop the pilot and return what is left** (section 13), including 1m's rule: never send more than the cap in one transfer.

**The check that keeps it complete.** `deploy/pilot/pages.yaml` lists every page (id, source, cause, routes, stops by itself); `python3 -I check/runbook.py` fails unless every page id and every procedure above has exactly one runbook entry with all six fields, every CloudWatch alarm and SNS rule in the Terraform code names a page id in the list, and every custody cause in 3a-3's pinned list is in the list. It runs in CI.

## 13. Stopping the pilot

1. 1m section 9 in full: both operators sign `rail_closing` on each rail; each seat cancels all; over-limit suspense is credited as room frees; each seat withdraws to Rahul's wallets, under the daily caps; the last reconciliation shows only 1m's listed remainders; every rail is paused.
2. **Holdings and suspense left** (1m section 9, step 4): suspense above the cap, balances below a rail's minimum, the ETH house's gas, dust, and `unknown_origin` entries wait for spec 3e. For an ordinary close, because coins remain at our addresses, **the keys are kept**: the SSM parameters, the KMS key (no deletion scheduled) and every age backup stay until spec 3e returns them. For compromise, section 12 governs instead: migrate safely and escalate any stranded remainder to Rahul.
3. **Torn down** (`deploy/pilot/teardown.sh`, then `tf.sh plan` showing only kept resources): the pilot host, custody instance and verifier, after a final node snapshot; the management relay after its last administrative use; the Elastic IP; the public DNS record; the pager after one last test page.
4. **Kept:** the archive buckets and their replicas (seven years, 1n); the keys bucket; the evidence directory; the final reconciliation records; the Kratos dump under the identity retention of spec 1 (linked to trade records as long as they are kept, prod-requirements).

## 14. Slices

| Slice | Builds | Needs | Only Rahul | Days |
|---|---|---|---|---|
| 9a | state bucket and lock table, the primary VPC `10.81.0.0/16` (public and private subnets, internet and NAT gateways, the default security group emptied), tags, the account budget, the alarm topic, Session Manager reach. The backup VPC and the peering move to 9d with the verifier, their first user | nothing | create the account (decision 1: done, 688090942172), per-person MFA access | 0.5 |
| 9b | custody instance and node volume, verified Core 30.2 (pruned, section 7), the measurement logger, the CloudWatch agent, the disk, measurement and prune alarms, **the first sync (long lead: start day one)** | 9a | confirm the alarm topic's email subscription | 0.5, then days of sync |
| 9c | pager: shipper, log group, function, SNS, alarms, healthchecks, test page, `pages.yaml`, `runbook.py` | 9a | Telegram chat, Twilio number, healthchecks account | 1 |
| 9d | pilot host (1b and 1l stack), clock checks, S3 wiring of 1n | 9a; images of slices 3, 6, 8 | SES identity; **request SES production access before inviting testers (long lead)** | 1 |
| 9e | SSM, KMS, IAM conditions, `ExecStartPre`, CA tooling | 9b | | 0.5 |
| 9f | ceremony, backups, drill, `ceremony.py`, `drill.py` | 9b synced, 9e; slice 5 | devices, keys, attendance | 1 |
| 9g | `bitcoin_synced.py`, `pilot_prelaunch.py`, the launch renderer | 9f; the operator command line (16.1) | signatures | 0.5 |
| 9h | runbook entries, teardown script, a game day firing every page | 9c to 9g | read every page | 0.5 |

That is 5.5 working days, above the plan's 3 to 4; the sync and the external accounts run in parallel. Also long lead: the budget tag's activation (1b, a day); SMS origination registration if SNS is used for Australia (sender ID "registration required"); Alchemy and Infura accounts.

## 15. Done when

Each check fails hard when a tool is missing or cannot run, and never skips. Infrastructure checks use the real tools against the real account. Rows marked CI run on the DL380 runner (`dl380`); the others need the pilot account (state: Terraform applied at the commit) and run from the operator's machine or the host.

| # | Claim | Command | Outcome | Where |
|---|---|---|---|---|
| 1 | The cloud matches the code | `deploy/pilot/tf.sh plan -detailed-exitcode` | exit 0 | account |
| 2 | Each instance matches the code | `deploy/pilot/play.sh <commit> --check`, then a real run twice | `changed=0` each time | account |
| 3 | Pilot names, tags, state and tested access are apart | `python3 -I check/pilot_host.py apart` | every resource tagged `fbx-env=pilot` and named `fbx-pilot-*`; the state holds no other; negative IAM and automation attempts against both protected instances are denied, including broad grants; no changes are made | account |
| 4 | The hosts are what section 4 says | `python3 -I check/pilot_host.py live <commit>` | ports, users, modes and start order; section 4 network acceptance table; Session Manager start without MFA denied; pilot role cannot read `hot/*` | account |
| 5 | Only the custody instance opens hot secrets | `python3 -I check/pilot_host.py hot` | `GetParameter` on `hot/*` succeeds from the custody instance, fails from the pilot host and from a second instance given the same role | account |
| 6 | The clock is good everywhere | `python3 -I check/pilot_host.py clock` | 1b row 6 on each instance; error under 1 ms | account |
| 7 | Core is verified | `python3 -I check/pilot_host.py core` | the installed binary's hash equals the tarball's in `SHA256SUMS`, which `verify.py bin` accepted | account |
| 8 | The node is synced and checked | `python3 -I check/bitcoin_synced.py` | every condition of section 7 | custody instance |
| 9 | The ceremony holds | `python3 -I check/ceremony.py verify` | section 6, including denied ceremony write and successful intended read; operator comparison requires launch | account |
| 10 | The backups restore | `deploy/pilot/drill.sh`, then `python3 -I check/drill.py <evidence>` | all of section 8, including independent restores, chain comparison and 1n archive drill | account |
| 11 | Every page reaches Rahul | `python3 -I check/pages.py live` | every page cause and each external API-down and heartbeat-silence alert received at both Telegram and SMS within 2 minutes of each alert firing, except individually accepted single-path exceptions in section 11; healthchecks up | account |
| 12 | Silence is noticed | `python3 -I check/pages.py silence` | stop shipper and instance separately; verify heartbeat alarms and outside alert; disable SNS and pager function separately and verify daily-test failure detection, including its delay | account |
| 13 | Seeded secrets are detected in enumerated artifacts | `python3 -I check/pilot_host.py secrets` | seed distinct synthetic secrets only in disposable fixtures of each artifact type: Terraform state and state versions, git files, playbooks, service logs, evidence, shell history, AMIs and backups; each scan detects its seed and passes on a clean fixture. Scan real artifacts of each type read-only, including retained versions, AMIs and backups, for real secrets' fingerprints; no seed is planted in real state or artifacts | account |
| 14 | The runbook is complete | `python3 -I check/runbook.py && python3 -I check/runbook_selftest.py` | two `PASS` lines; the self-test plants a page with no entry and an alarm with no page id, each refused | CI |
| 15 | The ceremony and drill checkers are right | `python3 -I check/ceremony_selftest.py && python3 -I check/drill_selftest.py` | planted mismatches refused | CI |
| 16 | The launch is the one checked | `python3 -I check/pilot_prelaunch.py --launch <hash>` | the journal's seq 1 hashes to the rendered line; caps, rails, operators as section 9 | account |
| 18 | Verifier trust sets are separated | `python3 -I check/pilot_host.py tls` | verifier leaf accepted on verifier calls; custody and operator leaves rejected there; verifier leaf rejected on custody and operator listeners, whose own leaves succeed; on each listener replace the listed leaf public key, then the new leaf succeeds and the old leaf is refused despite a valid CA chain | account |
| 17 | The node checker is right | `python3 -I check/bitcoin_synced_selftest.py` | against recorded RPC and Esplora bodies, each failing field is named | CI |
| 19 | The network and node code is what sections 4 and 7 say, offline | `check/pilot_node.sh` | every line `PASS`: `terraform validate` and `terraform test` on mock providers (no route from the internet to the private subnet, no public address, no ingress rule, IMDSv2, the 300 GiB encrypted gp3 volume, the alarms, the account guard, and the disk alarm's namespace, metric and dimensions against the agent configuration the playbook renders); the configuration graph; `ansible-playbook --syntax-check`; the Core installer refuses a planted bad hash, an unsigned or under-signed `SHA256SUMS`, one pinned key signing three times, expired and revoked signing keys, a changed `verify.py` and unsafe tarball members, installs what it copied even when the release directory is swapped during verification, and installs the real 30.2 release; the rendered `bitcoin.conf` runs a real 30.2 node that is pruned, has the filter index and no `txindex`, binds RPC to loopback alone and has no wallet, and the measurement logger reads it; `tf.sh` refuses another account; the custody role, with `AmazonSSMManagedInstanceCore`'s pinned document, reads no SSM parameter in any `terraform test` state (`python3 -I check/iam_param_reads.py deploy/pilot/terraform`, section 5), and its `fbx-pilot-node-no-parameter-reads` policy is exactly two Deny statements on `*`, the four parameter reads and `ssm:DescribeParameters`, with no `NotAction`, `NotResource` or `Condition`, so dropping any of the five fails even where the managed policy grants it nothing today (PR #209 review round 1); shellcheck | CI |
| 20 | The saved plan is the pilot account's and tags everything | `AWS_PROFILE=fbx-pilot deploy/pilot/tf.sh plan`, then `deploy/pilot/tf.sh show -json \| python3 -I check/pilot_node_plan.py` | `PASS`: the provider allows only 688090942172; every taggable resource's `tags_all` has `fbx-env=pilot`; only creates; the resource count printed | account |

**Gates and state.** Before launch, with applied infrastructure and a synced node but no real launch or funds: rows 1–8, 13–15, 17, 19 and 20; section 6's ceremony checks excluding launch comparison. Exercise rows 11–12 and 18 and any other check requiring a journal or exchange, verifier or custody listener against isolated synthetic services: a test journal and test listeners, with synthetic causes and credentials. The test services cannot write to the pilot journal or act on funds. Static runbook completeness and its self-test (row 14) run now; the live game day runs later.

After launch and before funding, with the real journal, running exchange, verifier and custody service, house addresses, enrolled seats and active owner wallets: rows 9–12, 16 and 18, the live game day, and every part of any other row requiring the real journal or those running services. Repeat the network table's live listener handshake here if it could only use a test listener before launch. Verify real external-alert receipts and record any accepted exception. Ongoing: row 9 daily, row 10 at section 8 triggers, rows 11–12 on pager changes and game days, and infrastructure checks after changes. Every check that cannot run, including one with missing prerequisites, fails its gate; no skips.

Inputs supplied to slice 10 (rehearsal) and slice 11 (checklist): rows 1 to 20, the evidence directory, the runbook, and the game day's record.

## 16. Needs another spec

1. **The operator command line** (1c section 5, 1o section 3): no spec builds the tool that renders a pilot record's canonical bytes, collects two Ed25519 signatures and calls the operator listener, nor the operator calls for the eight signed pilot kinds; 1o's operator table has only four calls. Without it there is no launch (section 9).
2. **`house_address` on the operator listener.** 1o: "`POST house_address` `{rail, address}`"; 1c: "in a mainnet journal `house_address(rail, address, asset, nonce, operators)`, signed by both operators". 1o must take 1c's mainnet form.
3. **Caps at the launch.** 1m: "The launch carries the pilot's values"; 1c section 2 (mainnet rails) agrees, but 1c section 2 (`limits`) says "The US$100 pilot's ... are set by a `limits_changed`". This spec follows 1m; 1c should drop the second sentence for mainnet.
4. **Restore drill cadence.** Spec 1 Records: "every week, a restore ... runs automatically"; prod-requirements: "tested every week"; 1n section 4 specifies before funding, after replacement and at close; its owner acceptance requests this pilot deviation from the weekly production requirement. Section 8 follows 1n.
5. **Gas top-ups.** 1m section 3: "a gas top-up ... is 1.5 times the sweep's estimated fee"; 3b:
   "the checked shortfall plus a configured bounded margin". 3b must take 1m's figure or 1m changes.
6. **Verifier listener address and port:** select these for 1n section 3 before 9d; the two routes and their trust are specified there.
7. **Who emits** spec 3's "operator is paged to fund the rail" and the negative-balance page: 3a-3's cause list has neither.
8. **The custody service's clock read** (3a-3 owner point 13): 3a-3 must add reading chrony with the exchange's formula and add `clock` to its causes.
9. **The 30-second unconfirmed-batch alarm** (spec 1 rule 13) needs its query on format 2's `segment_confirmed`; 1c section 8 leaves `trade_report_late` to a later format.
11. **Access and fencing:** 1m section 6 says "SSH only from the operator's address" and section 1 says "security group emptied, then stopped". This spec prohibits inbound SSH and requires EC2 state confirmation before replacement. Amend 1m to record these stricter controls.
10. 3b's status line still calls 1m "a draft at gate 1"; 1m was approved on 2026-11-13.
12. **Listener leaf key allowlists:** 1o section 3 and slice 4b currently authorize any leaf issued by a listener's CA. Add a per-listener client public-key list to its settings, require both the existing CA chain check and membership for custody, operator and 1n's verifier listener, and specify replacement and rejection tests as in sections 5 and 15. This is a change to 1o, not a property of its current settings.
13. **The pruned node** (owner decision 15, 2026-11-16). The pilot's node is pruned with `blockfilterindex=1` and has no `txindex` (section 7). These must change, and this spec does not edit them:
    - **3a-2** requires `txindex`; its transaction reads must pass the block hash (`getrawtransaction <txid> 2 <blockhash>`), and its regtest tests must run the node pruned, with the filter index and without `txindex`.
    - **3a-3** must read every transaction through its block hash in the same way, and own its part of the keep-since-wallet-birth rule: a cause that pages and pauses the rails when `pruneheight` comes within 4,320 blocks of the wallet's birth height, with the birth height in its settings.
    - **1m section 4** says "A full node with `txindex`": it becomes a pruned node with `blockfilterindex` that keeps every block since the wallet's birth.

## 17. For the owner

**Decisions** (recommendation first; then what happens if the answer is no):

1. **Decided 2026-11-16: "1b".** A separate AWS account, 688090942172, which the build machine deploys into through `OrganizationAccountAccessRole` (profile `fbx-pilot`). The credentials are standing, so section 4's trust boundary names the build machine's keys as able to change the hot-secret policy and turn off the trail.
2. **Decided 2026-11-16: "2 yes".** Primary `us-east-1`, backup `us-west-2`. Amazon Time Sync in `us-east-1` is checked by section 10's clock row on the first instance.
3. The pilot's origin `https://pilot.fbatchex.com`. No: another name, no other change.
4. Operator keys as OpenSSL Ed25519 files on two of Rahul's machines, each with one offline encrypted copy kept apart from the other key. No copies: a lost key ends the journal (1m).
5. Pages to Telegram and Twilio SMS for every cause, and healthchecks.io outside AWS. A named external alert that cannot deliver on both paths needs the explicit exception and receipt evidence in section 11. No SMS for the common pager: the gate fails and funding cannot proceed.
6. Read each page within 12 hours; confirm each two-operator record within 24 hours; pause every rail before being out of reach for more than 12 hours. No: section 11's honesty claim fails.
7. Bitcoin Core 30.2 for the pilot, as CI. No: CI moves first to the chosen version.
8. `assumevalid` at its default. No: full script checks from genesis, a longer first sync.
9. Restore drills at all section 8 triggers. No: the funding or continued-operation gate fails.
10. Request SES production access before inviting testers, and verify sandbox exit (1l section 2). No: do not invite testers; the 1l gate remains open.
11. The maker's key secret (1k Open) moves only on Rahul's own device: every seat is his.
12. The pilot's `markets` values at launch: certification's (1c section 9), since the caps bind first. No: Rahul sets each value before the launch.
13. Keep the keys and backups after an ordinary close until spec 3e returns what is left. No: those remainders are lost.
14. Accept 1n’s pilot-only archive drill cadence and other listed deviations (1n, For the owner before launch). No: resolve the production requirements before funding.
15. **Decided 2026-11-16: "3 yes, pruned, up to US$150 a month"** (item 3 of the lead's brief that day) for the node and its network: `m7i.large`, a 250 GB gp3 node volume (raised to 300 GiB after review on 2026-11-16, section 4), `prune=150000`, `blockfilterindex=1`, no `txindex`, a private subnet behind a NAT gateway, no inbound SSH, the 70% disk alarm, the hourly measurement, and the keep-since-wallet-birth rule (section 7). Section 18 prices it at about US$137 a month; the month of the first sync adds a one-off NAT data charge of about US$35 for the roughly 783 GB the sync downloads, which the owner was told about separately. **Changed 2026-12-02** (owner, after November's bill): the node becomes `t3a.medium` with `dbcache=1000` on standard credits, and the NAT gateway is to be replaced by a NAT instance after a rehearsal (plan 1zm).

**Only Rahul can physically:** create the account and its MFA; make the two operator keys and two age keys and their offline copies; attend the ceremony; sign the launch, the house addresses, the enrolments and each wallet; sign each wallet's proof from that wallet; open the Telegram chat, Twilio number, healthchecks.io, Alchemy and Infura accounts; type an age identity at each drill; open each age key quarterly; record counsel's advice (gate 3).

## 18. Costs

Monthly, US$. The owner's approximately US$160 per month is the budget (pilot plan, 2026-11-13), not a measurement of this deployment; owner decision 15 caps the node and its network at US$150 a month. Deployment total: **not yet priced** beyond the node. Rates for the node come from `aws pricing get-products --region us-east-1` on 2026-11-16 (service codes `AmazonEC2`, `AmazonVPC`, `AmazonCloudWatch`, `AWSDataTransfer`), at 730 hours a month.

**The node and its network (slices 9a and 9b), `us-east-1`:**

| Item | Quantity | Rate | Per month |
|---|---|---|---|
| `t3a.medium` on demand, Linux, standard credits (from 2026-12-02, plan 1zm; was `m7i.large` at US$0.1008/h, 73.58) | 730 h | US$0.0376/h (`BoxUsage:t3a.medium`, read 2026-12-02) | 27.45 |
| Node volume, gp3 | 300 GiB | US$0.08/GB-month (`EBS:VolumeUsage.gp3`) | 24.00 |
| Root volume, gp3 | 20 GB | US$0.08/GB-month | 1.60 |
| NAT gateway | 730 h | US$0.045/h (`NatGateway-Hours`) | 32.85 |
| The NAT gateway's public IPv4 address | 730 h | US$0.005/h (`USE1-PublicIPv4:InUseAddress`) | 3.65 |
| CloudWatch: 4 alarms (with the CPU credit alarm), 3 metrics, the measurement log | 4, 3, under 1 GB | US$0.10 per alarm, US$0.30 per metric, US$0.50/GB ingested | 1.30 |
| **Monthly run rate** | | | **about 91** (90.85; 136.88 on `m7i.large`); plan 1zm slice B takes about 25 more off by replacing the NAT gateway, plus NAT data and internet egress (US$0.045/GB processed, US$0.09/GB out), a few GB a month for a non-listening pruned node, to measure |
| **The first sync, once** | about 783 GB downloaded (the chain's block data on 2026-11-16) | US$0.045/GB processed (`NatGateway-Bytes`) | **about 35, once**: the month of the first sync costs the run rate plus this charge |

The run rate is within the approval's US$150 a month. If the owner wants the first sync's month under it too, the cheapest fix that keeps the design is to let the sync's peer traffic leave over IPv6 through an egress-only internet gateway, which has no per-GB charge, and keep IPv4 through the NAT gateway for Session Manager and the rest (to spike before any change).

**The rest of the pilot:**

| Item | Quantity and region | Rate, source and date |
|---|---|---|
| Pilot host, root and data storage, public IPv4 | one; primary us-east-1 | not yet priced |
| Verifier and storage | one; backup us-west-2 | not yet priced |
| Management relay and storage | one; primary us-east-1 | not yet priced |
| Archive storage, replication, requests and transfer | two regions; volumes and request rates to measure | not yet priced |
| Wallet backups, Object Lock versions and requests | backup region; size and request rates to measure | not yet priced |
| Snapshots and drill instances | weekly snapshots; drill hours and regions to measure | not yet priced |
| CloudWatch, logs, alarms, SNS, Lambda and inter-region traffic | both regions; volumes and counts to measure | not yet priced |
| KMS, SSM and Session Manager | both regions; keys, parameters and requests to count | not yet priced |
| Telegram, Twilio SMS, healthchecks, RPC providers and SES | quantities and regions to measure | not yet priced |

## 19. To spike before the slice builds

Each is a fact this spec needs and did not read in the third party's own documentation.

1. First-sync time and disk on `m7i.large` (the sync ran on it; the node is `t3a.medium` from plan 1zm) with `prune=150000` and `blockfilterindex=1`, and the `dbcache` to use: the custody instance's own `fbx-node-measure.timer` logs `getblockchaininfo` and `du -sb` of `blocks`, `chainstate` and `indexes` hourly to the log group `fbx-pilot-node-measure` (section 7); the spike's result is that log.
2. Whether `listdescriptors true` needs the wallet unlocked: on regtest, `bitcoin-cli -rpcwallet=w listdescriptors true` on a locked encrypted wallet.
3. Whether a `backupwallet` file of an encrypted wallet restores with its labels, and whether 3a-1's label lookup works after an `importdescriptors`-only restore: a regtest test in fbx-custody.
4. Whether `ec2:SourceInstanceARN` with `StringEquals` on one instance ARN limits `ssm:GetParameter` and `kms:Decrypt`: two instances with one role, `aws ssm get-parameter --with-decryption` from each.
5. Whether `getrawtransaction <txid> 2 <block>` gives `prevout` on 30.2 (3a-3 cites 31.0's page):
   regtest call on 30.2. **Done 2026-11-16:** on a pruned 30.2 regtest node with `-blockfilterindex=1` it gives `vin[].prevout.scriptPubKey.address`; without the block hash it fails with -5.
6. Fluent Bit's systemd input and CloudWatch Logs output to another region, and that a stalled output never blocks journald: `fluent-bit -c` with the output region set, then block egress.
7. That Docker's journald log driver never blocks a container's writes when journald is slow:
   `docker run --log-driver journald` under a throttled journald.
8. SNS in one region invoking a function in another: `aws sns subscribe --protocol lambda` across regions, then publish.
9. healthchecks.io's Telegram integration on the free plan: add it and send a test.
10. Telegram's `sendMessage` from the function, and reading the chat back for row 11: one call with the bot token.
11. SES SMTP credentials from an IAM key limited to one identity: create, derive, send one message.
12. OpenSSL `pkeyutl -sign -rawin` with an Ed25519 key matches RFC 8032 test vector 1: sign it and compare with `check/ed25519_rfc8032.py`.
13. CloudTrail records `ssm:GetParameter` on `hot/*` and an EventBridge rule can match the caller:
    read a parameter, then `aws cloudtrail lookup-events`.
14. bitcoind's option to make the RPC cookie group-readable: `bitcoind -help | grep -i cookie` on 30.2.
15. Weekly EBS snapshots of the node volume by Data Lifecycle Manager: a policy on a test volume.
16. Instance and gp3 prices in the chosen regions: the AWS pricing pages or `aws pricing get-products`. **Done for the node, 2026-11-16** (section 18); the other rows remain.
17. Kratos's admin API identity deletion on v26.2.0: `DELETE /admin/identities/{id}` against the local stack.

18. Conditional claims to settle before relying on them. Record the document URL, version and date read, or the spike result and date, in the evidence:
    - Terraform drift exit codes and Ansible check/diff behavior: `terraform plan -help` and `ansible-playbook --help`, then run each against a disposable changed fixture.
    - SSM SecureString tier, KMS, cost and Secrets Manager rotation and replication: read the current AWS Parameter Store and Secrets Manager pricing, rotation and replication documentation; record the pages and date.
    - age version, two-recipient encryption and independent recovery: `age --version`, `age --help`; encrypt a fixture to two recipients and decrypt separately with each identity.
    - Core RPC fields, index status, backup, restore, descriptors and wallet passphrase changes: run `bitcoin-cli help getblockchaininfo`, `getindexinfo`, `backupwallet`, `restorewallet`, `listdescriptors`, `importdescriptors` and `walletpassphrasechange` on the pinned 30.2 regtest node; perform both fixture restores and compare labels and signing (also 19.2–3).
    - Core `txindex` and pruning incompatibility and index behavior with assumeutxo: start a disposable 30.2 regtest node with both `-prune` and `-txindex`, then exercise snapshot loading and inspect `getindexinfo` from genesis. **The incompatibility is settled (measured 2026-11-16: 30.2 refuses the pair);** assumeutxo remains.
    - OpenSSL CA and leaf issuance, encrypted Ed25519 keys and raw signatures: create four test CAs and leaves using the pinned configuration, verify chains with `openssl verify`, and run the signature vector in 19.12; compare `ssh-keygen -Y sign` output with raw signing bytes.
    - Compose start order, `unless-stopped`, systemd restart and tmpfs cleanup: start a disposable stack and units, stop and fail each component, and inspect order, restart and cleanup.
    - CloudWatch missing-data alarms, SNS event routing, S3 replication events and RTC, SES bounce and complaint notifications, and budget events: configure disposable sources and alarms, suppress data or inject each event, and record its delivery to the pager.
    - healthchecks.io check intervals, grace, daily-test silence and API-down monitoring: configure disposable checks, stop pings and the test API in turn, and time each alert; verify both destinations under 19.20.
    - chrony tracking and Amazon Time Sync behavior: inspect `chronyc tracking` and AWS EC2 time documentation in the selected region; compare the exchange formula with a controlled bad-clock fixture.
    - EBS snapshots and restore, S3 versioning, Object Lock and retention, and KMS key retention: create disposable resources, restore a snapshot and attempt deletion of a locked version and a retained key; record results without changing pilot resources.
    - Twilio SMS and Telegram delivery, including provider failure: send test messages through each API and verify receipts, then block each path separately (19.20).
    - Kratos encrypted database backup and restore, admin deletion and SES SMTP: restore a disposable identity database and sign in, exercise deletion (19.17) and send through the scoped credentials (19.11).
    - Bitcoin explorer and Ethereum provider endpoints, response fields and freshness: query the two configured explorers at the same height and both providers on a test request; record endpoints, responses and dates, and exercise stale and disagreeing fixtures.
    - Session Manager, CloudTrail, Fluent Bit, Docker journald, cross-region SNS, EC2 source condition, snapshot scheduling and pricing: the separate spikes 19.4, 19.6–8, 19.13, 19.15–16 and 19.19 settle these claims.
19. Session Manager access and MFA: inspect AWS Session Manager and IAM MFA condition documentation; attempt `aws ssm start-session --target <instance>` with and without MFA, and test port forwarding. Confirm private-instance connectivity and NAT requirements before provisioning; verify the agent runs under a dedicated identity and that the relay egress firewall denies other identities. If it cannot, design and test an equivalent enforcement before launch.
20. Pager delivery: send every cause through the actual shipper, SNS and function; verify actual Telegram and SMS receipts independently, then disable SNS and the function in turn and time the outside alert. Until this passes, delivery and failure-detection claims are conditional.

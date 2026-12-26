# Plan 1zzi: the Money v0 stack and the second deploy target

Status: proposed, 2026-12-26. Class A. Implements the deployment design for plan slice S4
(`queue/out/realmoney/plan.md` §§2, 4), under 1zzh V1, V9, V13, V14, V17 and V18. The plan
below gives S13 its inputs and S14 its recovery proof. Funding still needs the gates in 1zzh §5.

## 1. The host and the stack

Use the existing pruned Bitcoin mainnet node. `deploy/pilot/terraform/node.tf:97-149` declares
`m7i.large` (8 GiB per the Money v0 plan's host sizing), encrypted 20 GiB gp3 root and a kept,
encrypted 300 GiB gp3 node disk at `/srv/bitcoin`. The plan's 250 GB predates the increase recorded
in 1p §4 (`001p-pilot-host-and-operations.md:106`). The instance has no public address or ingress
rules and uses the private subnet's NAT route (`node.tf:6-17,97-103`, `network.tf:45-68,82-101`).
Bitcoin Core stays native, pruned, with a filter index, peer listening off, and RPC on loopback
(`deploy/pilot/ansible/bitcoin.conf.j2:1-9`, 1p §7). Use V9's watch-only descriptor wallet and
keep blocks from its recorded birth height. The tree gives declared infrastructure. The live
instance and volume identity, attachment and mount state, current sync and prune height, wallet
state, free memory and disk, peak CPU and I/O, and the ability to sustain both workloads still
need measurement. Before enabling the target, record the node's `getblockchaininfo` and
`fbx-node-measure.timer` evidence, free space, memory and I/O under a production-shaped replay,
backup and restart. A missed node, seal or replay bound holds the target (`check/mainnet_node_readonly.py`,
`deploy/pilot/node_measure.py`, 1p §§7, 19.1).

Run a distinct `fbx-money` Compose project and systemd unit. Reuse the pilot's digest-pinned
exchange, front (Caddy) and PostgreSQL 17 with pgBackRest, the pinned Kratos service and its
migration, and the one-shot database initialization and exchange install. Keep `journal`,
`identity` and `kratos` in that one PostgreSQL cluster with separate roles. Bind its data to a
dedicated, encrypted, kept gp3 EBS volume (provisionally 40 GiB, from the pilot's root size,
`deploy/aws/terraform/pilot/main.tf:788-807`). Keep `exchange-data` at `/var/lib/fbx` on the same
money disk, including recovery and archive breach markers. Size it before enablement using §7.
Fail start before Compose if the volume is absent, wrong, or unexpectedly read-only.
Put releases, runtime secrets, deploy locks and logs in money-specific paths and services.
Reuse native Bitcoin Core and host chrony. Run the
keyless custody image with host networking as in 1p §4 and plan slice S3's verifier as a host service,
under their own service identities. Only custody among the money services reaches Bitcoin's
loopback RPC and holds its cookie. Owner signing stays on the laptop and the hardware device.
Use real S3 and the host clock. The rendered stack has no MinIO,
storage initializer, test tools, cert wallet helpers or quoting bot. (`deploy/compose.yaml`,
`deploy/compose.identity.yaml`, `deploy/aws/compose.pilot*.yaml`, 1zzh V9 and plan §§2, 4.)

Before sharing the node, record the owner's legacy custody disposition. 1p §§6–8 describe the old
encrypted wallet, `hot/bitcoin-passphrase`, `hot/ethereum-seed`, private descriptor backups and
node snapshots. Check what actually exists. If present, the owner accounts for any old funds,
preserves recovery evidence offline, stops and masks the old custody service and key-fetch timers,
revokes their grants, unloads the old wallet and removes its files and runtime secrets from the
active host and volumes. Remove live legacy SSM parameters after the owner has verified recovery.
Fence retained backups, snapshots and versions behind owner-only recovery access and exclude them
from money restores. Preserve locked copies and `/var/backups/fbx-*`. Start Core with only the new
watch-only wallet and prove no legacy service, wallet, grant or readable recovery copy can supply
a spending key to the host or deploy runner. (`001p-pilot-host-and-operations.md:149-151,177-179,198-214`,
`deploy/pilot/terraform/node.tf:65-85`, 1zzh V9.)

Money has its own database, journal, archive pair, backup repository, identity and session state,
application networks, credentials, trust roots, and launch and rollout records. Only the release
artifacts and deploy pipeline are shared with the tester stack. The colocated services share
hardware and the node's outbound route. A host compromise can affect both the exchange and local
verifier. Plan §5 defers a remote verifier until trading or the higher funding threshold. The
verifier still reads the replica with its own read-only identity and authenticates to the
exchange as S3 specifies. If S3 has no valid verified position, custody stays closed.

## 2. One pipeline, two targets

Keep `.github/workflows/deploy-pilot.yml` and the existing CI, snapshot, idle and rollout gates.
Hold its existing `deploy-pilot` concurrency group for the whole workflow, including the second
job, so it still serializes with `.github/workflows/infra-pilot.yml`. Keep the pilot job on
`fbx-deploy`. The second job depends on it and runs on an ephemeral hosted runner against the
protected, main-only GitHub environment `money`. Like `pilot`, use explicit deployment records
for the pinned commit and disable implicit job deployment records. With the workflow's empty
default permissions, give the money job `contents: read`, `checks: read`, `actions: read` for
checkout and CI/receipt reads, `deployments: write` for status, `issues: write` for halts, and
`id-token: write` for AWS (§3). The pilot job retains snapshot dispatch and receipt publication.
The money job waits if required upgrade evidence is absent. Leave the infra safe-plan
allowlist alone. Owner-reviewed infrastructure provisioning precedes target enablement
(`deploy/aws/pilot-plan-class.py:70-97`, `deploy/aws/tf-auto.sh:45-66`).

1. Pin full commit `C` from main and promote only on a genuine `pilot` stack success for that exact
   SHA. The driver inspects the intact rollout record after `all --wait`: W8, U7 and all required
   follow-ups must have passed. Any W8R, U7 exit 45 or F1–F3 breach makes that rollout ineligible,
   even when `all` exits 0 and the pilot deployment API says `success stack`. A page success,
   branch mismatch, pointer fallback, CI success alone, `WAIT` with exit 0 or a manually recorded
   stack status supplies no receipt.
   The pilot job publishes an immutable Actions artifact named by the pilot deployment ID with
   `C`, run and attempt IDs, rollout ID, status ID, fixed step outcomes and the W1 digest manifest.
   Keep full logs on the pilot runner. On every run, including `nothing to deploy`, use the run ID
   in the pilot deployment payload to find the artifact by deployment ID on that main workflow run.
   Fetch by artifact ID and verify the digest and bindings to the deployment record, latest stack
   status and release digests.
   Missing, ambiguous or expired proof holds promotion until a full pilot proof can be recorded for
   that SHA or a newer stack release passes. A page-only main head needs the full pilot stack path
   before promotion. (`deploy/aws/auto-deploy.sh:60-147,269-322,346-438`,
   `pilot-rollout.sh:122-135,1277-1334`, `rollout/pilot_release.py:41-58`, runbook “Automatic deploys”.)
2. Recheck that `C` is still main's head and the pilot receipt is for its current successful stack.
   Read money's last successful stack and compare its SHA, launch hash and live digests with host
   facts. A money success for `C` is a no-op. Otherwise classify the entire change from money's
   current SHA to `C` with the money settings and run same-SHA CI evidence and the upgrade rehearsal
   from that money base. Refuse unknown state, missing evidence, wrong target, changed main or a
   non-ancestor base. For the first start, an owner-declared bootstrap binds the node, empty
   dedicated volume, exact SHA and reviewed V18 inputs. It uses the same pilot receipt and checks.
3. Before writing to the host, record `in_progress` in `money`, linking the pilot deployment ID,
   `C`, from-SHA and rollout ID. Take the money host lock. Hold new custody work and verify the
   archive covers the exposed addresses and all authorized or prepared attempts. If a signing or
   broadcast step is unresolved, wait for custody to account for it before restart. Reuse W1's
   exact exchange, front and PostgreSQL digests and the release-pinned Kratos image. Pull by digest
   and confirm the running images. The verifier and custody slices supply their separately pinned
   components. Reuse rollout fact collection, backup, migration checks, readiness and snapshot
   follow-up, with money-specific route and
   identity proofs. Keep the journal, volume, generation, launch hash, identity and oldest held
   backup across restart. Use loopback read-only probes and the owner's established identity in
   rehearsal, with no temporary user or invite. Record `success` only when continuity, readiness,
   backup freshness and post-restart archive proofs pass. Record a failure and a `deploy-halt` on
   any failed step, breach, interrupted write or log loss. Keep the repository-wide halt on
   purpose. An open money failure blocks subsequent pilot and money mutations, because the two
   targets share the release workflow and require an owner to resolve unknown host state. An open
   pilot failure blocks both as well (`auto-deploy.sh:116-128,427-438`). Keep the logs private,
   publish only fixed proof lines and IDs. The owner inspects and records actual host state before
   closing a halt.

| Stop class | Disposition on money |
| --- | --- |
| `record-format`, `launch-terms`, `wipe`, `sign-up` (including qualified names), any `unclassifiable*` | Never accepted via `accept`. Carry forward `rollout/auto_input.py:53-65,624-634`. The approved V18 bootstrap is a ceremony. A running money journal cannot change its terms, format or snapshot format switches through this pipeline. |
| `faucet`, `invite`, `bot`, `server-side-key` (including qualified names) | Never accepted. Inspect committed templates, inputs and rendered settings, files, mounts, units and container environment before mutation and check live state again after restart. Refuse any faucet, certification liquidity/key command, invite file or setting, quoting bot process or credential, or server-side spending, seed, signer or operator key configuration. Internal TLS and storage credentials are separately allowlisted and are never wallet or operator keys. (1zzh V2, V9, V18.) |
| Any non-plan halt, wrong or unknown target, missing evidence or policy drift | Cannot be accepted. Add optional `workflow_dispatch` string inputs `accept_money` (exact comma-separated stop names) and `money_sha` (full SHA `C`). Require both, on main, with pilot `accept` empty. While that money plan halt is open, the pilot job can only return an existing eligible receipt for `C`. Money reclassifies and passes that one target/SHA halt if no other halt is open. A pilot `accept` and closing a halt cannot waive money's preflight. (`.github/workflows/deploy-pilot.yml:10-18`, `auto-deploy.sh:83-128,419-438`.) |

Every deploy rolls forward. A pilot wipe still requires the owner. Money has no wipe or rollback
step. Neither target automatically opens sign-up. Keep every `/var/backups/fbx-*` directory.
No release image builds or carries `fbx-recover-at` (`Dockerfile:8-17`, 1zzh V14.6). At V17 close,
stop the money services, retain the signed reconciliation and closed launch hash, mount the
preserved money volume read-only, and have deploy refuse that launch hash thereafter. (1zzh V17.3–5.)

## 3. Access and credentials

Keep every inbound security-group rule absent and `sshd` loopback-only. Reuse the pinned SSH host
key and Session Manager proxy pattern in `deploy/pilot/play.sh:24-36` and
`deploy/pilot/ansible/node.yml:57-66`. Give the owner an MFA-gated role for local port forwarding
on this node. Use one custom Session document per approved destination port (HTTPS front,
operator and signing-client routes), each fixing its target port and accepting no remote host.
Preserve mTLS and the exact permitted client leaves on internal roles. Keep database and Bitcoin
RPC outside the forwarding documents. Bind inter-service ports only to loopback or the
money-private container network. Prove refusal from the public internet, a VPC peer and an
unapproved session document or port. [Session document schema](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-schema.html).

The `money` job alone gets `id-token: write`. The AWS trust accepts `sts:AssumeRoleWithWebIdentity`
only for this repository's `money` environment and the STS audience. The environment admits
only main. Use a short-lived role per run and a separate deploy-only SSH key supplied only to
that ephemeral job. Pin the node identifier and host key from owner-provisioned configuration.
The host account can stage and apply a reviewed money release through a restricted entry point.
It cannot log in as root, use the Docker socket directly, change SSH or firewall configuration,
or run the owner's ceremony or recovery. It permits neither SSH forwarding nor agent forwarding.
Build servers receive source only (`dl380-usb/AGENT-WORK.md`).

| Runner permission | Resource and use |
| --- | --- |
| `ssm:StartSession` | The exact custody EC2 instance ARN and one account-owned SSH Session document, based on `AWS-StartSSHSession` with the destination fixed to port 22. Require the session document access check so the default shell document cannot be used. |
| `ssmmessages:OpenDataChannel`, `ssm:TerminateSession` | Session resources in the deployment account and region, scoped to the caller's sessions via `ssm:resourceTag/aws:ssmmessages:session-id = ${aws:userid}`. The runner starts a fresh session each time. |

Use the AWS SSH and IAM patterns as the policy reference. Test the pinned CLI and plugin with the
actual role in the access rehearsal. There are no runner grants for inventory discovery, Run Command,
session resumption, default shell or operator tunnel documents, ECR, S3, KMS, parameter reads,
IAM mutation or Terraform. SSH encrypts the deployment stream inside Session Manager. Record
session events and host rollout facts as evidence. [SSH session policy](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-getting-started-enable-ssh-connections.html), [session owner policy](https://docs.aws.amazon.com/systems-manager/latest/userguide/getting-started-restrict-access-examples.html), [SSM authorization keys](https://docs.aws.amazon.com/service-authorization/latest/reference/list_ssm.html).

Provision distinct, scoped host permissions for pulling the approved ECR repositories, the money
writer and verifier, and the money database backup. Keep the node's explicit deny on parameter
reads (`deploy/pilot/terraform/node.tf:65-85`). Use IMDSv2. For bridged exchange and PostgreSQL
credential access, reuse the guarded hop-limit-2 pattern from 1zze §6a, installing the deny before
the hop limit changes and restricting access to the two writer services' network. Restrict native
process access by service identity. Prove front, Kratos, unrelated containers and custody cannot
obtain AWS credentials, and the verifier identity can read its archive inputs without write access.

## 4. Backup and recovery

Use the pilot's pgBackRest, because one PostgreSQL backup and continuous WAL restore
all three databases to one cut. Use the existing backup overlay and timers, a money-only stanza
and S3 repository in the backup region, TLS, zstd, pgBackRest `aes-256-cbc`, and S3 SSE-S3 with
versioning and 35-day Object Lock COMPLIANCE. Keep five weekly fulls, daily differential backups
and WAL with PostgreSQL `archive_timeout=60`. Allow pgBackRest expiry to place delete markers in
its repository only, with no version deletion or retention changes by the host. Retain the pilot
lifecycle's 40-day noncurrent expiry. Use the backup and check timers. Have every full or
differential backup run `pgbackrest check` before declaring success, run `pgbackrest verify` daily
per 1zp §3.2, and check WAL freshness at each rollout. The pilot wrapper currently runs `info`
after backup and exposes `check` separately (`deploy/database-backup.sh:12-17`). Keep the separate
money archive pair versioned and locked for seven years, replicated cross-region with RTC. Seal the
money storage and identity secrets and repository cipher pass to the owner's offline `age` recipients
in the backup region and prove
unseal after a backup. Device seed and passphrase recovery remains offline under V9.7.
(`deploy/compose.backup.yaml:1-36`, `deploy/aws/ansible/pilot.yml:106-150`,
`deploy/aws/terraform/pilot/recovery.tf:1-121`, 1zp §§3.2, 3.4.)

Rehearse V14 and plan gate 12 on a fresh private money-shaped host and blank volume with the exact
release and real restore path, disabled broadcast and no funds. Fence old credentials and leases.
Keep the old volume as evidence. Restore pinned secrets, write the recovery marker before database
restore, then restore through newest continuous WAL. Catch up from verified records and audit from
genesis. Keep all rails paused.

Keep an encrypted node-volume snapshot in the backup region, copied on 1p §7's weekly node
snapshot cadence from the clean, fenced volume in §1. Verify each replacement copy can supply
blocks from the recorded wallet birth height and keep the last proved copy until its replacement
passes. For region loss, restore it to a separate node volume, catch up from Bitcoin peers while
preserving all blocks since birth, and rebuild the wallet from public descriptors only. Compare
the cut to the independent chain evidence. If no copy has the required history, sync Bitcoin Core
from peers on recovery storage sized to retain that history through rescans. Rehearse with the
primary region unavailable and reject a planted history gap even if PostgreSQL restores. (1p
§§7–8, `001p-pilot-host-and-operations.md:190-194,206-212`, 1zzh V14.2–4.)

Audit the rebuilt watch-only ranges and Ethereum indices 0 and 1, and reconcile at one journal position
and finalized cut per V13. Account for every exposed address, authorization and signed transaction,
including V19's outpoints and nonce fences. Restart the laptop under V14.2 and prove it holds no
signature. Recover or fence every unresolved attempt before two-key resume, prove the recovery
device can sign from seed and passphrase, and record the restored heads, archive lag and elapsed
time. Repeat with the primary archive unavailable. (1zzh V14 and its gate table, 1zp §§3.5, 3.8–9, 14.)

**Objectives for the rehearsal.** With healthy WAL and archive, budget about 60 seconds of
identity/session RPO and zero acknowledged journal records lost for host or disk loss after archive
catch-up. On region loss the journal cut is the verified replica head, with a 15-minute replication
objective while RTC is healthy. A money authorization, exposed address or broadcast must already
be inside that verified run (1m:413-416, 1zzh V14 and V19). Measure 60 minutes from host loss to
restored, bounded-checked service with rails paused, or 4 hours for region loss (1zp §3.9). Record
money RTO separately through full audit, chain reconciliation, fences and two-key resume. It has
no proven upper bound. Missing WAL, unhealthy replication, lost Bitcoin history or missing chain
evidence keeps the rails paused. Report the measured cut and elapsed time at gate 12.

## 5. Settings that differ

Pilot means its automatic certification path. Sources are `deploy/aws/pilot-settings.json`,
`deploy/aws/ansible/pilot-phase.yml:34-94`, `deploy/aws/fbx-pilot.service`, the pilot Compose
overlays and `deploy/aws/kratos.pilot.yml.j2`. Preserve the existing order limits, seal and clock
bounds, `FBX_ACCOUNT_OPEN_MAX=20`, `FBX_COMPRESSED_SNAPSHOTS=true` and pruning off. The account
open-order limit is separate from the single enrolled account in V1.

| Setting | Pilot | Money | Why |
| --- | --- | --- | --- |
| Target, paths and mounts | `pilot`, `fbx`, `/opt/fbx`, project volumes on pilot root | `money`, `fbx-money`, separate config/secrets/unit and dedicated EBS paths for PostgreSQL and `/var/lib/fbx` | Keep state, locks and recovery markers isolated. |
| `FBX_ENVIRONMENT`, faucet, certification liquidity/key command | `certification`, test affordances | `production`, all absent or disabled | V2 and 1m:61-64. `main.rs:700-730` disables faucet and certification key creation in production. `book.rs:751-763,2927-2930` refuses mainnet faucet claims. |
| `FBX_RETENTION_DAYS`, `FBX_ARCHIVE_EXPIRY_DAYS`, `FBX_LAUNCH_BESIDE` | 1, 2-day test-bucket expiry, beside available for certification wipe (`terraform/pilot/stack.tf:12-13`) | 2557, unset, unset | Keep one production journal and its archive. `crates/fbx-api/src/retention.rs:63-76,129-145` and `main.rs:309-320` refuse the pilot settings. |
| `FBX_RECORDS_BUCKET` / `FBX_BUCKET`, `FBX_PRIMARY_BUCKET`, `FBX_BACKUP_BUCKET`, archive region/account tuple and position | Test bucket, pilot archive pair configured, `primary` | Money primary and replica only, with their exact region/account tuple, `FBX_BACKUP_POSITION=verifier` | Mainnet refuses `primary` or no verifier source (`crates/fbx-api/src/http.rs:1794-1808`). Production checks distinct locked replicated buckets and no custom endpoint (`main.rs:1765-1825`). |
| `FBX_LAUNCH_TERMS`, rails, operator pins and limits | Test journal with terms optional, test-only renderer | V18-reviewed format-2 terms for `BTC/bitcoin`, `ETH/ethereum`, `USDT/ethereum`, two public operator keys and V15 caps. Owner bootstraps once and pins launch hash. | Current renderer/loader and writer refuse mainnet terms or pilot-rules launch (`deploy/aws/launch-terms.sh:15-28`, `crates/fbx-api/src/launch_terms.rs:110-130`, `crates/fbx-server/src/writer.rs:314-328,567-569`). V18/S1b supplies the one allowed path. Mixed rails, certification profile and mainnet format upgrade are refused (`crates/fbx-journal/src/custody.rs:529-536`, `record.rs:669-674,740-748`). |
| `FBX_JOURNAL_URL`, `FBX_KEYS_URL`, Kratos DSN/roles/session/CSRF secrets, `FBX_MASTER_KEY_FILE` material | Pilot cluster, owner and session state | Money-local equivalents with freshly generated independent credentials and one owner identity | Preserve login and journaled account linkage through restore. `FBX_DATA_DIR` remains explicit; a pilot-rules journal refuses fallback (`crates/fbx-api/src/main.rs:648-656`). |
| `sign_up`, `FBX_OPEN_REGISTRATION`, `FBX_REGISTRATION_INVITES`, `FBX_INVITES_DIR`, Kratos flows and SMTP | `invited`, `false`, invite file, pilot mail and test identities | `closed`, `false`, both invite settings absent, Kratos self-registration disabled and registration paths denied at Caddy. Provision the owner's one identity and link it in the owner ceremony. No pilot SMTP, mail bucket or test identities. | V1/V2. Removing the invite setting alone leaves the plain Kratos proxy (`main.rs:1738-1756`), so prove the block at both layers. S4d supplies the money-specific rollout contract below. |
| Front, `FBX_PAGE_ORIGIN`, listener binds and TLS | Public pilot HTTPS and port mapping; optional private custody/operator listeners | Same front image, owner-trusted local HTTPS origin over the tunnel, money-only runtime Caddy config and trust. Keep API loopback; publish only tunnel-facing ports on host loopback. Custody, verifier and operator roles have separate CA/leaf allowlists. | Preserves secure browser cookies and mTLS without an inbound rule. `main.rs:1829-1850` refuses a non-loopback API or ephemeral production port. |
| `FBX_DATABASE_BACKUP_{BUCKET,REGION,ENDPOINT}`, pgBackRest stanza/pass, `age` recipients and local snapshots | Pilot backup destination and secrets, daily root snapshot | Dedicated money backup destination and stanza, independent cipher pass and offline recovery recipients, daily snapshots of the dedicated money disk under the pilot's seven-copy schedule | One restore cut for the money cluster and its recovery markers. `recovery.tf:250-270`. |
| Custody daemon, chain and key inputs | No mainnet custody terms on tester journal | Keyless daemon, watch-only mainnet BTC wallet, two independent Ethereum mainnet providers and independent BTC evidence per V13 and 1m §5. No sweeps, gas top-ups, spending keys, private descriptors, seed, host passphrase or bot. | 1zzh V4, V9, V13, V18. S5–S10 supply the custody behavior and contracts. |

S4d makes the rollout input, classifier, rendered comparison and smoke target-aware. Bind the target
to the selected environment and host, and read that target's settings and file allowlist. Accept only
`closed` for money and require both invite settings absent from the first run. Classify bootstrap against
the empty money target with the owner declaration in §2, and upgrades against the previous money
release. Hold on any drift to `invited` or `open`, or any invite setting or file. Keep the pilot input
modes and its invite-removal stop. Give money a refusal probe for each registration surface and use
the existing owner identity for the rehearsal in §2. (`rollout/input.py:6-11,43-46`,
`auto_input.py:141-152,419-436`, `compare.py:242-256`, `pilot-rollout.sh:1074-1092,1099-1105`.)

## 6. S13 hooks

Emit target-tagged heartbeat and readiness, writer/lease, clock and disk, WAL age and backup check,
replication and verifier freshness/lag, node tip/prune margin, provider disagreement, rail pauses and
V13 reconciliation differences. Consume the existing `page source=... cause=... detail=...` line,
metric and external heartbeat conventions (1p §11, runbook “The database backup disk is filling”).
S13 routes to the agent first and escalates to the owner when its service level is breached. For a shortage or
surplus or the V7 reorg stop, page immediately and escalate at five minutes per 1zzh V13.4 and
V7.1. S13 proves the agent and owner receipts and detects a silent host from outside AWS.

## 7. Monthly delta in US dollars

Budget the money disk using the rehearsal's measured sizes. Project peak used GiB as restored
journal tables and indexes plus measured growth through the planned service life (including stored
snapshots), plus identity and Kratos, `/var/lib/fbx`, temporary migration/restore space and the WAL
retained during the backup outage in the rehearsal. Use retained data and unreclaimed PostgreSQL
space in that forecast. `FBX_RETENTION_DAYS=2557` is an archive lock span, and snapshot pruning is
off (§5). At 1p §7's 70% disk alarm threshold, a formatted disk of 40 GiB would leave at most 28 GiB
for the projected peak. Size at least `ceil(peak GiB / 0.70)` using the usable filesystem size and
round the provisioned volume up for its overhead. Record `df`, PostgreSQL relation and WAL sizes,
and the measured growth and restore peaks before enablement. If the projection crosses the threshold,
the owner grows that EBS volume and its filesystem online, checks the plan for an in-place increase,
then verifies the mount, free space and backup health (runbook “Growing the exchange root disk”).
Prove the resize under load in rehearsal. Keep the WAL and retained data.

Use the checked-in estimates in 1p §18 and 1zp §§3.2–3.3. Existing compute is 730 h × $0.1008 =
$73.58 and existing disks are (20 + 300) × $0.08 = $25.60. Both deltas are $0. Additional gp3 is
40 × $0.08 = $3.20. For a pilot-shaped estimate use 35 × 0.15 GB compressed WAL plus 5 × 0.5 GB
fulls = 7.75 GB × $0.023 = $0.18 for S3 backup storage. The pilot's example 9 GB of incremental
EBS snapshot blocks × $0.05 = $0.45. That gives **$3.83/month** for the listed steady-state items.
Differentials, locked versions, archive copies and requests, the regional node snapshot copy and
its transfer, RTC, NAT bytes, alarms and logs add usage charges. Measure each from the rehearsal
and reconcile with the bill before
enablement. The first backup and long-term journal growth have no measured size in this tree.

## 8. Build and proof

Write the failing checks in their own commits first, then code. Use wrong builds for Class A,
adversarial review, production-shaped rehearsal, and owner approval for destructive action or real
funds. The file references below name existing seams and proposed new files.

| Slice | Class and dependencies | Files | Proof |
| --- | --- | --- | --- |
| S4a Private node target and resources | A. Money v0 rules, before S4b/S4d enablement. | `deploy/pilot/terraform/{node,network,outputs}.tf`, `tests/node.tftest.hcl`, new `deploy/aws/terraform/money/` using `terraform/pilot/{main,recovery}.tf` and `terraform/production/` as patterns. `deploy/pilot/ansible/node.yml` and `check/iam_param_reads.py`. | `check/pilot_node.sh` and money Terraform mock tests see zero ingress and no public IP, reject a replaced node or wrong volume, prove only the exact instance/document/own-session access, no cross-bucket rights and no SSM parameter reads. The role rehearsal opens a fresh SSH session and denies out-of-scope requests. The disk grows in place during replay with archiving intact. |
| S4b Stack, identity and settings | A. S4a, V18/S1b and S2 for launch. S3 and the custody slices for enabling their services. | `deploy/compose{,.identity,.backup}.yaml` as bases, new `deploy/aws/compose.money.yaml`, `deploy/aws/money-settings.json`, `deploy/aws/fbx-money.service`, `deploy/aws/ansible/money.yml`, Caddy and Kratos templates patterned on `deploy/aws/{Caddyfile.pilot.j2,kratos.pilot.yml.j2}`. Tests modeled on `check/pilot_compose.py` and `check/pilot_launch_terms_start.py`. | A second enrollment or registration, orphaned invite or key, active legacy service, legacy wallet or readable key backup, missing mount, mixed rails, wrong backup position and a closed launch are refused. The approved empty start, restart and replay preserve one account, one launch, one volume and private listeners under node and backup load. |
| S4c B1 backup and restore entry | A. S4a–b. | `deploy/compose.backup.yaml`, `deploy/database-backup.sh`, backup/check/seal units under `deploy/aws/`, money recovery Terraform using `deploy/aws/terraform/pilot/recovery.tf`, `deploy/recovery/{restore-database,recover}.sh`, `docs/pilot-runbook.md`; use `check/recovery/rehearsal_selftest.py` and `check/recovery_scripts_selftest.py`. | Failed post-backup check and daily verify surface separately. Stale or broken WAL stops deployment. A blank-volume restore keeps one cluster cut, refuses a foreign repo or volume, catches up to the verified head and remains paused with the closed-volume and backup guards intact. S14 proves the regional node copy, history-gap refusal, full chain audit, device recovery and both elapsed times in §4. |
| S4d Promote and record the second target | A. S4a–c to enable. Offline classifier and promotion tests can land first. | `.github/workflows/deploy-pilot.yml`, `deploy/aws/auto-deploy.sh`, `deploy/aws/pilot-rollout.sh`, `deploy/aws/rollout/{input,auto_input,compare,pilot_release,release}.py`, `check/ci_jobs.py`, `check/auto_deploy_selftest.py`, `check/auto_input_selftest.py`, `check/pilot_rollout_selftest.py`, `docs/pilot-runbook.md`. | `python3 -I check/auto_deploy_selftest.py` runs the real driver in its temporary git/API rig with host calls recorded. The exact stack receipt produces one money success, including catch-up on a fresh runner after pilot skips. Wrong SHA/digest, page success, W8R/U7 exit 45 with outer success, wait, failure, missing/expired receipt, breach, cancellation or unknown state makes zero money mutations. A money failure holds the next pilot run and a pilot failure holds money. Check job permissions, retries and exact target/SHA dispatch. `python3 -I check/auto_input_selftest.py` produces and validates closed money input for bootstrap and upgrade, and refuses every hard class even with exact acceptance. Cover qualified stops, rendered forbidden settings and the existing pilot cases. |
| Handoff to S13 and S14 | B for S13 per plan §4, A for S14. S4a–d plus V13 and V14 prerequisites. | `deploy/pilot/terraform/alarms.tf`, existing backup metrics under `deploy/aws/`, `docs/pilot-runbook.md`, 1zzh §5 gate table. | Agent then owner receipts on a planted difference and heartbeat loss. The V14 rehearsal recovers and fences every exposure and signs on the recovery device. Keep the zero-funded 24-hour reconciliation and owner go as gate 13. |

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
Make the money systemd unit the entry point for boot, restart and rollout; backup, launch and
recovery one-shots use the same mount guard with their own permitted launch state. Order the unit
after and bind it to the dedicated mount and Docker with `BindsTo=` and `After=`. At each start,
use the rendered bind sources, `findmnt` and `lsblk` to verify the exact EBS volume and filesystem
identity, read-write mount and paths on that filesystem. Check the pinned launch hash, pending or
recovery markers and current closure authority (§4) before starting any data service. Only the
owner-authorized bootstrap can initialize empty storage. Only the fenced recovery path may bring
up a marked restore, with the rails paused (§4). A late volume leaves the unit stopped until a
guarded start.

Set `restart: "no"` on every money container, including the inherited PostgreSQL,
exchange, front and namespace holder. Check actual containers as well as rendered Compose.
Disable old container restart policies before the first data-bearing start and before reusing
existing containers. Keep Docker live restore disabled on the node. Supervise restart in
systemd and route it through the guards. Use long bind syntax
with `create_host_path: false` for both data paths. The deploy account has no direct Docker start,
restart or run permission. (`deploy/compose.yaml:19-29,146-191`, `deploy/aws/compose.cert.yaml:15-28`.)
[Docker restart policies](https://docs.docker.com/engine/containers/start-containers-automatically),
[Compose bind options](https://docs.docker.com/reference/compose-file/services/#volumes),
[systemd unit dependencies](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html).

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

Before either job can write to its host, read the newest deployment and its latest status in
**both** `pilot` and `money` under the workflow lock. Repeat the check just before recording the
next deployment and taking the host write path. An unreadable answer, unknown status, missing
status, queued, pending, in progress, failure or error stops both jobs. A recorded page
decline that proves it made no host change can resolve as inactive. An empty history is allowed
only before bootstrap. Money stays disabled until its bootstrap preflight passes. Preserve the
shared issue gate. For an unresolved deployment, open or reuse the host-unknown halt keyed by target,
deployment ID and rollout ID. Resolving it requires the owner to check the actual host state, record
the deployment's real end and verified live release, and close that exact halt. The affected
target's next preflight checks its live facts against that resolution. An issue close alone or
`accept` cannot resolve an interrupted write. Confirm each target's deployment has a recorded
`in_progress` status before its first host write, so a dead runner leaves the shared stop in place.
(`deploy/aws/auto-deploy.sh:60-128,357-379`, runbook “Automatic deploys”.)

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
   If Money still needs `C` and that receipt is missing or expired, run the full pilot stack path
   for `C` before the no-op exit. When the pilot already runs the stack at `C`, confirm the live
   digests, settings and journal continuity against that recorded release, then allow `from=C`
   only in this proof path. Use a new rollout and deployment ID, run the same classifier, CI,
   snapshot and idle gates, and run the full stack rollout including W8, U7 and F1–F3. W1
   verifies and reuses any immutable ECR images already published for `C`. When only the page
   runs at `C`, classify from the live stack base with page state included, force the
   full path, and remove the page override through the existing rollout checks. Publish the new
   receipt only after those checks pass. A valid receipt avoids another pilot write. Ambiguous
   evidence holds promotion. (`deploy/aws/auto-deploy.sh:60-147,269-322,346-438`,
   `rollout/auto_input.py:609-624`, `pilot-rollout.sh:122-135,1277-1334`,
   `rollout/pilot_release.py:41-58`, runbook “Automatic deploys”.)
2. Recheck that `C` is still main's head and the pilot receipt is for its current successful stack.
   Read money's last successful stack and compare its SHA, launch hash and live digests with host
   facts. A money success for `C` is a no-op. Otherwise classify the entire change from money's
   current SHA to `C` with the money settings and require same-SHA CI. Upgrade evidence must
   cover the actual Money base. Extend `upgrade-snapshots.yml` with a Money dispatch that pins the
   target, from-SHA and `C`. Keep scheduled and existing pilot dispatches in their pilot queue.
   Use a separate Money concurrency group so a scheduled pilot run cannot replace a queued Money
   run. The pilot job dispatches the missing Money rehearsal once for that tuple after it has
   the pilot receipt. The snapshot job checks out `C` and validates the base against Money's last
   successful stack. For Money, run `check/upgrade_rehearsal.py` with a populated format-2 fixture
   made through V18 from synthetic inputs, with nonempty Money launch terms, the three mainnet
   rails, two test operator public keys, one enrolled account and journal activity. The fixture
   carries live custody state across the snapshot boundary: at least one authorized-not-yet-prepared
   attempt and one prepared attempt per chain, a reserved Bitcoin outpoint and a reserved Ethereum
   nonce. The base release writes a snapshot and a nonempty tail. The candidate starts from that
   snapshot and replays the tail, and independently replays from genesis. Compare the launch hash,
   decoded terms, those custody fences and resulting journal head and state with the base in both
   paths. Use isolated storage with no live chain, hardware signer, broadcast or funds. The
   current certification setup clears `FBX_LAUNCH_TERMS` (`check/upgrade_rehearsal.py:1397-1403`).
   Keep it for the pilot lane.
   Bind the completed Money job evidence to the target, both SHAs, snapshot input digests,
   consumed fixture digest, launch hash, snapshot actually loaded and both replay outcomes.
   Require those results for the pinned Money fixture even when the exact tuple has a green run.
   Key queued-run lookup and deduplication by target and tuple. Preserve pilot's snapshot rules and
   exclude Money runs from pilot evidence. A failed or cancelled matching run holds. Recheck
   the tuple and live base before any Money write. Refuse unknown state, wrong target, changed
   main or a non-ancestor base. For the first start, use the same pilot receipt and a bootstrap
   proof from empty storage. The owner declaration binds the node, dedicated volume, exact SHA
   and reviewed V18 inputs. (`.github/workflows/upgrade-snapshots.yml:39-57`,
   `check/ci_release_evidence.py:335-399`.)
3. Record `in_progress` in `money` as above, linking the pilot deployment ID, `C`, from-SHA and
   rollout ID. Take the money host lock. Hold new custody work and verify the
   archive covers the exposed addresses and all authorized or prepared attempts. If a signing or
   broadcast step is unresolved, wait for custody to account for it before restart. Reuse W1's
   exact exchange, front and PostgreSQL digests and the release-pinned Kratos image. Pull by digest
   and confirm the running images. The verifier and custody slices supply their separately pinned
   components. Reuse rollout fact collection, backup, migration checks, readiness and snapshot
   follow-up, with money-specific route and identity proofs. Keep the journal, volume, generation, launch hash, identity and oldest held
   backup across restart. Use loopback read-only probes and the owner's established identity in
   rehearsal, with no temporary user or invite. Record `success` only when continuity, readiness,
   backup freshness and post-restart archive proofs pass. Record a failure and a `deploy-halt` on
   any failed step, breach, interrupted write or log loss when the runner can report it. A fresh
   runner enforces the shared stop from deployment state even if cancellation prevented issue
   creation. Keep the logs private and publish only fixed proof lines and IDs.
   (`auto-deploy.sh:116-128,427-438`.)

| Stop class | Disposition on money |
| --- | --- |
| `record-format`, `launch-terms`, `wipe`, `sign-up` (including qualified names), any `unclassifiable*` | Never accepted via `accept`. Carry forward `rollout/auto_input.py:53-65,624-634`. The approved V18 bootstrap is a ceremony. A running money journal cannot change its terms, format or snapshot format switches through this pipeline. |
| `faucet`, `invite`, `bot`, `server-side-key` (including qualified names) | Never accepted. Inspect committed templates, inputs and rendered settings, files, mounts, units and container environment before mutation and check live state again after restart. Refuse any faucet, certification liquidity/key command, invite file or setting, quoting bot process or credential, or server-side spending, seed, signer or operator key configuration. Internal TLS and storage credentials are separately allowlisted and are never wallet or operator keys. (1zzh V2, V9, V18.) |
| Any non-plan halt, wrong or unknown target, missing evidence or policy drift | Cannot be accepted. Add optional `workflow_dispatch` string inputs `accept_money` (exact comma-separated stop names) and `money_sha` (full SHA `C`). Require both, on main, with pilot `accept` empty. While that money plan halt is open, the pilot job can only return an existing eligible receipt for `C`. Money reclassifies and passes that one target/SHA halt if no other halt is open. If that receipt is gone, the owner can close the stale plan halt to let pilot re-prove `C`; Money still reclassifies and any stop needs fresh acceptance. A pilot `accept` cannot waive money's preflight. (`.github/workflows/deploy-pilot.yml:10-18`, `auto-deploy.sh:83-128,419-438`.) |

Every deploy rolls forward. A pilot wipe still requires the owner. Money has no wipe or rollback
step. Neither target automatically opens sign-up. Keep every `/var/backups/fbx-*` directory.
No release image builds or carries `fbx-recover-at` (`Dockerfile:8-17`, 1zzh V14.6). At V17 close,
the owner acquires the closure fence first, pauses every rail, stops the writer and confirms it is
stopped when the writer host is reachable; after a regional loss the loss does not prove the writer
stopped, so §4's order applies (stop the instance through the cloud provider's API where it
answers, then sweep the house addresses with the recovery device until the sweep is final), then
publishes the irreversible closure record outside the primary region and releases nothing until
publication is confirmed (§4). Then mount the preserved money volume read-only, and have deploy
refuse that launch hash thereafter. (1zzh V17.3–5.)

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

Provision scoped permissions for ECR pulls, the archive writer and the database backup. Keep
the node's explicit deny on parameter reads (`deploy/pilot/terraform/node.tf:65-85`). Use IMDSv2
with the IPv6 endpoint disabled. Install the host's default metadata deny before enabling hop
limit 2, following 1zze §6a. Allow the service identities that need it, including SSM Agent and
the ECR pull path. Give the verifier a scoped identity to read its S3 inputs and deny it direct IMDS.

Keep the front and exchange's shared namespace for the exchange's loopback API
(`deploy/aws/compose.cert.yaml:31,45`, `crates/fbx-api/src/main.rs:1829-1849`). A bridge allow
rule admits both, so add a default-deny IMDS OUTPUT policy **inside** that namespace. Use
`iptables -m owner --uid-owner` to allow only the fixed exchange UID. Pin Caddy's distinct
unprivileged UID, separate PID namespace, dropped capabilities and no-new-privileges setting.
Give Caddy no credential files, credential endpoint, Docker socket or metadata proxy. Apply the
same deny-by-default rule in the PostgreSQL and install namespaces, with only the required
pgBackRest and install identities allowed. Use inert namespace holders as in the cert overlay
so the rules are present before any of these processes start. One-shot backup helpers use the
same guarded paths. Reload and verify the policy before starting services after a namespace
replacement or restart. Missing rules or identity drift holds start. (`deploy/front/Dockerfile:11-16`, 1zze §6a.)
[Debian iptables owner match](https://manpages.debian.org/trixie/iptables/iptables-extensions.8.en.html).

After cold boot and Docker restart, probe from inside each service as its effective UID.
The exchange and install reach the archive and PostgreSQL completes WAL archive and backup.
Caddy, the namespace holders, Kratos, custody and an unrelated container cannot fetch a token
or credentials on any attached network. The verifier is denied IMDS, reads the replica using its
scoped credentials and is denied writes. Prove front HTTPS still works. Report probe outcomes
without credential contents.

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
money archive pair versioned and locked for seven years, replicated cross-region with RTC. The
replica has a v0 consumer and is not an idle copy: the verifier reads it with its own read-only
identity (§1, V2.12), a mainnet start requires `FBX_BACKUP_POSITION=verifier` (1o §1;
`crates/fbx-api/src/http.rs:1794-1808`), and the start checks two distinct locked replicated
buckets (`crates/fbx-api/src/main.rs:1765-1818`). Seal the money storage and identity secrets and
repository cipher pass to the owner's offline `age` recipients in the backup region and prove
unseal after a backup. Device seed and passphrase recovery remains offline under V9.7.
(`deploy/compose.backup.yaml:1-36`, `deploy/aws/ansible/pilot.yml:106-150`,
`deploy/aws/terraform/pilot/recovery.tf:1-121`, 1zp §§3.2, 3.4.)

V17.4 has no permanent closed state in the journal (`001zzh-money-v0.md:514-518`). Before enabling
a launch, register its hash in an owner-controlled closure authority in the backup region, separate
from the database, journal archive and their restore views. Use versioned, locked S3 records and
the archive's conditional-create pattern (`specs/001zp-attempt11.md:3-8`). Give the host guard read
access only to its launch records and separately scope its fence operations. After the V17 final
reconciliation, the owner publishes closure in this exact order when the writer host is
reachable: the owner acquires the per-launch fence first, then pauses every rail, then stops the
writer and confirms it is stopped, then publishes the irreversible closure record directly there,
with the launch hash, the journal position and both operators' signed reconciliation digest, and
releases nothing until publication is confirmed. When the primary region and its writer host are
lost, the loss does not prove the writer stopped. The owner acquires the per-launch fence first
(it serializes closure with guarded starts, but does not stop a running writer) and follows the
regional-loss closing below: stop the instance through the cloud provider's API and wait for the
stopped state where the API answers, or go on if it does not answer because the next step does not
depend on it; sweep the house addresses with the recovery device as the fence on the chains; and
publish that closure record only after the sweep is final on each chain at V6.1's finality depths,
with the launch hash, the journal position at the last verified backup cut and both operators'
signed reconciliation digest, releasing nothing until publication is confirmed. A guarded start or
restart attempted between the fence and publication is refused (§8) in either case. Prevent
deletion, expiry or replacement of that record. Read it back before calling the launch closed or
moving leftovers. Keep the runbook inventory and read-only disk as evidence.

Before any start or deploy, before recovery marks or restores storage, and again before R9 and each
two-key rail resume, require a direct current read for that exact launch. Require its open
registration and authoritative absence of closure. A cached or restored inventory, a historical
version or a replica cannot prove that absence. A closure record, a missing registration, an
unavailable authority or an ambiguous answer holds the launch stopped. Use a per-launch fence at
that authority to serialize closure with guarded starts, recovery activation and rail resumes.
Hold it across the current read and the action it permits. An interrupted operation holds until the
owner reconciles it there. Recovery approvals cannot carry an earlier open result past that check.

Rehearse V14 and plan gate 12 on a fresh private money-shaped host and blank volume with the exact
release and real restore path, disabled broadcast and no funds. Fence old credentials and leases.
Keep the old volume as evidence. Under the mount and rollout lock, verify the actual mounted EBS
volume and filesystem against the recovery declaration in §1. Inspect the canonical sources of
the rendered PostgreSQL and exchange-data binds. Require both directories to exist on that mount
and be empty, including hidden entries, and the project to be stopped. Refuse symlinks, nested
mounts and root-filesystem fallback. Verify the pinned repository and stanza. Do these checks
before any container writes the recovery marker. Use the pinned secrets, mark exchange-data,
then restore the cluster. For Money, `deploy/recovery/recover.py` and `restore-database.sh` use
the same guard. R4 records the pinned EBS volume ID, filesystem UUID and both canonical bind
paths and directory identities, verified before and after restore. Every later R4–R8 invocation,
including retry and a run with completed steps, checks the recorded identity under the guard before
any start or write. Check it again before the R9 start and the two-key resume. A changed or missing
identity stops recovery. A partial R4 leaves its files and marker in place and cannot retry on
populated paths. Keep the pilot named-volume checks in `deploy/recovery/restore-database.sh:9-15` and
`deploy/recovery/recover.py:237-255`.

For a healthy repository use newest continuous WAL. Plant delete markers over required backup
and WAL keys in the rehearsal repository. Show that current-view `newest` cannot supply the required cut.
From independently retained backup evidence and repository version timestamps, pin a trusted UTC
repository time after the required backup and WAL were present and before the planted markers.
With an owner recovery identity that can list and read versions, restore with
`--repo=1 --repo-target-time=<trusted UTC time>` and a separately pinned PostgreSQL recovery
target within that view. Verify the expected backup and WAL continuity. A missing trusted cut
holds recovery. Record the database cut and any loss at that cut. Catch up from verified records
and audit from genesis with all rails paused.
(`deploy/recovery/restore-database.sh:16-23`, 1zp §§3.4, 3.12.)

Keep an encrypted node-volume snapshot in the backup region, copied on 1p §7's weekly node
snapshot cadence from the clean, fenced volume in §1. Verify each replacement copy can supply
blocks from the recorded wallet birth height (test
`a_replacement_node_copy_serves_blocks_from_the_wallet_birth_height`) and keep the last proved
copy until its replacement passes. (1p §§7–8, `001p-pilot-host-and-operations.md:190-194,206-212`.)

**Regional loss (v0).** Money v0 does not resume the exchange after the loss of the primary
region, and there is no archive cutover to the replica. The stack stays stopped. The launch is
closed by the owner's closing procedure of `specs/001zzh-money-v0.md` (V17.1–V17.5; V17.4 closed
for good; V19.4 for live attempts and finalized chain evidence; V21.3 and V9 for the recovery
device): the owner never assumes the writer stopped. The per-launch fence at the closure authority
serializes closure with guarded starts, but it does not stop a running writer (§4). Step one of
the regional-loss closing is to stop the instance through the cloud provider's API and wait for
the stopped state where the API answers; if it does not answer, the owner goes on, because step
two does not depend on it. Step two is the fence, which is on the chains, not in the stack: the
owner's closing sweep with the recovery device (V17.5, V21.3, V9) spends every house output on
Bitcoin and uses the house account's next nonce and whole balance on Ethereum. By 1zzh's planning
rule (every new payment spends every house output unspent at its finalized cut, and an Ethereum
new payment uses the house account's nonce at that cut, never a pending or locally counted nonce;
V14.7 in branch `q/s1r7`), any payment a still-running writer signs conflicts with the sweep, so
at most one is mined. Closure is declared only after the sweep is final on each chain at V6.1's
finality depths (six Bitcoin confirmations on the node with an agreeing explorer; the finalized
cut on both Ethereum providers); then the owner publishes the closure record as §4 states, with
the launch hash, the journal position at the last verified backup cut and both operators' signed
reconciliation digest, and releases nothing until publication is confirmed. Anything a
still-running writer got mined before the sweep is then visible on chain: settlement uses
finalized chain evidence for the house addresses from the last verified backup cut to the sweep,
not the stale journal alone (V13, V14.4, V19.4). A payment mined from the stale writer before the
sweep is a real withdrawal to the owner's own allow-listed address (v0 has one owner and every
withdrawal pays an address he enrolled as his own; V1.7, V17, V11.1, V15), so it changes the
accounting, not the safety. Balances are settled from the last verified backup cut plus finalized
chain evidence (V13, V14.4, V19.4): for Bitcoin the node is the backup-region node snapshot
(restored to a separate node volume and caught up from peers while keeping every block since the
recorded wallet birth height, with the watch-only wallet rebuilt from public descriptors), agreed
with the independent Bitcoin explorer at finality; for Ethereum both independent providers at the
finalized cut (V6.1, V17.2–3; 1p §§7–8). A copy that cannot supply blocks from the recorded birth
height does not settle the cut. Signing keys live only with the owner: both seeds are in one
passphrase wallet on the hardware device, the passphrase is typed on the device, the laptop
client carries plans to it and keeps a returned signature only in memory, and no server holds a
spending key or seed (V9.1–V9.5, V1.5). The closing step rotates no key and leaves the house
addresses empty, so a stale writer has nothing to spend. A deposit arriving at a house address
after closure is named gap `post-closure-house-deposit`; the owner sweeps it again as V17.5 leaves
leftovers to him. The loss window of the journal is the one 1zzh states at V17.3 and V17.5:
transfers after the final verified cut are not credited and are leftovers for the owner. This is
acceptable for v0 because the journal has one owner, his own money, and the caps and stop of 1zzh
V15–V16. Record this as named gap `regional-loss-no-resume`, to close before any second depositor.
Same-region restore (host or disk loss with the primary archive reachable) stays as specified.

For a same-region restore `deploy/recovery/recover.py` R6's archive semantics fit as they stand:
it rechecks the volume, accepts only level or behind (exit 4, database ahead of the archive,
stops), catches up from the reachable primary archive and requires level
(`deploy/recovery/recover.py:283-298`); recover.py stops at R8 and hands off to R9 at lines
428-429. Not so R9: its runbook step names `fbx-pilot` and `fbx-custody`
(`docs/pilot-runbook.md:1853-1857,1897`), not `fbx-money` and money's custody service, and
recover.py has no closure-authority read before R9 as §4 requires; record that as named gap
`same-region-recovery-money-steps`, closed in S4c's money guard and runbook work. R9's outcome
stays the fresh archive-acknowledged pauses and readiness with the primary archive reachable
(`docs/pilot-runbook.md:1851-1891`).

For a same-region restore, audit the rebuilt watch-only ranges and Ethereum indices 0 and 1, and
reconcile at one journal position and finalized cut per V13. Account for every exposed address,
authorization and signed transaction, including V19's outpoints and nonce fences. Restart the
laptop under V14.2 and prove it holds no signature. Recover or fence every unresolved attempt
before two-key resume, prove the recovery device can sign from seed and passphrase, and record
the restored heads, archive lag and elapsed time. (1zzh V14 and its gate table, 1zp §§3.5,
3.8–9, 14.)

**Objectives for the rehearsal.** With healthy WAL and archive, budget about 60 seconds of
identity/session RPO and zero acknowledged journal records lost for host or disk loss after archive
catch-up. A money authorization, exposed address or broadcast must already be inside that
verified run (1m:413-416, 1zzh V14 and V19). Measure 60 minutes from host loss to restored,
bounded-checked service with rails paused (1zp §3.9). Record money RTO separately through full
audit, chain reconciliation, fences and two-key resume. It has no proven upper bound. Missing WAL,
lost Bitcoin history or missing chain evidence keeps the rails paused. Report the measured cut
and elapsed time at gate 12.

## 5. Settings that differ

Pilot means its automatic certification path. Sources are `deploy/aws/pilot-settings.json`,
`deploy/aws/ansible/pilot-phase.yml:34-94`, `deploy/aws/fbx-pilot.service`, the pilot Compose
overlays and `deploy/aws/kratos.pilot.yml.j2`. Preserve the existing order limits, seal and clock
bounds, `FBX_ACCOUNT_OPEN_MAX=20`, `FBX_COMPRESSED_SNAPSHOTS=true` and pruning off. The account
open-order limit is separate from the single enrolled account in V1.

| Setting | Pilot | Money | Why |
| --- | --- | --- | --- |
| Target, paths and mounts | `pilot`, `fbx`, `/opt/fbx`, project volumes on pilot root | `money`, `fbx-money`, separate config/secrets/unit and dedicated EBS binds for PostgreSQL and `/var/lib/fbx`. Set `restart: "no"` | Keep state and markers isolated and guard every start (§1). |
| Instance credentials | Pilot host role, IMDSv2 hop limit 2 | Scoped Money permissions, hop limit 2 with host and per-namespace default denies and fixed service UIDs (§3) | Shared loopback stays usable while Caddy cannot obtain the role. |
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
funds. Run the offline checks with the pinned CI tools. Missing PyYAML for the deploy driver or
Terraform, Ansible or ShellCheck for the node suite is a failed gate. The file references below
name existing seams and proposed new files.

| Slice | Class and dependencies | Files | Proof |
| --- | --- | --- | --- |
| S4a Private node target and resources | A. Money v0 rules, before S4b/S4d enablement. | `deploy/pilot/terraform/{node,network,outputs}.tf`, `tests/node.tftest.hcl`, new `deploy/aws/terraform/money/` using `terraform/pilot/{main,recovery}.tf` and `terraform/production/` as patterns. `deploy/pilot/ansible/node.yml` and `check/iam_param_reads.py`. | `check/pilot_node.sh` and money Terraform mock tests see zero ingress and no public IP, reject a replaced node or wrong volume, prove only the exact instance/document/own-session access, no cross-bucket rights and no SSM parameter reads. The live role rehearsal opens SSH with the pinned instance and document, opens and terminates its own session, and refuses another instance, document or caller's session, Run Command and direct SSH ingress. The owner opens exactly the approved port forwards. An unapproved port, remote host and default shell are refused. The disk grows in place during replay with archiving intact. |
| S4b Stack, identity and settings | A. S4a, V18/S1b and S2 for launch. S3 and the custody slices for enabling their services. | `deploy/compose{,.identity,.backup}.yaml` as bases, new `deploy/aws/compose.money.yaml`, `deploy/aws/money-settings.json`, `deploy/aws/fbx-money.service`, `deploy/aws/money-guard.sh`, `deploy/aws/money-imds-guard.sh`, `deploy/aws/ansible/money.yml`, Caddy and Kratos templates patterned on `deploy/aws/{Caddyfile.pilot.j2,kratos.pilot.yml.j2}`. Tests modeled on `check/pilot_compose.py` and `check/pilot_launch_terms_start.py`. | A second enrollment or registration, orphaned invite or key, active legacy service, legacy wallet or readable key backup, wrong mount, mixed rails, wrong backup position and a closed launch are refused. `a_cold_boot_without_the_money_disk_writes_nothing` cuts power on the rehearsal host with live containers, withholds EBS and starts Docker before the stack unit. Inspect the retained containers and unmounted root paths. No Money container ran and no bind directories, PostgreSQL data or recovery markers appeared on root. A wrong disk and a late disk stay stopped until a guarded start on the pinned volume; restarting Docker with a pending marker or closed launch also stays stopped. `the_front_cannot_get_the_host_role_after_reboot` runs §3's per-service probes after reboot and Docker restart. Plant the old bridge-only exception to turn the front refusal red. The approved empty start, restart and replay preserve one account, one launch, one volume and private listeners under simultaneous node and backup load. |
| S4c B1 backup and restore entry | A. S4a–b. | `deploy/compose.backup.yaml`, `deploy/database-backup.sh`, backup/check/seal units and `money-guard.sh` under `deploy/aws/`, money recovery and closure Terraform using `deploy/aws/terraform/pilot/recovery.tf`, `deploy/recovery/{restore-database.sh,recover.sh,recover.py}`, `docs/pilot-runbook.md`; use `check/recovery/{restore_database_selftest.sh,rehearsal_selftest.py}` and `check/recovery_scripts_selftest.py`. | Failed post-backup check and daily verify surface separately. Stale or broken WAL stops deployment. `a_stopped_populated_bind_is_refused_before_marking` plants data in each bind in turn with no named Docker volume and checks zero markers and writes. The blank volume restores all databases at one cut and passes the retry proof below. `trusted_repository_time_recovers_backup_and_wal_hidden_by_delete_markers` proves the older view on real S3 and refuses an untrusted time. `a_replacement_node_copy_serves_blocks_from_the_wallet_birth_height` proves each replacement copy of the backup-region node snapshot serves blocks from the recorded wallet birth height. S14 loses the primary region and proves the stack stays stopped: the owner closes under 1zzh V17.1–V17.5 as §4 states after a regional loss — he acquires the per-launch fence, stops the instance through the cloud provider's API and waits for the stopped state where the API answers (going on if it does not answer), sweeps the house addresses with the recovery device under V17.5, V21.3 and V9 (every house output on Bitcoin; the house account's next nonce and whole balance on Ethereum), and declares closure only after the sweep is final on each chain at V6.1's depths; a still-running writer's payment conflicts with the sweep (V14.7 in branch `q/s1r7`), so at most one is mined. Balances settle from the last verified backup cut plus finalized chain evidence for the house addresses to the sweep, from the backup-region node snapshot and the independent sources; a payment the stale writer mined before the sweep is counted as a withdrawal to the owner's own allow-listed address. There is no archive cutover. `a_writer_left_running_in_a_partition_cannot_spend_after_the_sweep_is_final` proves a stale writer left running in a partition cannot spend after the sweep is final on regtest and a local Ethereum chain, and `the_settlement_counts_a_payment_the_stale_writer_mined_before_the_sweep` proves the settlement counts a payment the stale writer mined before the sweep. A guarded restart between the fence and publication is refused. On a separate open launch with the primary archive reachable, S14 proves the same-region restore, finalized reconciliation, attempt fencing, two-key resume, device recovery, and the named gap's money steps and closure-authority read. |
| S4d Promote and record the second target | A. S4a–c to enable. Offline classifier and promotion tests can land first. | `.github/workflows/{deploy-pilot,upgrade-snapshots}.yml`, `deploy/aws/auto-deploy.sh`, `deploy/aws/pilot-rollout.sh`, `deploy/aws/rollout/{input,auto_input,compare,pilot_release,release}.py`, `check/ci_jobs.py`, `check/ci_release_evidence{.py,_selftest.py}`, `check/upgrade_rehearsal{.py,_selftest.py}`, `check/{auto_deploy,auto_input,pilot_rollout}_selftest.py`, `docs/pilot-runbook.md`. | Run the driver, classifier and Money replay checks below. The existing pilot cases still pass. |
| Handoff to S13 and S14 | B for S13 per plan §4, A for S14. S4a–d plus V13 and V14 prerequisites. | `deploy/pilot/terraform/alarms.tf`, existing backup metrics under `deploy/aws/`, `docs/pilot-runbook.md`, 1zzh §5 gate table. | Agent then owner receipts on a planted difference and heartbeat loss. The V14 rehearsal recovers and fences every exposure and signs on the recovery device. Keep the zero-funded 24-hour reconciliation and owner go as gate 13. |

For S4c and S14, add these cases before building the guards.

- `a_pre_close_backup_cannot_reopen_a_closed_launch`: take a valid backup while Money is open,
  close it, then cut off the primary region before the recovery host gets the local closure
  inventory. Give the fresh runner the pre-close backup and a stale open record. The current
  closure record stops R4 before the marker or database writes. Repeat with the authority
  unreachable and with a close between restore and the two-key resume. The latter refuses
  resume even with valid approvals and clean replay and chain checks. A separate open launch
  with a current record completes the same-region restore and the full V14 proof.
- `a_guarded_restart_between_the_fence_and_closure_publication_is_refused`: in the owner's
  closing order with the writer host reachable, acquire the fence, pause every rail, then attempt
  a guarded start or restart of the writer before the writer stop is confirmed and before closure
  is published. Repeat after a regional loss (acquire the fence; stop the instance through the
  cloud provider's API and wait for the stopped state where the API answers, or go on if it does
  not answer; sweep the house addresses with the recovery device and wait for the sweep final on
  each chain; then publish closure) and attempt a guarded start between the fence and publication.
  It is refused and writes nothing. Confirm that nothing is released until the closure record is
  read back, and a guarded restart after publication is refused too. An interrupted publication
  releases nothing and holds until the owner reconciles it.
- `a_writer_left_running_in_a_partition_cannot_spend_after_the_sweep_is_final`: on regtest and a
  local Ethereum chain, leave the writer running in a partition while the owner closes by the
  regional-loss order. The owner's closing sweep with the recovery device spends every house
  output on Bitcoin and uses the house account's next nonce and whole balance on Ethereum; wait
  for the sweep to final on each chain at V6.1's depths. Start a payment from the stale writer
  after the sweep; it is refused or conflicts with the sweep, so at most one is mined. A closure
  declared before the sweep is final fails.
- `the_settlement_counts_a_payment_the_stale_writer_mined_before_the_sweep`: the stale writer
  gets a payment mined before the sweep; the settlement from the last verified backup cut plus
  finalized chain evidence for the house addresses from that cut to the sweep counts it as a
  withdrawal to the owner's own allow-listed address and changes the accounting, not the safety.
  The stale journal alone does not settle the cut.
- `a_replacement_node_copy_serves_blocks_from_the_wallet_birth_height`: restore each replacement
  copy of the backup-region node snapshot and prove it supplies blocks from the recorded wallet
  birth height; a copy pruned above the birth height fails and does not replace the last proved
  copy.
- `bind_restore_completes_r4_through_r8_and_retries_on_the_same_disk`: run `recover.sh` with both
  binds and no named Docker volume. Complete R4, interrupt a later step, then retry in a fresh
  process on the same disk and reach R8. Swap the disk or remap either bind before retry and
  prove refusal before the next data service starts or writes. A partial R4 with populated
  paths still refuses a new restore. Run the pilot named-volume recovery as a control.

For S4d, `python3 -I check/auto_deploy_selftest.py` runs the real driver in its temporary git/API
rig with host writes recorded. Cover these cases.

- `cancellation_after_a_money_write_holds_the_fresh_runner`: have the host stand-in write
  a durable fixture change, then kill the real driver before final status or issue creation.
  Start with a fresh runner directory and the same API state showing Money `in_progress`.
  With a newer main head pending, neither target writes and the run records the exact
  unknown-state halt. Repeat for pilot. A mismatched or merely closed issue still holds.
  Owner reconciliation allows the next gated run.
- `a_missing_receipt_reproves_the_same_pilot_stack_sha`: fail receipt upload after pilot success.
  On retry, run the full same-SHA proof, publish a new receipt and promote exactly once. Repeat
  with an expired artifact, and with the same SHA initially deployed as page only. The page
  path never qualifies before the forced stack rollout succeeds.
- `a_lagging_money_base_needs_its_own_snapshot_proof`: give Money an older release with different
  snapshot inputs. Green pilot evidence yields zero Money writes. Dispatch and wait for the
  Money tuple, then promote once it passes. A stale, failed, cancelled or wrong-target run,
  or a Money base that moves while waiting, leaves the target closed.
- `money_snapshot_proof_requires_populated_mainnet_terms`: give the gate a green rehearsal
  with the exact Money tuple but certification or missing launch evidence. Both leave zero
  Money writes. Rehearse a populated V18 fixture through the actual base and candidate
  binaries. Plant a candidate that breaks Money launch-terms replay while the certification
  case stays green. The Money proof fails. The unplanted candidate preserves the fixture
  through replay and supplies the evidence the gate accepts.
- `money_replay_keeps_live_custody_fences_across_the_snapshot_boundary`: give the gate a populated
  Money fixture that carries live custody state across the snapshot boundary: at least one
  authorized-not-yet-prepared attempt and one prepared attempt per chain, a reserved Bitcoin
  outpoint and a reserved Ethereum nonce. The gate compares those fences before and after replay
  from the snapshot and from genesis. Plant a candidate that drops a reserved outpoint or nonce
  when decoding a snapshot; the gate fails and leaves zero Money writes. The unplanted candidate
  preserves every fence and supplies the evidence the gate accepts.
- Wrong SHA or digest, W8R or U7 exit 45 with outer success, wait, failure, breach or unknown state
  yields zero Money writes. Check job permissions and exact target/SHA acceptance.
  `python3 -I check/auto_input_selftest.py` validates closed Money inputs for bootstrap and
  upgrades and refuses every hard class with exact acceptance, including qualified stops and
  forbidden settings found only in rendered inputs.

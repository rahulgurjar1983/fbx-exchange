# Spec 1n: pilot records in AWS

Status: draft, 2026-11-13. Slice 6 of the real-money pilot plan, approved by Rahul.
It implements spec 1 Records 3 and 5 and the backup rule in custody spec 3.
Spec 1j is approved but not built and is not on the pilot path. This spec stands alone.
It changes no market rule.

## Why

The try host keeps its journal and MinIO archive on resettable instance storage.
The pilot needs a lasting archive in two regions and a trustworthy backup position for custody.
Primary acknowledgement still waits for the database and primary archive, not the backup.

## 1. Buckets and access

Terraform creates separate, private S3 buckets in the pilot's configured primary and backup regions.
The regions differ. Record their names and regions in deployment configuration and the runbook.
Enable versioning and Object Lock on both buckets. Block public access and require TLS.
Use S3 Standard so objects remain immediately readable throughout retention.
Set default retention to seven years in compliance mode on both buckets.
Each segment and snapshot has explicit compliance retention through at least seven years after its last record.
Replicas retain the source's retention and legal hold metadata.
A separate operator role applies and releases legal holds when required.
A hold remains until explicitly released, even after retention expires.
The writer and verifier cannot alter retention or legal holds, delete objects or versions, or change bucket policies.
The writer sets the explicit retention when it creates each object. It cannot shorten it later.

The instance role grants the writer only primary bucket listing, reads, and conditional object creation.
It also grants object retention and legal-hold reads and bucket Object Lock configuration reads.
At startup, check that the primary bucket has versioning and compliance-mode Object Lock with the required default retention.
Refuse pilot startup if the check fails or cannot be read.
Require `If-None-Match: *` for writes and deny deletes, including delete markers.
The existing `SegmentStore` supplies the SHA-256 checksum and create-only condition.
A repeated key succeeds only after its existing bytes and retention are verified.
The writer has no backup write permission.
A separate S3 replication role reads source versions, retention and holds, and writes replicas only to the backup.
A separate verifier role can list and read both buckets and their version, retention and replication metadata.
It has read-only journal access and no archive mutation rights.
Deployment roles, operator roles and replication roles are distinct from the host role.
Scope permissions to these buckets and required operations; use instance credentials, not long-lived keys.
Use S3-managed encryption for this slice, avoiding a separate KMS key recovery dependency.

## 2. Replication and verification

Configure live cross-region replication for segments and snapshots, with S3 Replication Time Control and metrics enabled.
Install the rule before pilot writes. RTC is an objective, not a guarantee of five-minute freshness.
S3 Batch Replication repairs failed copies and backfills existing objects after a replacement.
The operator records each repair or region replacement and checks its completion report.
A replacement uses an active-chain-only manifest, excluding recorded orphans.
Live replication covers new objects while the batch job copies existing ones.

Run the verifier as a separate process on a small instance in the backup region.
Its own instance IAM role supplies short-lived credentials for both buckets and its other AWS access.
Give it read-only journal access through a database replica or the exchange's authenticated read API.
The replica or API must expose the active chain and segment definitions consistently.
The verifier runs at least every 10 seconds.
It reads the active chain and defined segments from the journal in bounded pages and sequence order.
From the last durable verified checkpoint, it reads each corresponding replica in the backup region.
It compares replica bytes to the journal-defined segment and verifies every record's hash chain and position.
It checks the replica's version, compliance retention and legal hold against the source requirements.
Only a contiguous, matching active-chain run advances the position to its last record and hash.
Missing, pending or out-of-order replicas stop the run at the first gap.
A mismatch, unexpected version or delete marker is an integrity breach: stop advancement and page the operator.
A storage or journal error also stops advancement; never infer success from replication status alone.
Persist the checkpoint atomically before publishing it. Resume from it after restart.
Bind it to the backup bucket identity and active chain; never reuse it across bucket replacement or recovery.
Before advancing each checkpoint, check all versions of only the keys read since the last checkpoint in both buckets.
Page through results and match exact keys. Stop and page on an unexpected version or delete marker.
Configure daily S3 Inventory for all versions in each archive bucket, including Object Lock fields.
Deliver each report to a separate private, versioned, Object Lock reports bucket in the same region as its source.
Set default compliance retention on reports and grant S3 Inventory delivery and verifier read access.
The full audit reads each complete report in bounded pages and applies spec 1's missing-replica and orphan rules.
It checks for unexpected versions and delete markers and pages the operator on findings.
Reports are delayed and need not represent the same instant. Confirm suspected gaps against live state before paging.
Page on missing, stale, incomplete or unreadable reports. Record audit completion and its report times.
Journal each new verified checkpoint as spec 1 requires. Checkpoint records themselves await replication and verification.

## 3. Publication and custody

The exchange exposes `GET /v1/backup-position` in `fbx-api` over HTTPS.
The backup-region verifier also serves the persisted position over an authenticated private HTTPS endpoint.
Custody can reach that endpoint over a private cross-region connection, independent of the primary region.
On primary-region loss the verifier stays running, but cannot refresh its position without a consistent journal source.
If its journal source survives, it may verify only what that source proves.
Custody uses the backup endpoint when the primary endpoint is unavailable and still enforces freshness and chain checks.
A stale or unreachable position stops custody actions. Recovery fences the old chain and invalidates its position.
Custody resumes only after the new chain and backup have a fresh verified position.
It returns the backup bucket identity, active-chain generation, verified position, ending hash and verification time.
Return no position until the first run is verified. Use `Cache-Control: no-store`.
A successful verification refreshes the time even when no new segment exists.
Only the verifier may submit a checkpoint through an authenticated private interface.
The API validates its bucket and chain, and publishes the persisted checkpoint, not the primary archive head.
Updates cannot move backward on one active chain. Recovery installs a new chain and invalidates old publications.
The verifier's clock must be trusted; a future timestamp, clock fault or unavailable checkpoint is unusable.
The custody service reads the primary endpoint over the authenticated private connection in custody spec 3.
The public endpoint also lets clients reconcile replies as spec 1 requires.
Compare full generation and sequence against the active chain, not sequence alone.

At each action, custody requires a valid position verified no more than five minutes ago.
Missing, stale, future, unreachable, wrong-bucket or off-chain answers fail closed.
The exchange applies the same freshness check before displaying a deposit address.
A deposit address appears only after its `deposit_address` record is within that verified run.
Custody broadcasts an attempt only after its `withdrawal_prepared` record is within that run.
It advances a custody cursor only past dispositions within that run.
Recheck immediately before each action; a cached answer cannot outlive its verification time.
A fresh but lagging position permits only actions whose records are inside it.
Trading continues during a backup outage, subject to the primary records outage rule.

## 4. Alarms, recovery and deployment

Poll source replication status every 10 seconds. Page when an object remains pending over 60 seconds or fails.
Page on missing verifier heartbeats, integrity breaches and stale positions.
CloudWatch alarms page the operator for RTC replication latency and failed replication operations.
S3 failure and 15-minute threshold events also page, with missing alarm data treated as actionable.
The runbook identifies objects, retries failures with Batch Replication, and verifies the resulting run.
It covers backup loss, replacement and primary-region loss under spec 1 Records 3.
Recovery stops trading, restores only through the verified active-chain recovery point, and fences the old region.
It starts a new generation and establishes a new backup before custody actions resume.
Orphaned segments remain locked and are never replayed or included in replacement manifests.

Before funding, perform a restore drill using the backup bucket in its region.
Restore the newest eligible snapshot and replay verified segments through the recovery point into an isolated database.
Compare the restored position, hash and balances with the journal at that point.
Record the result, elapsed time, operator and evidence; resolve discrepancies and repeat before funding.
The drill must not write to pilot buckets or operate on real funds.

Ansible configures the pilot host to use the primary S3 bucket and its instance role.
Certification retains its resettable local MinIO, Object Lock and short test retention.
Certification and pilot run the same application build with per-environment storage configuration.
The try host's local archive is not migrated or represented as retained pilot history.

## 5. Cost estimate

This is a planning assumption dated 2026-11-13, in USD. Re-check prices, region choice,
workload, architecture and budget at gate 1. It is not a quote.
Use N. Virginia (`us-east-1`) as primary and Oregon (`us-west-2`) as backup for this example.
They are separate regions with published prices; the pilot's location and latency may require another pair.
Rates below use [AWS S3 pricing](https://aws.amazon.com/s3/pricing/),
[CloudWatch pricing](https://aws.amazon.com/cloudwatch/pricing/) and
[EC2 on-demand pricing](https://aws.amazon.com/ec2/pricing/on-demand/).
Assume no free tier or discounts and a 30-day, 720-hour month.

Assume one 100 KB segment each 250 ms for one busy hour per day, and no idle segments.
That is 432,000 segments and 43.2 GB per month, using decimal units.
Assume one 1 MB snapshot per hour, adding 720 objects and 0.72 GB per month.
These are estimates, not measured pilot traffic. Assume no retries or extra versions.
Keep each object for seven years in each region. Before any expiry, the end of year seven
holds about 3,689 GB and 36.35 million objects per bucket. Costs grow as the archive grows.

| Item | Rate and calculation | Monthly estimate |
| --- | --- | ---: |
| S3 Standard storage, both regions | $0.023 per GB-month in each region; 3,689 GB each at end of year seven | $169.70 |
| Primary PUT and replica PUT | $0.005 per 1,000 requests in each region; 432,720 objects | $4.33 |
| Verifier reads | Allow four GET-class requests per object at $0.0004 per 1,000 | $0.69 |
| Incremental version checks | One LIST request per new key in each bucket at $0.005 per 1,000; 432,720 keys | $4.33 |
| Daily S3 Inventory | $0.0025 per million objects listed, 30 reports per bucket; 36.35 million objects each at end of year seven | $0.0055 |
| Cross-region replication transfer | 43.92 GB at $0.02 per GB | $0.88 |
| S3 RTC data | 43.92 GB at $0.015 per GB; replication PUTs are above | $0.66 |
| CloudWatch | Allow 6 metrics at $0.30 and 6 standard alarms at $0.10 per month | $2.40 |
| Verifier EC2 | One Linux `t4g.small` in Oregon at $0.0168 per hour, 720 hours | $12.10 |

The listed first month's total is about $26.40, using average archive storage during the month.
The listed subtotal is about $195.10 per month at the end of year seven, before the exclusions below.
Storage and inventory charges start near zero and rise with retained objects.
At a steady rate, the listed seven-year total is roughly $9,260, including about $7,130
for archive storage and $0.23 for inventory generation. This assumes no deletions within the period.
Actual S3 request counts depend on the implementation, including retention and version checks.
Measure them at gate 1. Budget separately for the journal replica or read API, instance disk,
private networking and cross-region journal traffic, reports bucket storage and requests, report transfer,
retries, Batch Replication, restore drills,
CloudWatch API calls and logs, events, paging, taxes and growth. Review actual usage monthly.
Do not assume the certification host's budget covers these costs.

## Build or buy

Use AWS S3 Object Lock, S3 Inventory, Replication Time Control, Batch Replication and CloudWatch.
They provide retention, copying and operational metrics without building storage or replication.
Build the journal-aware verifier and publication contract: replication completion alone cannot prove an active contiguous chain.
Use the existing Rust S3 client and archiver; retain MinIO for fast certification checks.
AWS documents [RTC metrics](https://docs.aws.amazon.com/AmazonS3/latest/userguide/repl-metrics.html),
[Object Lock replication](https://docs.aws.amazon.com/AmazonS3/latest/userguide/object-lock-managing.html),
and [Batch Replication](https://docs.aws.amazon.com/AmazonS3/latest/userguide/s3-batch-replication-existing-config.html).

## Done when

Write each test before its implementation and show it fails without that implementation.
Use deterministic stores and clocks for logic; use real AWS for the checks marked AWS.

1. **Pilot buckets are locked (AWS).** Inspect both bucket configurations, regions, versioning, public access and replication rule.
   A newly written segment and its replica have compliance retention for seven years and matching legal hold metadata.
   Deletion of either locked version fails; the writer cannot delete, change policy or write the backup.
2. **Conditional writes preserve segments (AWS).** A second create at one key fails; an identical retry is accepted only after verification.
   Different bytes or inadequate retention produce an integrity breach. A checksum mismatch is rejected.
3. **Verifier stops at a gap.** Deliver replicas out of order, then fill the gap.
   The published position stops before the gap, then advances through the contiguous run.
   Corrupt bytes, hashes, retention, a second version and a delete marker each prevent advancement and page.
4. **Checkpoint survives restart.** Restart the verifier and API after persistence and recover the same position and hash.
   A failed read cannot refresh verification time. A changed bucket or recovered chain invalidates the old position.
5. **Custody waits for verified records.** Exercise address display, broadcast and cursor advancement on each side of the position.
   Missing, stale beyond five minutes, future, unavailable and off-chain positions block each action.
   A fresh unchanged checkpoint permits eligible actions; an idle verifier cannot keep refreshing its timestamp.
6. **Replication failures page and recover (AWS).** Induce a replication permission failure and observe the failed-operation alarm and event.
   Repair permissions, run Batch Replication, inspect its report and verify the replica before position advances.
   Exercise pending, RTC threshold and missing-heartbeat paging through controlled alarm inputs.
7. **Replacement excludes orphans.** An active-chain manifest backfills the replacement while new objects replicate live.
   Orphans remain absent and the old bucket's checkpoint cannot authorize custody actions.
8. **Backup restores before funding (AWS).** Complete the isolated restore drill and retain its matching hash, position and balances evidence.
9. **Certification stays resettable.** Start certification with MinIO and short retention; start the pilot with S3 and seven years.
   A pilot configuration naming MinIO or lacking required lock, replication or distinct regions refuses startup.
10. **Primary-region loss.** Isolate the primary region. The backup endpoint remains reachable.
    The verifier cannot refresh without a consistent journal source, and custody fails closed on stale data.
    Recovery invalidates the old position and custody waits for a fresh position on the new chain.
11. **Privileges stay separate (AWS).** The verifier can read replicas and journal but cannot mutate either bucket.
    The writer cannot alter holds or retention after creation; only the designated operator can manage holds.
12. **Audits find discrepancies (AWS).** Deliver daily all-version inventory reports to the locked regional reports buckets.
    Detect missing replicas, unexpected versions, delete markers and orphans, and page on confirmed findings.
    Page on missing or unreadable reports. Check only new keys incrementally before checkpoint advancement.

## Open

- Record the selected primary and backup regions, operator paging destination and measured cost inputs before deployment.
- The pilot's five-minute custody freshness limit is from spec 1m; coordinate its enforcement with custody spec 3.

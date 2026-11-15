# Spec 1n: pilot records in AWS

Status: draft, 2026-11-14. Pilot slice 6 of the real-money plan.
The pilot uses the owner's money, at most US$100. This implements spec 1 Records 3 and 5
with the pilot deviations below. It changes no market rule. Spec 1j is not on the pilot path.

## 1. Buckets and access

Terraform creates private S3 buckets in distinct primary and backup regions. Record their names
and regions in configuration and the runbook. Enable versioning, compliance-mode Object Lock,
seven-year default retention, public-access blocking and TLS. Use S3 Standard and S3-managed
encryption. Per-person keys for identity data are outside this slice and are not waived; see
spec 1 Records 6 and 8.

The writer sets explicit compliance retention on each segment and snapshot through at least
seven years after its last record. Replication preserves retention and legal holds. A separate
operator role applies and releases holds; a hold lasts until released. The writer and verifier
cannot delete versions or markers, change bucket policy, or alter retention or holds after create.
Require `If-None-Match: *` and deny deletes. `SegmentStore` supplies the checksum and create-only
condition. An identical retry succeeds only after bytes and retention are checked; different bytes
or inadequate retention are an integrity breach. A separate replication role writes only replicas
to backup. The verifier role reads both buckets and their versions, retention and replication
metadata, with no archive mutation rights. Use scoped instance roles, not long-lived keys.

At startup the pilot checks both bucket identities, distinct regions, versioning, compliance lock,
required default retention and replication configuration. Refuse startup on a failed or unreadable
check, or if pilot storage is MinIO. Certification uses resettable MinIO with Object Lock and short
retention. Both environments use the same build. The try host's archive is not pilot history.

## 2. Replication and verifier

Set up live cross-region replication before pilot writes, with S3 Replication Time Control (RTC)
and metrics. RTC is an objective, not a five-minute guarantee. Batch Replication repairs failed
copies and backfills replacements. Record the job and check its completion report. Replacement
uses an active-chain-only manifest; live replication covers new objects during backfill.

Run a separate verifier on an instance in the backup region, at least every 10 seconds. It reads
segment definitions from the exchange listener in section 3, in bounded pages and sequence order.
It uses the active chain and verifies each backup segment's bytes, records, hashes and continuity
against its definition, including generation transitions as in `fbx-journal`'s walk. It checks
versions, compliance retention and legal holds against source requirements. It advances only to
the last record of a contiguous matching run. Missing, pending or out-of-order copies stop at the
first gap. A mismatch, unexpected version or delete marker stops advancement and pages. A failed
source or storage read stops the pass and cannot refresh time. Replication status alone proves
nothing about the chain.

Before each advance, page through versions in both buckets for each key read since the last
checkpoint, matching the exact key. Stop and page on a second version or delete marker. Every hour
the verifier also makes a bounded, paged `ListObjectVersions` walk of both entire buckets. Check
all versions and delete markers, and compare primary objects with backup. A primary object over
15 minutes old missing from or differing in backup is a finding, except pre-replacement objects
while the replacement batch is running; after its completion any still missing is a finding.
A recovery record can name orphaned segments: their presence or absence in the old backup is not
a finding, and replay never reads them. An orphan in a replacement bucket is a finding and pages;
it cannot be removed. Failed or incomplete listings page and are not a completed audit.

The checkpoint is a file on the verifier's own instance, bound to backup bucket identity, launch
hash and active generation. Write beside the file, fsync the new file, rename it atomically and
fsync its directory before submission. A missing, unreadable or mismatched file requires a walk
again from launch. No checkpoint is journaled in the pilot; spec 1c section 8 defers that record.
There is no position until the segment holding launch has been verified: the first checkpoint is
launch, or the end of that verified segment if later. After either process restarts, the verifier
submits again. Bucket replacement or recovery invalidates the old checkpoint and position. Before publishing from
a replacement, verify its active chain through at least the last position published from the old
bucket; if that cannot be established, stop and page. Retain that bound across restarts.

A successful pass reads the source head. If nothing lies beyond the checkpoint, it re-reads the
last verified object and its versions successfully in both buckets before refreshing `verified_at`.
A pass that fails any read, or does not run, refreshes nothing. Use a trusted verifier clock;
a clock fault makes the position unusable. The test verifier can hold a fresh but behind position.

## 3. Listener and publication

This depends on spec 1o's internal listener, slice 4b, and its section 1 holder. Add a verifier
listener with `/internal/v1/` routes, HTTP/1.1 and JSON over mutual TLS as in 1o section 3.
Its `verifier_ca` grants only the two calls below. Its trust anchors must not overlap either
`custody_ca` or `operator_ca`, using 1o's public-key and no-intermediate checks. Configure a
distinct listen address; refuse incomplete or overlapping settings at startup. There is no plain
mode. Neither the custody nor operator listener serves these calls; verifier credentials grant no
custody or operator calls.

| Call | Request | Answer and errors |
| --- | --- | --- |
| `GET /internal/v1/segment_definitions?generation=&after=&through=&limit=` | Active generation; `after` is the last returned sequence, 0 initially; omit `through` on the first page and pass its returned head sequence thereafter; `limit` 1–100, default 100. | 200 `{generation, head:{seq,hash}, segments:[{generation,first_seq,last_seq,end_hash}], next}` in active-chain sequence order. `next` is the last `last_seq`, or null at the head. Include inherited segments on the active chain with their original generation. |
| `POST /internal/v1/verified_run` | JSON `{bucket,generation,seq,hash,verified_at}`. | 200 `{}` when the holder accepts it; 409 `{"code":"refused"}` otherwise. This writes no journal record. A repeat is accepted under the same holder rules. |

Each read has a consistent active generation and head; subsequent pages end at `through`. The
client keeps the first head and hash, checks the returned head has not moved behind it, and stops there; a generation change invalidates the walk and returns 409
`generation`. A cursor must be 0 or a segment end on that chain, and `through` a segment end at or below the
current head; bad fields, cursor or limit return
400 `malformed`. A source error or unavailable trusted time returns 503. No partial page is a
success. The verifier starts a new walk on a generation change. The holder applies exactly the
five acceptance rules in spec 1o section 1, including its trusted-time check; it retains the old
position on refusal and drops it on recovery. It is in memory, never the primary archive head.

The exchange alone publishes the position: public `GET /v1/backup-position` returns the five
fields with `Cache-Control: no-store`, or 503 `backup` if no usable position exists. Custody uses
spec 1o's `GET /internal/v1/verified_run`, including its freshness check. There is no verifier
endpoint or custody fallback. The position names the active chain's generation and a sequence on
it. A record is inside by its sequence on that chain, not by comparing its own generation: a
survivor keeps its original generation. Custody tags and re-learns positions on recovery as in
spec 3a-3 section 5. The exchange and custody enforce the five-minute gate there and in 1o section 1:
address display, broadcast, cursor advance and mainnet signing wait for their specified records.
A fresh but behind run permits only eligible records. Trading continues during a backup outage,
subject to spec 1's primary records outage rule.

## 4. Alarms, recovery and drill

Poll replication status every 10 seconds; page on failure or pending over 60 seconds, missing
verifier heartbeat, stale position or integrity breach. CloudWatch RTC latency and failed-operation
alarms, failure and 15-minute threshold events, and missing alarm data page. The runbook identifies
objects, repairs with Batch Replication, checks reports and verifies the resulting run. It covers
backup loss, replacement and primary-region loss under spec 1 Records 3.

On primary loss, stop trading and fence the old region. Recovery itself walks the locked backup's
active chain from launch or the newest eligible snapshot to the first gap; the walk's end is the
cut. Verify the snapshot's position and hash on that chain. Every position ever published was an
unbroken run in that same locked bucket, so the walk's end is at or after it. If the verifier's
checkpoint file survives, recovery reads and validates its binding and refuses a cut before it;
a corrupt or mismatched surviving file stops recovery for operator investigation. Never replay
orphans. Restore through the cut, start a new generation, and establish a new backup. With the
primary isolated custody stops: every custody act needs an exchange-journaled record. After
recovery it resumes only on a fresh position of the new chain.

Drill once before funding, after every backup replacement, and at close. Restore from the backup
in its region into an isolated database, using the newest eligible snapshot and replay through the
cut. Compare position, hash and balances with the journal at that point. Record result, elapsed
time, operator and evidence. Resolve discrepancies and repeat. The drill must not write to pilot
buckets or operate on real funds.

## 5. Cost estimate

Planning estimate dated 2026-11-13, USD, no free tier, 30 days and 720 hours. Example regions:
N. Virginia primary and Oregon backup. Recheck region, rates, workload and budget before funding.
Rates: [S3 pricing](https://aws.amazon.com/s3/pricing/), [CloudWatch pricing](https://aws.amazon.com/cloudwatch/pricing/),
[EC2 on-demand pricing](https://aws.amazon.com/ec2/pricing/on-demand/). This is not a quote.
Assume one 100 KB segment every 250 ms for one busy hour a day, no idle segments, and one 1 MB
snapshot per hour: 432,720 objects and 43.92 GB a month. At seven years before expiry, each
bucket holds about 36.35 million objects and 3,689 GB. Counts and data are decimal.

| Item | Rate and calculation | First month | End of year seven / month |
| --- | --- | ---: | ---: |
| Storage, two regions | $0.023/GB-month each; first month average 21.96 GB each | $1.01 | $169.69 |
| Primary and replica PUT | $0.005/1,000, twice per object | $4.33 | $4.33 |
| Verifier reads | Four GET-class requests/object at $0.0004/1,000 | $0.69 | $0.69 |
| Per-key version checks | Two LISTs/new object at $0.005/1,000 | $4.33 | $4.33 |
| Hourly full listings | Two buckets, 24 walks/day, up to 1,000 versions/LIST at $0.005/1,000; first month average | ~$1.56 | ~$261.72 |
| Cross-region transfer | 43.92 GB at $0.02/GB | $0.88 | $0.88 |
| RTC data | 43.92 GB at $0.015/GB | $0.66 | $0.66 |
| CloudWatch | Six metrics at $0.30, six alarms at $0.10 | $2.40 | $2.40 |
| Verifier EC2 | Oregon Linux `t4g.small`, $0.0168/hour | $12.10 | $12.10 |
| Listed subtotal | Rounded | ~$27.96 | ~$456.80 |

Listing cost grows with retained objects; request rounding and real traffic change these estimates.
Budget separately for instance disk, internal listener and private networking, cross-region traffic,
retries, Batch Replication, drills, CloudWatch API calls and logs, events, paging, taxes and growth.
Measure requests before funding (gate 2) and review actual spend monthly. The US$100 funds limit is not an AWS
spend cap; the owner must approve operating costs and monitor them.

## Left for production

The `segment(last)` index is built in the pilot migration on a fresh database; on a large production table it must be built CONCURRENTLY in a separate step before the code that uses it.

- Spec 1's journaled checkpoint needs a later record format before production; 1c section 8 defers it.
- Amend spec 1 to replace hourly listing with S3 Inventory when listing cost matters. At the cited
  $0.005 per 1,000 LIST requests, two buckets with the same count pass $1/day above 4,166,000
  versions per bucket: 4,167 pages in each bucket per hour, assuming full 1,000-entry pages.
- Spec 1's weekly automatic restore into an empty account and status-page result are production.

## Slices

Each slice builds on the preceding one. Rows refer to Done when. AWS means the named behavior
requires real AWS; all other logic uses deterministic clocks and stores, PostgreSQL and MinIO.

- **6a — local end to end.** Add bounded active-chain segment-definition paging to `fbx-io`,
  verifier core, checkpoint file, listener calls, holder integration, public route and freshness
  path. Use PostgreSQL and MinIO with Object Lock. Supply a controllable verifier that can hold
  a fresh behind position for spec 3a-3 section 10 item 18. Proves rows 3–5, 10 and 12 locally.
  Needs spec 1 Records 3, spec 1c sections 4 and 8, spec 1o sections 1 and 3 and slice 4b,
  and spec 3a-3 section 5. Real AWS alone proves S3 replication and IAM behavior.
- **6b — retention and startup.** Set retention on create, verify retries and implement pilot
  startup checks. Proves rows 2 and 9 locally; AWS portions of rows 1, 2 and 11 need real AWS.
  Needs spec 1 Records 3 and 5 and S3 Object Lock. MinIO cannot prove AWS policy enforcement.
- **6c — deployment and operations.** Terraform buckets, roles, replication, alarms and instance;
  Ansible configuration and runbook. Proves rows 1, 6, 9 and 11. Needs spec 1 Records 3 and 5
  and the listener from 1o slice 4b. Real AWS proves replication, IAM, alarms and lock settings.
- **6d — replacement and recovery.** Build active-only replacement manifest, backup walk, cut,
  fencing and isolated restore drill. Proves rows 7, 8 and 10. Needs spec 1 Records 3 and 6,
  spec 1c section 4 recovery records, and spec 3a-3 section 5 and item 17. Real AWS proves batch
  backfill and the drill against the actual locked backup.

## Done when

Write each test before implementation and show it fails without it. AWS means real AWS is needed;
otherwise run locally. Each row names the slice that proves it.

1. **Buckets and replication (6c; AWS).** Inspect distinct private locked buckets and replication.
   A segment and replica retain seven years and matching holds; deleting either locked version fails.
2. **Create-only (6b; AWS for enforcement).** Identical retry checks bytes and retention; different
   bytes, weak retention and checksum mismatch fail. AWS rejects a second create at the same key.
3. **Contiguous verification (6a; no AWS).** Out-of-order copies stop at the gap, then advance once
   filled. Corrupt bytes, hashes, retention, second versions and markers stop and page.
4. **Checkpoint (6a; no AWS).** Restart both processes and resubmit the same position and hash.
   Missing, unreadable, wrong bucket, launch or generation files force a walk from launch. No position
   exists before the launch segment verifies. A refused submission leaves the holder unchanged.
5. **Freshness and custody (6a; no AWS).** An idle successful head, object and versions re-read
   refreshes time; a failed or absent pass does not. Missing, stale, future and off-chain positions
   fail closed. A fresh behind run gates each address, broadcast, cursor and mainnet signing record.
   A survivor's old record generation does not block it on the new active chain.
6. **Replication alarms (6c; AWS).** Induce a failed copy, observe alarm and event, repair with
   Batch Replication, inspect its report and verify before advance. Exercise pending, RTC threshold
   and missing heartbeat with controlled alarm inputs.
7. **Replacement (6d; AWS for backfill).** Backfill only active segments while live replication runs.
   Old-backup orphans present or absent are not findings and are never replayed; an orphan in the
   replacement pages. The old bucket checkpoint cannot authorize custody.
8. **Restore drill (6d; AWS).** Complete the isolated backup restore before funding and retain
   matching position, hash and balances evidence; repeat after replacement and at close.
9. **Startup (6b, 6c; AWS for S3 checks).** Certification starts with locked short-retention MinIO.
   Pilot refuses MinIO, same regions, absent or unreadable lock, versioning or replication settings.
10. **Primary loss and cut (6a, 6d; AWS for actual recovery).** Publish a position, isolate primary,
    and recover from backup: the cut is at or after it, including when the checkpoint file survives.
    Custody stops while isolated and resumes only on a fresh new-chain position. A surviving valid
    checkpoint beyond a proposed cut refuses recovery.
11. **Separate privileges (6b, 6c; AWS).** Verifier reads but cannot mutate either bucket; writer
    cannot delete, change policy, write backup, or alter retention and holds after creation. Only the
    designated operator manages holds. Listener CAs cannot cross roles.
12. **Hourly audit (6a; no AWS).** Page bounded version listings in both buckets and find missing
    replicas, unexpected versions and delete markers, applying the replacement exception. Failed
    listings page. Check each new key's versions before advancement.

## Needs another spec

1. **Spec 1o sections 1 and 3, slice 4b; blocks 6a:** provide its holder and mutual-TLS listener;
   add the verifier listener and the two section 3 contracts here to 1o's interface and settings.
2. **Spec 1c section 8; blocks production, not 6a:** define the journaled checkpoint record format.
3. **Spec 1 Records 3 and 6; blocks production, not 6c/6d:** amend the listing and drill cadence
   if the production replacements in Left for production are adopted.
4. **Spec 3a-3 section 5 and item 17; blocks 6d integration:** use section 4's recovery cut
   invariant and coordinate its recovery harness (3a-3 item 19).
5. **Spec 1 Records 6 and 8 / identity spec 2; blocks production identity restore, not 6a:**
   deliver per-person multi-region keys and identity recovery; this slice does not waive them.

## For the owner before launch

1. Approve the pilot-only AWS scope, distinct primary and backup regions, expected operating spend
   and funding limit; record them in deployment configuration and the runbook.
2. Choose and configure the operator paging destination, and prove a page reaches it.
3. Accept for this pilot four deviations from spec 1: the verifier's checkpoint is a file on its
   instance, not a journaled record; an hourly listing of both buckets instead of S3 Inventory;
   no backup endpoint, so custody follows only the exchange's published position; and restore
   drills before funding, after a backup replacement and at close, instead of weekly with a
   status-page line. Record the acceptance.

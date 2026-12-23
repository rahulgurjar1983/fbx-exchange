# Spec 1n: pilot records in AWS

Status: draft 2, 2026-11-18. Pilot slice 6 of the real-money plan. Draft 2 moves the slice into the
pilot's own AWS account (owner decision 1b, 2026-11-16); section 7 records how.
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
cannot delete versions or markers, change bucket policy, shorten retention, or change holds; the
writer can only extend a lock, within the band below.
Require `If-None-Match: *` and deny deletes. `SegmentStore` supplies the checksum and create-only
condition. An identical retry succeeds only after bytes and retention are checked; different bytes
or inadequate retention are an integrity breach. A separate replication role writes only replicas
to backup. The verifier role reads both buckets and their versions, retention and replication
metadata, with no archive mutation rights. Use scoped instance roles, not long-lived keys.

The primary bucket policy enforces the writer's retention. It denies `s3:PutObject` and
`s3:PutObjectRetention` to every principal when `s3:object-lock-mode` is not `COMPLIANCE`. The
operator is `StringNotEquals`, so an absent key matches and the put is denied. A put with no lock
headers is refused even though the bucket default would lock it, because this section requires
explicit retention. A second deny matches when `s3:object-lock-remaining-retention-days` is below
the floor. It uses `NumericLessThanIfExists`, so an absent key is denied as well. A third deny
refuses any put that sets an event hold (`s3:object-lock-event-hold` is `ON`). Every `s3:`
condition key the module uses must appear in the AWS Service Authorization Reference for S3. A
Terraform test checks each one against an allow-list copied from it, so an invented key fails.

The writer's own grant. A put that carries a lock needs `s3:PutObject` and
`s3:PutObjectRetention` (AWS "Required permissions for Amazon S3 API operations", PutObject row).
The writer roles (`fbx-pilot-writer` on the primary bucket, `fbx-pilot-cert-writer` on the test
bucket) allow `s3:PutObjectRetention` only when `s3:object-lock-mode` is `COMPLIANCE`,
`s3:object-lock-remaining-retention-days` is inside the role's band, and
`s3:object-lock-event-hold` is absent. Each band is its phase's retention less one day to one day
over it, so a put passes whether S3 rounds the remaining days up or down: `fbx-pilot-writer` from
the floor (2554) to the ceiling (2556, one day over the rule); `fbx-pilot-cert-writer` from 0 to
2, around the certification retention of 1 day (section "Retention per phase"). A Terraform test
refuses a certification band whose ceiling reaches a year, so the test bucket never takes a
multi-year lock. No other condition is used: the
Service Authorization Reference lists `s3:ObjectCreationOperation` for `s3:PutObject` only, so a
grant on it never matches `s3:PutObjectRetention`, and the 2026-11-27 rollout's writer was
refused every put (`AccessDenied ... s3:PutObjectRetention`, spike in
`rollout-1x-retention-spike.txt`). No key tells a creating put from a later retention call, so
the role can also extend an existing record's lock, within the same band. Compliance mode refuses
a shorter date or another mode, so no record becomes deletable earlier. A Terraform test asserts
this grant on both roles and refuses `s3:ObjectCreationOperation` on any statement that names
`s3:PutObjectRetention`. The live gate W7 (spec 1x check 4.9) simulates both actions for each
role on its own bucket, with the bucket policy and the keys the writer sends in that role's phase
(2555 remaining days for `fbx-pilot-writer`, 1 for `fbx-pilot-cert-writer`), and wants `allowed`.
The simulator takes the remaining days as given and does not derive them from the retain-until
date (a put with the date alone is `implicitDeny`), so the band's rounding margin is the plan's,
not the simulator's: with the band 0 to 2, 0, 1 and 2 days are `allowed` and -1, 3, 2555 and
36500 are `implicitDeny` (`aws iam simulate-custom-policy`, 2026-11-27, `retention-p2-spike.txt`).

**Retention per phase.** The rule above is production's, and configuration cannot lower it.
`FBX_RETENTION_DAYS` is read by `install` (the bucket's default), by the server (each record's
lock) and by the test fixture `fbx-recover-at` (the span its walk of the bucket checks) through one
check, `fbx_api::retention::retention_for`, with `FBX_ENVIRONMENT`. No other binary builds a store
that locks or checks a record: `check-records` only lists and reads, and the verifier crate takes
its span from its caller. In production it must be 2557, the bucket default below; any other value
stops `install`, the server and `fbx-recover-at` at start, before they connect, with the message
`FBX_RETENTION_DAYS must be 2557 in production` on stderr, and each segment and snapshot is
locked for `RECORD_RETENTION` (2555 days). In certification and local stacks (the try host is one)
each segment and snapshot is locked for `FBX_RETENTION_DAYS` days after the later of its last
record and the put (1 day on the certification host, spec 1x section 3), and an identical retry
and the archive's walk check that same span. So a certification record can be deleted a day after
its put and the test bucket can be emptied at rollback step R4 (spec 1x section 7). Before this
plan the server read no retention setting and locked every record for 2555 days in every phase,
so a certification host would have locked the test bucket until about 2033. The plans named the
test bucket's 1 day (spec 1x section 3) and short certification retention (this section, startup)
but not the writer's own span outside production; this paragraph chooses it. Tests: a
certification server with `FBX_RETENTION_DAYS=1` stores a launch segment locked about a day; a
production server with any other value than 2557 stops before it connects; the production span
is `RECORD_RETENTION`. A production `fbx-recover-at` with 2557 walks segments locked for
`RECORD_RETENTION` clean and still reports a segment locked a day as a breach; with any other
value, or none, it refuses before it connects; certification with 1 recovers as before.

A failed archive or snapshot is logged once on stderr when its error changes, with the error's
text (the S3 or journal cause), and once when it works again. The text is the one
`Service::status` holds; it names the action, the key and the role, never a credential.

The floor is one day under the exchange's own retention, not the bucket default. `fbx-io` sets the
retain-until date to the later of the segment's last record and the writer's clock at the put,
plus `fbx_budget::RECORD_RETENTION`, seven years of 365 days (2555 days). A put long after its
last record therefore still passes the floor: a backlog after an outage, a snapshot with an old
head, or a retry of an existing key. The floor is 2554 days, so a put passes whether S3 rounds
the remaining days up or down. A Terraform test reads `RECORD_RETENTION` and fails if the floor
is not one day under it.

A snapshot's last record is the journal head it covers. The chain keeps only the head's position
and hash, not its time, so the writer reads the head record from the journal before the put. That
read is one more journal statement, checked at the unit threshold like the put. The snapshot path
in `fbx_budget::PATHS` is therefore unit read, put, then commit.

An identical retry and the verifier both check that retention runs at least until the last
record plus `RECORD_RETENTION`. A later date passes. So a retry whose first attempt read an
earlier clock still confirms the object.

The rule is `RECORD_RETENTION`. The bucket default is 2557 days, seven calendar years with two
leap days. It locks only a put with no lock headers, and the policy denies those, so it never sets
a record's lock. A default longer than the rule cannot shorten one. Terraform derives the floor
and the default from one local holding the rule's 2555 days.

The backup needs no such rule. Its policy denies these writes to everyone but the replication
role, and that role holds only the replicate actions. A replica keeps the source's lock.

At startup the pilot checks both bucket identities, distinct regions, versioning, compliance lock,
required default retention and replication configuration. Refuse startup on a failed or unreadable
check, or if pilot storage is MinIO. Certification uses resettable MinIO with Object Lock and short
retention. Both environments use the same build. The try host's archive is not pilot history.

The pilot runs as `FBX_ENVIRONMENT=production`. In production the exchange requires
`FBX_BACKUP_BUCKET`, `FBX_PRIMARY_REGION`, `FBX_BACKUP_REGION`, `FBX_PRIMARY_ACCOUNT_ID` and
`FBX_BACKUP_ACCOUNT_ID`. A missing one stops startup and names the setting. A custom S3 endpoint
(`FBX_S3_PATH_STYLE`, `AWS_ENDPOINT_URL` or `AWS_ENDPOINT_URL_S3`) also stops it, so production
never runs on MinIO. Production still has no faucet.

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

Before each advance, page through versions in the backup bucket for each key read since the last
checkpoint (plan 1zzd D1: the primary is read only by the audit), matching the exact key. Stop and page on a second version or delete marker. Every 15
minutes the verifier lists both buckets' new versions, and once a day it walks both entire buckets (plan 1zzd 7.2). Check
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
last verified object and its versions successfully in the backup bucket before refreshing `verified_at` (plan 1zzd D1).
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
| `POST /internal/v1/verified_run` | JSON `{note}`: a signed note carrying bucket, generation, seq, hash and `verified_at` (plan 1zzd section 5). | 200 `{}` when the holder accepts it; 409 `{"code":"refused"}` otherwise. This writes no journal record. A repeat is accepted under the same holder rules. |

Each read has a consistent active generation and head; subsequent pages end at `through`. The
client keeps the first head and hash, checks the returned head has not moved behind it, and stops there; a generation change invalidates the walk and returns 409
`generation`. A cursor must be 0 or a segment end on that chain, and `through` a segment end at or below the
current head; bad fields, cursor or limit return
400 `malformed`. A source error or unavailable trusted time returns 503. No partial page is a
success. The verifier starts a new walk on a generation change. The holder applies the
acceptance rules in spec 1o section 1 as plan 1zzd section 8.1 extends them, including its trusted-time check; it retains the old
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

Warn on a copy pending over 60 seconds and page past 170 seconds by the verifier's lag alarms (plan 1zzd 10.3, no status poll); page on failure, missing
verifier heartbeat, stale position or integrity breach. CloudWatch RTC latency and failed-operation
alarms, failure and 15-minute threshold events, and missing alarm data page. The S3
`OperationFailedReplication` event is the primary page for a failed copy. The alarms keep missing
data as breaching, since this section asks that missing data page. S3 may emit no replication
metrics on a quiet exchange, and then both alarms stay in ALARM. The runbook therefore watches both
alarms through a quiet hour after apply. If they stay in ALARM with nothing to replicate, the owner
rules on this rule before funding. The runbook identifies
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

Planning estimate dated 2026-11-16, USD, no free tier, 30 days and 720 hours. Regions: N. Virginia
primary and Oregon backup. Recheck region, rates, workload and budget before funding. This is not a
quote. Rates come from the AWS Price List files that the pricing pages load, fetched 2026-11-16:
[EC2 on-demand](https://aws.amazon.com/ec2/pricing/on-demand/) for both regions;
[EBS](https://aws.amazon.com/ebs/pricing/) gp3 per GB-month; [VPC](https://aws.amazon.com/vpc/pricing/)
public IPv4 per hour; [S3](https://aws.amazon.com/s3/pricing/) storage, requests and RTC;
[data transfer](https://aws.amazon.com/ec2/pricing/on-demand/#Data_Transfer) N. Virginia to Oregon;
[CloudWatch](https://aws.amazon.com/cloudwatch/pricing/) metrics and alarms;
[Budgets](https://aws.amazon.com/aws-cost-management/aws-budgets/pricing/) and
[SNS](https://aws.amazon.com/sns/pricing/) email.
Assume one 100 KB segment every 250 ms for one busy hour a day, no idle segments, and one 1 MB
snapshot per hour: 432,720 objects and 43.92 GB a month. At seven years before expiry, each
bucket holds about 36.35 million objects and 3,689 GB. Counts and data are decimal.

Terraform builds the verifier host only when `verifier_host` is true (section 6). The table marks
the rows that need it.

| Item | Rate and calculation | Verifier | First month | End of year seven / month |
| --- | --- | --- | ---: | ---: |
| Exchange EC2 | N. Virginia Linux `t3.small`, $0.0208/hour × 720 | no | $14.98 | $14.98 |
| Exchange disk | 20 GB gp3 at $0.08/GB-month | no | $1.60 | $1.60 |
| Exchange public IPv4 | $0.005/hour × 720 | no | $3.60 | $3.60 |
| Storage, two regions | $0.023/GB-month each; first month average 21.96 GB each | no | $1.01 | $169.69 |
| Primary and replica PUT | $0.005/1,000, twice per object | no | $4.33 | $4.33 |
| Cross-region transfer | 43.92 GB at $0.02/GB | no | $0.88 | $0.88 |
| RTC data | 43.92 GB at $0.015/GB | no | $0.66 | $0.66 |
| CloudWatch | Four replication metrics for one rule at $0.30, two alarms at $0.10 | no | $1.40 | $1.40 |
| Budget and email alerts | Budgets without actions $0.00; first 1,000 SNS emails free | no | $0.00 | $0.00 |
| Subtotal, `verifier_host` false | Rounded | | ~$28.46 | ~$197.14 |
| Verifier EC2 | Oregon Linux `t4g.small`, $0.0168/hour × 720 | yes | $12.10 | $12.10 |
| Verifier disk | 20 GB gp3 at $0.08/GB-month | yes | $1.60 | $1.60 |
| Verifier public IPv4 | $0.005/hour × 720 | yes | $3.60 | $3.60 |
| Verifier reads | Four GET-class requests/object at $0.004/10,000 | yes | $0.69 | $0.69 |
| Per-key version checks | Two LISTs/new object at $0.005/1,000 | yes | $4.33 | $4.33 |
| Hourly full listings | Two buckets, 24 walks/day, up to 1,000 versions/LIST at $0.005/1,000; first month average | yes | ~$1.56 | ~$261.72 |
| Subtotal, `verifier_host` true | Rounded | | ~$52.34 | ~$481.18 |

The fixed part, before any record, is $21.58 with `verifier_host` false and $38.88 with it true.
The table leaves out the pilot's image registry (section 7): one deployed commit's four images were
0.27 GB on 2026-11-18, about $0.03 a month each at [ECR](https://aws.amazon.com/ecr/pricing/)'s
$0.10/GB-month, with no charge for pulls inside us-east-1.
Listing cost grows with retained objects; request rounding and real traffic change these estimates.
Budget separately for internal listener and private networking, retries, Batch Replication, drills,
CloudWatch API calls and logs, events, taxes and growth. Measure requests before funding (gate 2)
and review actual spend monthly. The US$100 funds limit is not an AWS spend cap; the owner must
approve operating costs and monitor them. The pilot's monthly AWS budget alerts at 50, 80 and 100%.

## 6. Deployment settings and accepted risks

The owner supplies `alert_email` and `budget_usd` at apply time in a tfvars file outside the
repository; neither has a default. The alerts topic sends email to `alert_email`, and the owner
confirms the subscription mail. The budget covers costs tagged `fbx-part=records` and emails
`alert_email` at 50, 80 and 100% of actual spend. It counts nothing until `fbx-part` is an active
cost allocation tag. The runbook activates the tag once it appears, up to 24 hours after apply,
and then checks that the budget shows spend above zero. A saved plan holds `alert_email`, so it is
written under `$HOME/.config/fbx/`, never in the repository, and reviewed with `terraform show`
before apply. Before the first apply, IAM Access Analyzer validates each bucket policy.

`verifier_host` defaults to false until slice 6a's verifier binary exists. It gates the verifier
instance, its disk, Elastic IP, key pair, security group and instance profile. Buckets,
replication, roles, alarms and the budget are always built.

Both buckets and their policy, Object Lock, versioning, replication and public-access settings
carry `prevent_destroy`. So does the exchange host, which also ignores AMI changes so a new image
cannot replace the host and wipe its journal disk. The operator role trusts only callers from the
organization's management account who signed in with MFA (section 7).

The owner accepts one risk for the pilot. The hosts keep IMDSv2 with a hop limit of 2 so the
containers can reach the instance role. Any container on the exchange host can therefore obtain the
writer role. The host runs only the pilot's own images.

## 7. The pilot account

Owner decision 1b (2026-11-16) puts the pilot in its own AWS account, 688090942172, reached through
the build machine's profile `fbx-pilot`, which assumes `OrganizationAccountAccessRole`. Spec 1p
section 4 already deploys the node there. This slice was first applied on 2026-11-16 in the default
account, the organization's management account. That apply built 41 resources and wrote no record:
both buckets held no object version and no delete marker, and the exchange host was never configured.
The slice moves as follows.

**State.** The state lives in the pilot account, as 1p's does: the bucket
`fbx-pilot-tfstate-688090942172` and the lock table `fbx-pilot-tflock` in us-east-1, made by
`deploy/pilot/state-bucket.sh`, under its own key `fbx-pilot/records.tfstate`. Reason: one account
then holds every pilot resource and its state, and the node's key `fbx-pilot/node.tfstate` stays
apart. `deploy/aws/pilot-tf.sh` keeps Terraform's local data in `$HOME/.config/fbx/pilot-records-terraform`,
so the old directory, which points at the old state, is kept for the removal.

**Only the pilot account.** Three guards refuse any other account, as in 1p. `pilot-tf.sh`,
`pilot-play.sh` and `push-images.sh pilot` stop before any other call unless
`aws sts get-caller-identity` names 688090942172. Both providers set `allowed_account_ids` to it, so
real credentials of another account fail before any read or write. A postcondition on
`aws_caller_identity` fails the plan too. That postcondition is what a `terraform test` with mock
providers can show, since a mock provider never checks `allowed_account_ids`. The account ID is
fixed in the module rather than read from the caller, so a wrong profile cannot turn into a
different account's ARNs.

**Images.** The pilot pulls from its own ECR registry in its primary region, us-east-1. The module
makes four repositories, `fbx-exchange`, `fbx-minio`, `fbx-chrony` and `fbx-front`, with immutable
tags and scan on push, as the try host's are. `deploy/aws/push-images.sh <commit> pilot` builds the
same images and pushes them there with the pilot account's credentials. `pilot-play.sh` reads the
registry from `terraform output` and pins each image by digest. Reason: the pilot then depends on
nothing in the default account, and pulls stay in one region.

Build or buy, searched 2026-11-18. AWS offers three ways to share images across accounts:
- A repository policy lets the pilot pull from the try host's registry in ap-southeast-2. That keeps
  a run-time dependency on the default account, and every pull crosses regions.
- ECR replication copies pushes from that registry into the pilot's. The pilot account would add a
  registry policy for it. Only images pushed after the rule exist, and the source of truth stays in
  the default account.
- A registry of its own in each account takes a push per account.

The third is chosen; it needs no code beyond a region and an account check in the existing script.
Sources: [ECR replication](https://docs.aws.amazon.com/AmazonECR/latest/userguide/replication.html),
[cross-account replication permissions](https://docs.aws.amazon.com/AmazonECR/latest/userguide/registry-permissions-create-replication.html),
[ECR in multi-account architectures](https://aws.amazon.com/blogs/containers/amazon-ecr-in-multi-account-and-multi-region-architectures).

**Bucket names.** The buckets move to the account regional namespace:
`fbx-pilot-records-primary-688090942172-us-east-1-an` and
`fbx-pilot-records-backup-688090942172-us-west-2-an`, created with `bucket_namespace =
"account-regional"`. No spec text, code or check relies on the old names. Only the variables'
defaults and the runbook named them. S3 recommends this namespace: only this account can ever
create these names, and a deleted name in the global namespace "might not become available
immediately", and another account may take it first
([naming rules](https://docs.aws.amazon.com/AmazonS3/latest/userguide/bucketnamingrules.html),
[namespaces](https://docs.aws.amazon.com/AmazonS3/latest/userguide/gpbucketnamespaces.html)).
The new apply therefore does not wait on the old buckets' deletion. A bucket variable outside that
form fails validation. The old empty buckets are still removed, because nothing will send requests
to their names.

**Operator role.** It trusts the management account, 361248982964, and only callers who signed in
with MFA. Reason: the owner's MFA sign-in lives there. The pilot account has no IAM users, and a
session of `OrganizationAccountAccessRole` carries no MFA context into a further `AssumeRole`. A role
that trusted the pilot account alone could not be reached until 1p's per-person access exists. The
owner's MFA device is a security key, which the CLI cannot use, so the operator switches role in the
console or uses a TOTP device. The build machine's standing keys cannot take this role, because
they have no MFA.

**Budget.** Budget names are unique in an account. 1p's account budget already uses
`fbx-pilot-monthly` there, so this slice's budget becomes `fbx-pilot-records-monthly`. In the pilot
account every resource carries `fbx-env=pilot`, the node included. So this slice's providers add the
default tag `fbx-part=records`, and the budget filters on it. Only the management account can
activate a cost allocation tag for the organization. So the runbook activates `fbx-part` there with
the default profile, once it appears. 1p's account budget counts all of the account's spend, the
records part too; see For the owner, item 4.

**Network.** The exchange host stays in the account's default VPC with SSH from the operator's /32,
as applied. Spec 1p section 4 moves it into the pilot VPC `10.81.0.0/16` with Session Manager in
slice 9d; this move does not.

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
   Production without the five pilot settings, or with MinIO's endpoint settings, does not start.
10. **Primary loss and cut (6a, 6d; AWS for actual recovery).** Publish a position, isolate primary,
    and recover from backup: the cut is at or after it, including when the checkpoint file survives.
    Custody stops while isolated and resumes only on a fresh new-chain position. A surviving valid
    checkpoint beyond a proposed cut refuses recovery.
11. **Separate privileges (6b, 6c; AWS).** Verifier reads but cannot mutate either bucket; writer
    cannot delete, change policy, write backup, shorten retention or change holds; it extends a lock
    only within its phase's band (2554-2556 days in production, 0-2 in certification). Only the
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
2. Supply the paging address as `alert_email`, confirm its subscription mail, and prove a page reaches it.
3. Accept for this pilot four deviations from spec 1: the verifier's checkpoint is a file on its
   instance, not a journaled record; an hourly listing of both buckets instead of S3 Inventory;
   no backup endpoint, so custody follows only the exchange's published position; and restore
   drills before funding, after a backup replacement and at close, instead of weekly with a
   status-page line. Record the acceptance.
4. 1p's account budget `fbx-pilot-monthly` is US$150 and counts the whole pilot account. The node's
   run rate is about US$137 (1p section 18), and this slice adds about US$28 in its first month
   (section 5). Raise 1p's `budget_usd` to cover both, or accept its alerts.
5. Click the subscription mail for the pilot account's alerts topic; the old topic's confirmation
   does not carry over.

# Spec 1j: a start whose archive and snapshot reads do not grow with the journal

Status: draft 5, from issue #69 (tier A), after four Codex rounds (the tier A cap); the last round's two findings are answered here. It changes no market rule. It
builds on spec 1e (the paged start) and changes the start's two reads that still walk the whole
journal.

## Why

A start does two reads whose size grows with the journal's age:

1. **The archive walk.** `Archiver::reconcile` lists every segment in one statement, then gets
   every segment's object from the bucket and compares it with the segment the journal defines.
   An archive step every 250 ms puts up to about 345,000 segments a day, so every restart walks
   more objects than the last, and one day outlasts its bounds or the lease. Paging it with a
   lease check per page keeps the lease, but the restart still grows by 345,000 gets a day.
2. **The snapshot search.** The restore reads every `snapshot` record in one statement, newest
   first, before it tries the newest. Hourly snapshots are about 8,760 a year: slower growth,
   the same pattern.

## 1. The archive mark

- **What a mark is.** The `segment` table gains `version_id text` (null until marked), with a
  partial index on `first` where `version_id` is not null, so the last mark is one index read
  however many segments there are, marked or not. A mark
  records that the bucket holds this segment's bytes as one object version, locked in compliance
  mode. The database cannot see the bucket, so a mark is the writer's assertion, and the writer
  makes it only from one of three proofs:
  1. a put that S3 accepted with `x-amz-object-lock-mode: COMPLIANCE` and an explicit
     retain-until date of the install's retention from now, answered with a version id. S3 refuses
     such a put on a bucket without Object Lock, so its success proves the version is locked;
  2. a put answered 412 (the key exists), followed by a get whose bytes equal the segment and a
     read of that version's retention: compliance mode, retained at least until the segment's
     deadline, the UTC time of its last record plus the install's retention days;
  3. at a start (§2), the same get and retention read.
  A put whose answer is lost or ambiguous marks nothing; the next start finds the segment by
  proof 3.
- **Permissions.** The exchange's storage policy (`deploy/minio/journal-policy.json`, and the AWS
  policy at certification) gains `s3:GetObjectVersion`, `s3:GetObjectRetention`,
  `s3:PutObjectRetention` and `s3:GetBucketObjectLockConfiguration`, and still has no delete,
  `s3:DeleteObjectVersion` or `s3:BypassGovernanceRetention`.
- **Who writes it.** Only `fbx_mark_archived(p_epoch, p_first, p_version)`, which checks the
  lease as `fbx_define_segment` does and then sets the version on exactly one row: the segment
  starting at `p_first`, if it exists, is unmarked, and is the first segment or follows a marked
  one. Any other case raises a chain break, and so does a second mark of the same segment (two
  concurrent calls: the row lock makes the second find it marked). So the marked segments are
  always an unbroken run from the first. The writer role may execute the function and has no
  other write on the column.
- **When.** Right after the proof, before the acknowledged point moves, each step after its own
  lease check. A crash between the put and the mark leaves one put segment unmarked; the next
  start finds it (§2).
- **Which bucket.** `install` puts one object, `bucket-id`, by proof 1, holding 16 random bytes,
  and records the same bytes in a one-row table `archive_bucket`. Marks belong to that bucket.
  Adopting another bucket (after a recovery into a new region) is `fbx-exchange adopt-bucket`:
  under the lease, in one transaction, it records the new bucket's id and clears every mark; it
  puts the new bucket's `bucket-id` first if the bucket has none. Nothing else changes the table.

## 2. The start's archive read

Every database round trip and every bucket call below comes right after its own lease check at
the unit threshold, so the trace shows a check before each, and the timing model (spec 2) counts
them as the steps it already has, `Op::DbStatement` and `Op::BucketGet`. To make that true,
`JournalDb::segment` becomes one statement (today it is two), and `SegmentStore::put` returns a
412 to the archiver, which then makes proof 2's get after its own check (today `put` makes that
get inside itself).

1. **The bucket.** The start reads the bucket's Object Lock configuration and refuses to start
   unless it is enabled in compliance mode for the install's retention days (the check `install`
   already makes), then gets `bucket-id` and reads `archive_bucket`. A missing object, a missing
   row or different bytes refuse the start, naming `adopt-bucket`; nothing is cleared silently.
2. **The last mark.** It reads the last marked segment, rebuilt from the journal (one
   statement), and gets that object by its recorded version. Equal bytes make it the
   acknowledged point; other bytes are an integrity breach; a missing version is a chain break.
3. **After the mark.** It reads the unmarked segments after it, `RECONCILE_PAGE` = 100 keys a
   statement. For each: rebuild it (one statement), get the current object (none recorded), and
   on equal bytes read that version's retention and mark it (proof 3), which moves the
   acknowledged point. Other bytes are an integrity breach; a version not locked in compliance
   mode until the segment's deadline is refused as an integrity breach; the first missing
   object ends the walk, since no segment is ever put before an earlier one.
4. **The bound.** A start with nothing after its last mark makes 3 bucket calls (the lock
   configuration, `bucket-id`, the last mark's get) and 3 statements (`archive_bucket`, the last
   mark rebuilt, one page of unmarked keys). Each segment after
   the mark adds 2 bucket calls (get, retention) and 2 statements (rebuild, mark), and each 100
   of them one more page statement: one segment after a crash, otherwise only those defined while
   the bucket was down.

**The first start after the migration**, and the first start after `adopt-bucket`, walk every
segment as in step 3, marking each. Adopting a bucket that lacks some segments (an empty one, after
a recovery into a new region) ends that walk at the first missing one; the archiver then puts
every defined segment from there by proof 1 and marks each, so acknowledgement moves only as the
marks do. The archiver's own read of the segments after the acknowledged point
(`JournalDb::segments_from`, today one statement for all of them) is paged too,
`RECONCILE_PAGE` keys a statement after a lease check, so a backlog of any size is caught up in
bounded steps. It costs what today's start costs plus one retention read a
segment, once, and keeps the lease. A start that loses its lease part-way keeps the marks it
made, and the next start resumes after them.

**A region-loss recovery** writes a new generation from a recovery point. Its procedure clears
the marks of every segment after that point in the same transaction that records the recovery,
so no mark names a segment off the chain the writer now extends.

## 3. The start's snapshot search

- The restore reads `snapshot` records newest first in pages of `SNAPSHOT_PAGE` = 100
  (`WHERE kind = 'snapshot' AND seq < $last ORDER BY seq DESC LIMIT 100`, on the existing
  `journal_kind_seq` index), with a lease check before each page. Within a page it applies the
  same rules in the same order as today and stops at the first snapshot that loads.
- Paging changes nothing the restore chooses or reports: the chosen snapshot and the list of
  passed-over ones are the same as the single read gives, for any number of records.
- It reads pages until one holds a snapshot that loads, or a page holds fewer than 100 records
  (the records are exhausted). So if the snapshot that loads is the i-th newest, it reads
  `ceil(i / 100)` pages; if none of n records loads, `floor(n / 100) + 1` pages, the last short
  or empty.
- The walk is as long as the number of snapshots passed over, one or two in normal running, many
  only after an encoding change, and each page is bounded work between two checks.

## 4. What the start no longer checks, and the audit

Today every start re-reads every object. Under §2 it reads the last marked version and the ones
after it. Older objects are trusted because of four things, each enforced:

1. **Compliance-mode Object Lock on every marked version**, proved when it is marked (§1) and on
   the bucket at every start (§2 step 1): no one, the storage root included, can delete or
   overwrite a locked version before its retention ends (7 years in production).
2. **Version ids**: the mark names the exact version the put made, so a later object written at
   the same key (which create-only puts already prevent) would not be the one read.
3. **Bucket identity** (§2 step 1): a start against another bucket is refused until
   `adopt-bucket` records it and clears the marks.
4. **The audit**, `fbx-exchange check-archive`: the same comparison as today's start, over every
   marked segment by its version, plus each version's retention mode and date. It is paged, takes
   no lease (it only reads), names every segment that is missing or differs and every version that
   is not locked in compliance mode, and runs daily on a schedule and on demand. Any of them is an
   integrity breach for the operator.

What this does not cover: loss of the whole region's storage (spec 1's region-loss recovery) and
objects past their retention (spec 1 keeps records 7 years; the audit names versions whose
retention ends within 30 days).

**Decision for Rahul, recommended:** move the full check out of the start to the daily audit, as
above. The alternative keeps the full check in every start, paged with a lease check per page:
lease-safe, but restarts grow by about 345,000 gets a day.

## Pinned facts

From a spike on 2026-11-10 against the test environment's MinIO (built from source by
`check/test_env.sh`), with the AWS CLI; AWS S3 documents the same behaviour, and the AWS
certification environment (spec 1c) checks it there before production:

1. A put with `--object-lock-mode COMPLIANCE` and a retain-until date to a bucket without Object
   Lock is refused: `InvalidRequest`, "Bucket is missing ObjectLockConfiguration".
2. The same put to a locked bucket returns a `VersionId`; `get-object-retention` on it returns
   mode `COMPLIANCE` and the date given.
3. A second create-only put (`If-None-Match: *`) to the key is 412 `PreconditionFailed`.
4. Deleting the locked version by its id is refused: `InvalidRequest`, "Object is WORM protected
   and cannot be overwritten".
5. A delete without a version id succeeds and adds a delete marker; a plain get is then 404
   `NoSuchKey`, while a get by the version id returns the same bytes. A create-only put over the
   delete marker succeeds and makes a new version. So a plain get cannot be trusted to find a
   locked segment, and create-only is write-once only while no one can add a delete marker: the
   exchange's storage user has no delete permission, and marked segments are read by version.

## Build or buy

The work reads our own journal tables and our own bucket, so no tool replaces it. Searched:

- **S3 Inventory** (a daily list of a bucket's object versions with checksums and Object Lock
  retention): could feed the audit, but it lists, it does not compare with the journal's
  definitions, and it is a day late. Not used for the start; noted for the audit at AWS.
- **S3 ListObjectVersions with a marker**: pages the bucket's versions. The start gets the keys the
  journal names, so listing adds nothing.
- **Keyset pagination in PostgreSQL** (`WHERE first > $1 ORDER BY first LIMIT n`): the standard
  way to page a table, used in §2 and §3.

## Done when

Each item is a test that fails if the protection it names is removed.

1. **Marks.** A segment put with compliance retention is marked with its version before the
   acknowledged point moves; a put answered 412 is marked only after an equal get and a locked
   retention; a put whose answer is lost marks nothing and the next start marks it. The database
   refuses a mark under a stale epoch, out of order, of a segment that does not exist, twice, and
   two concurrent marks of one segment leave one.
2. **A bounded start.** Over 1,000 marked segments and 300 snapshot records, a start makes the
   3 bucket calls and 3 statements of §2 step 4 and reads one snapshot page; its trace shows a
   lease check before every statement and bucket call, the 412 path's get included.
3. **A crash between put and mark.** The next start makes 2 more bucket calls and 2 more
   statements than item 2 and marks the one segment.
4. **Breaches.** The last marked version missing is a chain break; other bytes at any object the
   start reads is an integrity breach; an unmarked object without compliance retention, or with
   its retention ended, is refused; the first missing unmarked object ends the walk.
5. **The bucket.** A start against a bucket without compliance Object Lock is refused, and so is
   one whose `bucket-id` is missing or differs from the journal's; after `adopt-bucket` the next
   start walks and marks every segment, and the one after it is bounded as in item 2.
6. **The migration.** A journal from before the migration starts once with a full walk and marks
   every segment; a start that loses its lease part-way resumes after its marks; the next start
   is bounded as in item 2.
7. **Recovery.** After a region-loss recovery, no mark names a segment after the recovery point.
8. **The audit.** In a test bucket without a lock (the only kind an object can be deleted from),
   with segment 500 of 1,000 deleted and its newest intact, `check-archive` names segment 500 as
   missing and every version as not locked, and takes no lease. Over a locked bucket with nothing
   wrong it names nothing.
9. **Proof 1 holds on the pinned MinIO.** A test puts with compliance lock headers: to a bucket
   without Object Lock it is refused, to a locked bucket it returns a version id whose retention
   reads back as given; the docker smoke runs the archiver under the new storage policy.
10. **Adoption.** `adopt-bucket` onto an empty bucket: the next start acknowledges nothing, the
    archiver puts and marks every segment, and the start after that is bounded as in item 2.
    Onto a bucket holding every segment: the next start marks every one without a put. A
    version retained short of its segment's deadline is refused. With a backlog of 250 segments,
    the archiver's catch-up reads three pages, each after a check.
11. **The search.** For 0, 1, 100, 101 and 250 snapshot records, with none loadable, the newest
   loadable, the 100th newest the first loadable, and the 101st newest the first loadable, the
   paged restore chooses the same snapshot and reports the same passed-over list as a single
   read, and reads the pages §3 states, each after a check.

## Verify

To be filled when the tests land: one row per done-when item, with its command and its pass line.

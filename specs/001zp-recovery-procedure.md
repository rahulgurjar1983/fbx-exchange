# Plan 1zp: the production recovery procedure (gate G14, issue #268)

Status: plan, parts 1 (inventory and gaps) and 2 (design, spike). Class A. The backups, the runbook and the
rehearsal follow in later parts of this file. Section 19 turns the runbook's hand-run steps into
scripts and settles where this file contradicts itself.

`fbx-recover-at` is a test fixture (spec 1y section 3). It is not this procedure, it is never
shipped, and no step below runs it.

## 1. Inventory: what a recovery must restore, and where a copy lives today

Measured on 2026-12-04 about 00:20Z, read-only, on the pilot host (`fbx-pilot-exchange`,
`i-0b91afa53bb1e7aa7`, phase `certification`) and in account 688090942172. Commands are in 1.3.

| # | State | Where it lives | Copy elsewhere today | Freshness (RPO) | Verified by | Lost if the host's disk goes now |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Journal rows (`journal`, `segment`, `archive_walk`, `custody_lease`, record kinds) | PostgreSQL `journal` db, Docker volume `fbx_postgres` on the 20 GB root EBS volume | Sealed segments in the records bucket (row 2); pg_dumps from rollouts in `/var/backups` on the same disk | Archive: an acknowledged reply waits for its segment (1.2), so 0 acknowledged records. Rows written but never acknowledged: up to the 5 s outage bound | Chain hashes in each row; the background archive walk; the probe at start | Nothing acknowledged, **if** the archive held every segment. On the pilot it does not (row 2) |
| 2 | Sealed segments and snapshots in the archive | Certification: `fbx-pilot-test-records-…-us-east-1-an`, COMPLIANCE 1 day, **lifecycle expiry 2 days, no replication**. Production: primary bucket, 7-year COMPLIANCE, replicated (RTC 15 min) to us-west-2 | Production only: the backup bucket | Seconds | Probe (last two segments), walk, verifier (no verifier host yet: `verifier_host` false) | Not on the host. But the test bucket's oldest segment starts at seq 630663 (put 2026-12-01 00:00Z); seqs 1-630662 exist only in the host's db |
| 3 | Snapshots (hourly) | Journal `snapshot` records and `snapshots/<gen>/<seq>` objects in the same bucket | As row 2 | Hourly; 73 in the test bucket, oldest at seq 630664 | Snapshot checks at start against the journal | As row 2 |
| 4 | Lease / fence | `lease` row in the journal db (epoch 12 now); `key_fence` in the identity db | None | — | `fbx_check_lease` in every append | The lease itself. **The lease fences only writers of that one database.** A new host with a new database has its own lease, so nothing in the lease stops the old host from putting objects in the bucket |
| 5 | Key store: accounts (`account`: Kratos identity to exchange account), API keys (wrapped data key, encrypted secret, permissions, ranges, state incl. `revoked`), `api_key_address`, `key_sweep`, `key_fence` | PostgreSQL `identity` db (7.9 MB; 19 accounts, 3 keys, 2 revoked) | Rollout pg_dumps in `/var/backups` **on the same disk** (newest 2026-12-03 10:49Z, p8) | No off-host copy: RPO is "everything" | None | All accounts' identity-to-account links and every API key. Key creations and revocations are journaled (custody kinds `key_created`, `key_revoked`), and `Keys::recover` already sweeps keys against the journal after a region-loss recovery, so revocations survive in the journal; the key rows and secrets do not |
| 6 | Key wrapping key (`master_key`) | `/opt/fbx/state/secrets/master_key` | **None** | — | — | Every API key's secret becomes unreadable even if the identity db is restored: all keys must be made again |
| 7 | Identity db (Kratos): identities, password hashes, TOTP credentials, sessions, flows, courier | PostgreSQL `kratos` db (11 MB; 3 identities, 3 password and 2 TOTP credentials, 9 sessions) | Rollout pg_dumps on the same disk | No off-host copy | None | Every account's sign-in, password and TOTP enrolment. The journal's accounts then have no owner who can sign in |
| 8 | Kratos secrets (`SECRETS_COOKIE`, `SECRETS_CIPHER`, DSN password) in `kratos.env` | Host secrets dir | **None** | — | — | Cookie key: every session ends (acceptable). Cipher key: whether Kratos encrypts TOTP secrets with it is to be spiked (part 2); if it does, losing it loses every TOTP enrolment |
| 9 | Other host secrets: `csrf_key`, `writer_password`, `postgres.env`, `databases.env` (`fbx_keys` password), `kratos-database.env`, `install.env`, `exchange.env`, `pilot-*.env`, `minio.env`, `storage.env` | Host secrets dir, made on the host by `make-secrets.sh` | **None** | — | — | Nothing that cannot be made again: passwords of roles in a database that is itself restored can be reset by its owner; the CSRF key loses only open forms |
| 10 | `kratos.smtp.yml` (SES SMTP key) | Host, and the build machine `~/.config/fbx/pilot-ses-smtp.yml` | Build machine | — | W6 | Nothing (rollout W6 re-copies; or a new SES key) |
| 11 | Invite list | `/opt/fbx/invites/invites`; source `~/.config/fbx/pilot-invites` | Build machine | — | — | Nothing |
| 12 | Configuration: `host.env`, `phase`, `phase-exchange.env`, compose files, Caddyfile, Kratos config, unit | Host; all rendered by `pilot-play.sh` from the repo and Terraform outputs | Repo + Terraform state (S3 `fbx-pilot-tfstate-…`) | — | `pilot-play.sh` twice, `changed=0` | Nothing, given the deployed commit and its image digests (ECR, immutable tags) |
| 13 | TLS state (Caddy ACME account and certificate) | `/opt/fbx/caddy/data` (76 kB) | None | — | — | Nothing lasting: Caddy issues again (Let's Encrypt rate limits: 5 duplicate certificates a week) |
| 14 | Custody listener TLS (`secrets/tls`), `launch-terms.json`, `custody.env` | Not on the pilot today (no custody overlay; `secrets/tls` absent) | — | — | — | Out of scope (1.4) |
| 15 | Host and EBS | Root volume `vol-0f49e2f92bc205a60`, `DeleteOnTermination` true | **No EBS snapshot, no DLM policy, no AWS Backup plan** (all three counts 0) | — | — | Everything above that has no other copy |

### 1.1 Gaps, ranked by what is lost if the disk goes today

1. **Identity and key store have no off-host copy** (rows 5, 7). Every account's sign-in,
   TOTP, password and its link to its exchange account is lost; the journal keeps balances that
   nobody can reach. The only dumps are in `/var/backups` on the same disk.
2. **The key-wrapping key and the Kratos secrets exist only on the host** (rows 6, 8). Even with
   the databases restored, every API key is dead, and possibly every TOTP enrolment.
3. **The certification archive cannot rebuild the journal** (row 2): it expires after 2 days and
   is not replicated, so records 1-630662 exist only in the host's database. A restore from the
   archive cannot reach genesis; a start needs the full chain in the database (`fbx_append`
   accepts only a launch on an empty journal). Production's bucket (7 years, replicated) does
   not have this gap; certification is not recoverable by design (spec 1c, "The recovery cut").
4. **No tool rebuilds a journal database from the archive.** The only code that changes a
   journal's cut is the test fixture. `region_loss_recovery` records and `Keys::recover` exist,
   but no production command writes the first or drives the second.
5. **Nothing fences the old host from the bucket.** The lease is per database (row 4). The old
   host's writer role can still create new keys (`if-none-match` stops only overwrites) under the
   old generation's prefix after the new host starts.
6. **No EBS snapshot or host image** (row 15); the root volume is deleted with the instance.
7. **No verifier host** in production yet, so no independent verified run of the backup.

### 1.2 The acknowledgment contract, checked in code

`crates/fbx-api/src/http.rs` `release_ready` sends a reply only when
`Service::is_acknowledged(answer.watermark)`: the lease is valid and the archive's acknowledged
checkpoint covers the reply's record (`service.rs` ~1470). Until then the reply is pending; on an
outage the client gets `Pending` or `records unavailable`. So a client's success is never for a
record that is not in the primary (or, in certification, test) bucket. What can be lost: records
committed to the database but never acknowledged (at most the 5 s `RECORDS_OUTAGE` window, and
the client saw no success), and, after a region loss, acknowledged records not yet replicated
(RTC: 99.9% within 15 minutes).

### 1.3 Commands behind the numbers

Run on 2026-12-04 from the build machine; every one is read-only.

- `aws --profile fbx-pilot --region us-east-1 ec2 describe-snapshots --owner-ids self --query 'length(Snapshots)'` gave `0`; the same for `dlm get-lifecycle-policies` and `backup list-backup-plans`.
- `aws … ec2 describe-instances --filters Name=tag:Name,Values=fbx-pilot-exchange` gave `DeleteOnTermination` `true`.
- `aws s3api get-bucket-lifecycle-configuration --bucket fbx-pilot-test-records-688090942172-us-east-1-an` gave `expire-test-records 2 1`; `get-bucket-replication` on it gave ReplicationConfigurationNotFound.
- `aws s3api list-objects-v2 --bucket <test> --max-items 2` gave first key `14640d6f…/00000000000000630663`, `2026-12-01T00:00:01Z`; `--prefix snapshots/` gave 73 objects, oldest seq 630664.
- On the host (`ssh … admin@<pilot>`): `ls -la /opt/fbx/state/secrets` (names and sizes only), `docker volume ls` (`fbx_postgres`), `du -sh /var/backups/*` (six `fbx-p*` dirs, 47-150 MB), `systemctl list-timers` (no fbx timer), and in `psql`: `SELECT max(seq) FROM journal` 1676983, one generation, `lease` epoch 12; identity 19 accounts, 3 keys, 2 revoked; kratos 3 identities, credentials `password` 3 and `totp` 2; sizes journal 1289 MB, kratos 11 MB, identity 7859 kB.

### 1.4 Custody (out of scope; its own gate)

A custody recovery will need: the custody service's database and its signing material (BitGo
wallet passphrases or keys, per the provider), its mTLS leaf keys and the exchange's
`secrets/tls` CA and internal key, `launch-terms.json` (a journal replays only with equal
terms), the custody lease, and a reconciliation of every withdrawal in the journal
(`withdrawal_requested` … `withdrawal_sent`/`broadcast`) against the chain.

## 2. Build or buy (search recorded 2026-12-04)

- **pgBackRest** (2.60.1, 2026-11-16; maintained again by a sponsor group after the April 2026
  scare): full and incremental backups plus WAL archiving to S3, repository encryption
  (`repo-cipher-type=aes-256-cbc`), point-in-time restore, and documented use with versioned,
  Object-Locked buckets. The outside review recommends it.
- **WAL-G**: the same model; its Object Lock behaviour is not documented.
- **pg_dump** of the two small databases: simple, but a dump is one database at one instant, so
  identity, key store and journal are restored at different cuts.

Chosen, to be pinned by a spike before part 2 states it: **pgBackRest** for the whole PostgreSQL
cluster (one consistent cut across journal, key store and Kratos, with PITR), to an Object-Lock
bucket the writer role cannot delete from; **age** (a standard file encryption tool) to encrypt
the host secrets to a recipient whose private key never lives on the host. The journal's own
archive stays the proof: a database backup cannot prove an auction's replay; the restored
journal is accepted only if it equals the archive's chain and replays.

### 1.5 Interim copy (coordinator, 2026-12-04)

The coordinator took one EBS snapshot of the pilot exchange host's root volume (tag
`Name=fbx-pilot-exchange-interim-20261204`). It is a crash-consistent off-host copy of the whole
disk, secrets included, in the same account and region. It is **interim only**: section 3
replaces it, and it is not a tested restore.

## 2. Build or buy: the spike

Recorded in section 2 above; the spike that pins pgBackRest's answers is in 3.12.

## 3. The design (part 2)

### 3.1 What is the truth, and what each copy is for

- **The journal's truth is the archive.** Every acknowledged record is in the primary bucket
  before its reply (1.2). A restored journal is accepted only when its rows hash-chain into the
  archive's segments and its newest segment equals the archive's newest segment of the active
  generation. A database backup cannot prove an auction replay; the archive plus replay can.
- **The key store's and identity's truth is a database backup.** Neither is in the journal,
  except the journal's own records of key creation, revocation and account opening, which
  reconcile them (3.6).
- **Secrets are not recreated where they protect old data.** `master_key` (API key secrets) and
  Kratos's `SECRETS_CIPHER` are backed up, encrypted; everything else in the secrets directory is
  made again by `make-secrets.sh` and set in the restored databases.

### 3.2 The backups (built in part 3, applied later by an operator)

| Backup | Tool | Where | Lock | Freshness | Verified by |
| --- | --- | --- | --- | --- | --- |
| B1 PostgreSQL cluster (journal, identity, kratos in one cut) | pgBackRest: weekly full (`repo1-retention-full=5`), daily differential, continuous WAL (`archive_timeout=60`), `zst`, `aes-256-cbc` repository cipher | New bucket `fbx-pilot-pgbackrest-<acct>-us-west-2-an`, **in the backup region** | Versioning + Object Lock COMPLIANCE 35 days default; host role may put, get, list and add delete markers, never delete a version, change retention, lifecycle or policy | WAL: about 60 s; full set: 7 days | `pgbackrest check` after each backup; `pgbackrest verify` daily; a restore in each rehearsal |
| B2 Host secrets: `master_key`, `kratos.env` (cookie and cipher), `csrf_key`, the pgBackRest cipher pass | `age` to the owner's recipient (public key on the host; private key offline, two copies) | Same bucket, prefix `secrets/` | As B1 | On change (made once per host; checked daily) | `age -d` in each rehearsal; the daily check compares the sha256 of the sealed copy's source with the host file |
| B3 Disk (second line) | EBS snapshots by Data Lifecycle Manager, daily, keep 7 | us-east-1, same account | none (EBS snapshot lock is possible, not planned) | 24 h | none beyond the restore in 3.9 |
| Journal | the exchange's own archive | records buckets | as today | 0 acknowledged | probe, walk, verifier |

**Freshness alarm.** A host timer runs `pgbackrest check` and writes a heartbeat; a CloudWatch
alarm pages through `fbx-pilot-alerts` when the newest archived WAL is older than 5 minutes or
the newest full is older than 8 days (custom metric put by the host, missing data breaching).

**Why the backup region.** A disk or host loss is covered by either region; a us-east-1 loss
keeps B1 and B2 only if they are elsewhere. The host writes across regions; nothing in trading
waits for it.

**B3, Data Lifecycle Manager.** Keep it as a cheap second line: a single-volume snapshot is
crash-consistent at one instant, and the three databases are one PostgreSQL cluster on one
volume with one WAL, so crash recovery brings all three to the same instant. This rests on
PostgreSQL's crash-recovery guarantee for one data directory; the rehearsal stands in for it by
copying the rig's stopped-mid-write data directory and starting it (an EBS snapshot cannot be
taken on a DL380). What it does
not give: a point in time between snapshots (RPO 24 h), protection from an account-level mistake
or compromise (same account; an administrator can delete it), a region loss (no cross-region
copy planned), and any proof about the journal. Cost: EBS snapshot storage $0.05/GB-month of
changed blocks; about 5 GB used now plus about 0.5 GB of change a day kept 7 days gives about
$0.45 a month; DLM itself is free.

### 3.3 Cost of B1 and B2

Rates (us-west-2 S3 Standard): storage $0.023/GB-month, PUT $0.005 per 1,000, inter-region
transfer from us-east-1 $0.02/GB. Workload measured on the pilot: journal database 1.29 GB after
5 days (1.3). Estimate, to be replaced by the rehearsal's measured WAL bytes (3.12): WAL about
0.5 GB/day raw, about 0.15 GB/day after `zst`; a 35-day window holds about 5 GB of WAL plus two
fulls of about 0.5 GB each: about $0.15/month storage; WAL pushes one object a minute at most,
about 43,000 PUTs: $0.22; transfer about $0.10. **Total B1 + B2 about $0.50/month; B3 about
$0.45; alarm $0.10 + metric $0.30.** About $1.35 a month in all.

### 3.4 Restore order (every disaster that loses the database)

Steps 3 and 4 differ from what was built and rehearsed (section 4: the whole sealed directory
comes back, no password reset); section 19.3 B leaves that to the owner.

1. **Fence** (3.5) before anything is restored.
2. **New host** from Terraform and `pilot-play.sh` at the deployed commit, stack stopped.
3. **Secrets**: `make-secrets.sh` makes a fresh set; `age -d` overwrites `master_key`,
   `kratos.env`'s cookie and cipher, `csrf_key` with the sealed copies.
4. **Database**: `pgbackrest restore --type=time --target=<T>` where T is the disaster time (or
   the newest WAL); all three databases come back at one cut T. Role passwords are reset to the
   fresh set's.
5. **Journal catch-up**: `fbx-exchange restore check` compares the restored journal with the
   archive; `fbx-exchange restore catch-up` appends every archived segment past the database's
   last segment (3.7). The restored journal then ends exactly at the archive's newest segment.
6. **Prove** (3.8), before the exchange serves: chain equal to the archive, balances and open
   orders equal to an independent replay, keys and identities reconciled.
7. **Start** the exchange; it takes a new lease epoch in the restored database and runs the
   archive walk. With `region_loss_recovery` (3.7) its key sweep suspends every API key until its
   owner confirms it at AAL2.
8. **Reopen** only after two approvals by different people or agents (3.11).

### 3.5 Fencing: the old host can never write again

The lease is inside the database (1, row 4), so it fences nothing across databases. Three
fences, all before step 2:

1. Stop the old instance (`aws ec2 stop-instances`) and disassociate its instance profile.
2. Revoke every live session of the writer role: an inline policy denying all actions when
   `aws:TokenIssueTime` is before the fence time (what the console's "Revoke active sessions"
   writes). Instance credentials live up to 6 h, so step 1 alone is not enough.
3. In the restored database the lease epoch moves on at the first start; the old database is
   gone or, if the host is alive (disaster 2), its `fbx-pilot` unit is disabled and its
   PostgreSQL volume kept read-only for evidence.

What remains: segments the old host put after the archive's newest segment we read and before
the fence. The restore reads the bucket's newest segment **after** the fence, so they are
included; anything the old host could still put is refused by fence 2.

### 3.6 Identity and keys at the cut

B1 restores journal, key store and Kratos at one time T. The archive then carries the journal to
its head H ≥ T (step 5). Between T and H (at most about 60 s of WAL):

- Accounts opened after T: `account_opened` in the journal, no `account` row and no Kratos
  identity. The tool lists them; the owner contacts each one; their balances stay in the journal.
- Keys made after T: `key_created` in the journal, no row: `Keys::catch_up` already lists them as
  missing; they are revoked (a key whose secret is gone cannot work).
- Keys revoked after T: `key_revoked` in the journal and an `active` row: the journal wins; the
  sweep and `catch_up` mark them revoked.
- Password and TOTP changes after T are lost; the owner tells the affected users (Kratos has no
  journal; the risk is 60 s).
- Sessions: all end (a new cookie key would end them anyway; the restore keeps the old key only
  so that nothing else changes).

### 3.7 The restore tool (production replacement for the test fixture)

Superseded in part (section 19.3 A): there is no `rebuild` and no `new-generation`; section 4
lists the subcommands as built.

`fbx-exchange restore <check|catch-up|rebuild|new-generation>`, in the production image, reading
the same settings as `fbx-exchange` (`FBX_ADMIN_URL`, `FBX_JOURNAL_URL`, bucket settings,
`FBX_ENVIRONMENT`). It never deletes a journal row. Under the new database's writer lease:

- `check`: read-only. Reports the database's last defined segment, the archive's newest segment
  of the same generation (a list of keys after it), every gap, and whether the database is equal,
  behind (n segments) or ahead (unarchived rows, never acknowledged). Exit 0 equal, 3 behind,
  4 ahead, 2 refused.
- `catch-up`: appends the rows of every archived segment past the database's last one through
  `fbx_append` (the same lines, so the same hashes) and defines each segment with
  `fbx_define_segment` at the archive's boundaries, checking each segment's bytes and lock as the
  probe does. Refuses a database ahead of the archive whose extra rows disagree with an archived
  segment, and any gap.
- `rebuild`: the same from an empty journal, from the `launch` at sequence 1: the path when B1 is
  lost. Production only in effect: it refuses when the oldest segment is missing (a certification
  bucket past its expiry).
- `new-generation --cut <gen>:<seq>:<hash> --approvals <file>`: for a region loss, where the
  backup bucket's verified run ends before the primary's head. Writes one `region_loss_recovery`
  record (parent = the cut, `orphaned` = the primary's segments past it, read after the fence)
  through `fbx_append`, the only path the database accepts for a new generation. It refuses
  without an approvals file holding two `ssh-keygen -Y sign` signatures (namespace
  `fbx-recovery`) over the cut, by two different keys in `deploy/recovery/allowed_signers`; the
  file is put under lock beside the records as `recoveries/<new generation>.json`. The record's
  format is unchanged (its body has no room for signatures; the manifest's key is derived from
  the record).

It is not `fbx-recover-at`: it never deletes rows and never moves a cut backwards inside a
database. Records it writes: the archived lines (unchanged) and, only for `new-generation`, one
`region_loss_recovery`.

**A start must refuse a database behind the archive.** Today the probe reads only the
database's last two segments (spec 1j 4.1), so a restored database that is behind the archive
starts, appends a different record at the next sequence number, and its next put either fails on
`if-none-match` (a records outage that never ends) or, at a different boundary, writes a forked
segment beside an acknowledged one. Part 3 adds a check of the key after the database's last
segment to the probe: present means refuse, naming `restore catch-up`. Likewise an empty journal
must refuse a bucket that already holds segments of another generation, so a restarted old stack
with empty volumes cannot launch a second journal into the records bucket.

### 3.8 Proofs before reopening

1. Chain: `restore check` exits 0; the head's (gen, seq, hash) equals the archive's newest
   segment's end and the last acknowledged position the clients saw (rehearsal: the traffic
   driver's highest watermark).
2. Balances, reserves and open orders: the restored writer's state at H equals a replay of the
   archive from the newest snapshot, and equals an independent replay from the oldest snapshot
   (two different starting points; the verifier's walk proves the chain between them).
3. Identity: every account of the journal opened before T has an `account` row and a Kratos
   identity; each rehearsal user signs in with its old password and TOTP.
4. Keys: every key active at T and not revoked in the journal works after its owner confirms it;
   every revoked key is refused.
5. Fence: the old stack, restarted by mistake, writes nothing to the bucket (rehearsal: its
   credentials are revoked and its empty journal refuses the bucket).

### 3.9 Disasters

| Disaster | Fence | Restore from | New generation | Stated RPO | Stated RTO |
| --- | --- | --- | --- | --- | --- |
| D1 host or disk lost | 3.5 1-2 | B1 at newest WAL + archive catch-up | no | journal 0 acknowledged records; identity and keys about 60 s | 60 min |
| D2 database corrupted, host alive | 3.5 1-3 (keep the old volume for evidence) | as D1, onto a new host (never in place) | no | as D1 | 60 min |
| D3 region us-east-1 lost | 3.5 2 (instances unreachable) | B1 and B2 (us-west-2) + backup bucket's verified run, catch-up to it, then `new-generation` at it | yes | journal: records past the backup's verified run (seconds; at most the replication lag, RTC 15 min); identity about 60 s | 4 h (new region host, DNS, SES) |

### 3.10 The real-money instance

Separate from the test-money pilot, from its first record:

- `FBX_ENVIRONMENT=production`, retention 2557 days COMPLIANCE (`RECORD_RETENTION` 2555 days per
  object), no lifecycle expiry, versioning, replication with RTC to the backup region with lock.
- `FBX_BACKUP_POSITION=verifier` and the verifier host in the backup region, running before the
  first deposit.
- B1, B2, B3 and the freshness alarm in place and one rehearsal of 3.4 passed on that deployment
  before the first deposit.
- `fbx-exchange restore` in its image; `fbx-recover-at` absent (it is built only with
  `test-util`).
- `deploy/recovery/allowed_signers` holding the two approvers' keys.

**The test-money pilot.** Its bucket expires records after 2 days and is not replicated, so its
journal cannot be rebuilt from the archive alone; with B1 it can be restored from the database
backup plus catch-up. Keeping the whole archive costs little: the bucket grew by about 0.48 GB
and about 80,000-260,000 objects a day (CloudWatch `BucketSizeBytes` 1,651,023,242 to
2,129,381,588 between 2026-12-02 and 12-03; requests are paid today whether objects expire or
not: 5.2 million PUTs a month is $26). Not expiring adds storage only: about 14.4 GB a month,
**about $0.33 a month more for each month kept** (month 12: about $4). Recommendation: stop the
expiry for the pilot's next journal (a Terraform change to `stack.tf` and the exchange's
`FBX_ARCHIVE_EXPIRY_DAYS`, an owner decision), without replication; the current journal's
records 1-630662 are already gone and stay recoverable only from B1 once it exists. Until then
the runbook states: a certification journal is unrecoverable from the archive beyond 2 days.

### 3.11 Who approves reopening

Two checks by different people or agents, each signing the proof record of 3.8 with its own key
(`ssh-keygen -Y sign`, namespace `fbx-recovery`): the operator who ran the restore and a second
person or agent who repeats 3.8's checks from the evidence alone. The owner decides for
production.

### 3.12 The spike (pgBackRest and Object Lock), run 2026-12-04 on DL380 server 2

Script and output: `design-review-2026-11-18/g14-spike/spike.sh` and `spike-run4.txt` (git
commit in that folder). PostgreSQL 17.6 (the stack's image) with pgBackRest 2.60.1 and age 1.2.1
from the image's PGDG source; MinIO (the repo's patched binary) over TLS, bucket versioned with
Object Lock COMPLIANCE default 1 day; repository cipher `aes-256-cbc`, `zst`, three databases.

| Step | Answer |
| --- | --- |
| `stanza-create`, full backup, WAL `archive-push` into a locked bucket | exit 0; 6 WAL archived; 4 pushes failed before the stanza existed (PostgreSQL kept them and retried) |
| Delete a locked version (as any principal) | refused: `Object is WORM protected and cannot be overwritten`; retention `COMPLIANCE` |
| Second full with `repo-retention-full=1` | **its own automatic expire removed the first full at once** (delete markers): retention must keep at least two fulls; the design keeps five weekly fulls (35 days) |
| Primary data directory destroyed; restore to the end of the archived WAL | exit 0 in 66.7 s (44 MB); journal 3000 rows, identity `{1,2,3}`: both databases at one cut |
| `expire` run as a compromised host could (1,872 delete markers) | the repository now lists only the newest full |
| PITR to a cut inside the expired range, `--repo-target-time` before the markers | exit 0; journal 2000 rows, identity `{1,2}`: the cut, consistent across databases, recovered from the locked versions |
| age round trip | the plaintext came back |

So the host may hold delete rights (markers only) and still cannot destroy a backup inside the
lock; a restore after tampering reads the repository as it was (`--repo-target-time`).

**Not proven by MinIO:** AWS IAM (the writer role's exact rights, the bucket policy's denies,
session revocation), AWS's Object Lock and its interaction with lifecycle rules, cross-region
latency and cost, and instance-role credentials (`repo1-s3-key-type=auto`) in a container with
IMDSv2 hop limit 2. These are checked offline by `terraform test` (policy text) and live by the
operator at rollout (IAM simulation as in runbook row 11).

## 4. What was built (part 3)

Owner decisions of 2026-12-04: the test pilot keeps its whole archive from the next journal (an
operator change, not applied); the daily disk snapshot stays as the second line; `new-generation`
needs two distinct listed approver keys, both the owner's today (a known weakness: "second key
holder before testers" in the real-money plan).

| Part | Where | Checked by |
| --- | --- | --- |
| A start refuses a database behind the archive, naming `restore catch-up` | `fbx_io::Archiver::reconcile`, one listing after the last defined key | `a_start_whose_database_is_behind_the_archive_is_refused_and_puts_nothing` |
| A journal that has archived nothing refuses a bucket holding other journals' segments, unless `FBX_LAUNCH_BESIDE` names them (refused in production) | `reconcile`; a bucket that cannot be listed at start defers the check to the first put, so a fresh journal still serves into a records outage | `an_empty_journal_refuses_a_bucket_that_holds_another_journal`, `..._launches_beside_generations_it_was_told_of`, `..._on_an_empty_bucket_starts_as_before`, binary `production_refuses_a_launch_beside_...`, `a_launch_beside_names_only_generations`; the existing `a_bucket_that_never_answers_is_a_records_outage_the_loop_journals` caught the first version, which refused that start |
| `fbx-exchange restore check|catch-up [--generation]` | `fbx_io::restore`, `fbx-api` main | `catch_up_brings_a_database_behind_...`, `catch_up_rebuilds_an_empty_journal_from_the_archive_alone`, `catch_up_refuses_an_archived_object_that_is_not_the_next_segment_...`, binary `restore_refuses_a_malformed_command_before_it_connects` |
| The reconcile path's budget gains a bucket listing step | `fbx-budget` `Op::BucketList`, `PATHS` "reconcile" | `fbx-budget` tests |
| Database backup bucket (us-west-2, COMPLIANCE 35 days), writer rights, freshness alarms, daily disk snapshots | `deploy/aws/terraform/pilot/recovery.tf` | `tests/recovery.tftest.hcl` (6 runs) |
| PostgreSQL image with pgBackRest and age; WAL archiving overlay; backup script; sealed secrets; database restore | `deploy/postgres/Dockerfile`, `deploy/compose.backup.yaml`, `deploy/database-backup.sh`, `deploy/recovery/*.sh` | the rehearsal (section 5) |
| Runbook | `docs/pilot-runbook.md`, "Recovery (plan 1zp)" | the rehearsal follows it |

**Change from the design (3.2, B2):** the sealed copy holds the whole secrets directory, not a
list: the restored databases keep their role passwords, so the restore needs no password reset,
and the pgBackRest cipher pass comes back before the database restore that needs it.

**Not built yet:** `restore new-generation` (D3, region loss) with the signed approvals file and
`deploy/recovery/allowed_signers`; the host timers for backups, the freshness metric and sealing;
the `fbx-postgres` image in ECR and in `push-images.sh` and the rollout's digests (five images);
a test for the deferred used-bucket check at the first put.

## 5. The rehearsal (DL380 server 1, MinIO standing in for S3)

Harness `check/recovery/rehearsal.py` (driver `rehearse.sh`), production-shaped stack of the
repo's compose files with `compose.backup.yaml`: PostgreSQL with WAL archiving to a TLS MinIO
"backup region" bucket (versioned, COMPLIANCE lock), the records bucket on a second MinIO,
Kratos with TOTP, 6 users through the real registration, verification, TOTP and key flows, 10
API keys (2 revoked), 12 resting orders, 30 minutes of signed order traffic, a full and a
differential backup and a sealed secrets copy; then every primary container, volume and the
secrets directory destroyed, and runbook R1-R10 run into a fresh project.

| Attempt | Result | What it changed |
| --- | --- | --- |
| 1 | harness: a fixed resting price fell outside the 10% collar (seed) | resting orders 5% under the live reference |
| 2 | harness bug at R1, before any restore step; the fence phase then showed the old stack with valid credentials and empty volumes refusing (`attempt2-old-stack-valid-credentials-empty-volumes.log`) | R1 call fixed |
| 3 | **procedure failure**: `restore-database.sh` exited 0 having restored nothing (an apostrophe in a `${:?}` message opened a quote that swallowed the script); PostgreSQL made an empty cluster and R7's catch-up refused | script fixed (6b55c338); shellcheck of the recovery scripts in `check/pilot_deploy.sh` (619d7e06); the harness enforces every stop line; runbook R6 proves the restored cluster holds the journal (27d1b240) |
| 4 | first full restore: head equal to the archive, RTO 278.7 s; harness measurement errors (resting orders matched by a field the API does not return, balances compared at the wrong position, fence counted the restored stack's own writes) | measurement fixed (b4be0548) |
| 5 | every restore step and proof passed; the fence step saw no write but its 30 s window caught no refusal line | fence waits for the refusal (this commit) |

Attempt 5, measured (evidence `g14-rehearsal/attempt5/evidence.tgz`, `WITNESS.txt`):

- Journal 91,778 records at the disaster (8,882 segments), 17,113 acknowledged orders.
- RPO, journal: 0 acknowledged records lost (every acknowledged position is in the archive with
  its account; the restored head `4074…:91778` equals the archive walk's end, hash included).
- RPO, key store and Kratos: the WAL cut ended at the record of 10:30:49.7Z, 63 s before the
  disaster (10:31:52.9Z); stated about 60 s. Catch-up appended 2,715 records from the archive.
- RTO: 280.9 s from the disaster to the first new order accepted (stated 60 min; the rig has no
  host to provision, no DNS, no AWS). Steps: R1 3.2 s, R2 155.3 s (archive walk), R4 9.5 s,
  R5 46.1 s, R6 6.9 s, R7 24.9 s, R8 1.2 s, R9a 22.2 s.
- 6 of 6 users signed in with their old password and TOTP; 10 of 10 keys worked; 2 of 2 revoked
  keys refused; 12 of 12 resting orders present; 6 of 6 balances equal the archive's balance
  records at the served watermark; the independent Python replay found no failure (one check
  that accepts only test-vector seal commitments excluded, named in the record); the first new
  order is in its archived segment.
- Load (server 1, 16 threads) at each step's start: in `steps.jsonl`, 2.17 to 13.73; R1-R2 started at 12.91 (the disaster's teardown), R3-R10 at 4.49 to 8.81.

Astra review of attempt 4 (`g14-astra1.txt`): P1 a key revoked in the journal after the backup
stayed active in the restored key store (fixed: `Keys::catch_up` revokes it, test first,
c0afd611/e70e1675); P1 a region loss can lose acknowledged orders past the replica's verified
run (by design, spec 1 Records 3; D3 and `new-generation` are not built or rehearsed); P1 the
fence (fixed in the runbook: deny the old instance by ARN, wait for `stopped`); P2 R4 picked
the newest seal across hosts (fixed: name the old host's seal); P2 R8 counts, not ownership
(open); P2 the harness checked acknowledged orders by position and account only (the witness
checks the order id: the archive record at each acknowledged position is `order_accepted`);
P3 RTO excludes provisioning and AWS (stated above).

## 6. Outside this gate (coordinator ruling, 2026-12-04)

- **Region loss (D3)**, issue #324: `restore new-generation`, two signed approvals by distinct
  operator keys (the scheme of PR #322), and its rehearsal. Loss bound: everything after the
  backup bucket's last verified contiguous segment, acknowledged orders included; normally
  seconds, 99.9% within 15 minutes under RTC, unbounded while replication is down.
- Host backup, metric and sealing timers (issue #325) and the `fbx-postgres` image in the
  pilot's registry and rollout (issue #326) were moved INTO this gate by the witness's ruling
  (section 8) and are built (code and offline checks; not applied).

## 7. Attempt 6: the rehearsal under witness (2026-12-04, DL380 server 1)

Branch head d1b460ea, with every fix above: R8 by owner (`deploy/recovery/prove-accounts.sh`),
the key-revocation catch-up, the fence step waiting for the refusal. In the same run first:
`the_catch_up_revokes_a_restored_active_key_the_journal_revoked_after_the_backup` failed with the
fix reverted (red) and passed with it (green, 21 of 21 `key_fence` tests), clippy clean, the
whole workspace's tests passed. Evidence: `design-review-2026-11-18/g14-rehearsal/attempt6/`
and `g14-rehearsal-attempt6.log`; every number below re-derives with the commands in
`g14-rehearsal/WITNESS.txt`.

- Journal 92,818 records at the cut, one unbroken hash chain from seq 1; 17,040 acknowledged
  orders, 0 missing (each is an `order_accepted` record at its position, account and order id).
- Restored head `33e29ab2…:92818` equals the archive walk's end, hash included; last
  acknowledged position 92,798.
- RPO: journal 0 acknowledged records; key store and Kratos cut at record 90,103 (14:38:36.0Z),
  54.6 s before the disaster (14:39:30.6Z); catch-up appended the remaining 2,715 records.
- RTO 289.7 s to the first new order (seq 93,408, archived). R1 2.8 s, R2 170.9 s, R4 9.2 s,
  R5 45.3 s, R6 6.5 s, R7 21.7 s, R8 2.1 s, R9a 21.7 s. Load at step starts 2.18-10.54
  (restore steps 2.18-4.92).
- R8: 6 accounts, each owned by the identity recorded before the disaster and held by Kratos;
  every balance equals the archive's at the cut. Served balances 6 of 6 equal at their
  watermark; 6 of 6 sign-ins with old password and TOTP; keys 10 of 10; revoked 2 of 2 refused;
  resting orders 12 of 12; independent replay 0 failures (one vector-only check excluded).
- Fence: the old stack restarted with the old credentials was refused by the bucket, and with
  valid credentials and empty volumes it refused: "this journal has archived nothing, but the
  bucket holds segments of generation 33e29ab2…"; the bucket holds one generation before and
  after.

## 8. The witness's conditions on attempt 6 and what changed (2026-12-05)

The witness reproduced every number of attempt 6 and passed it with conditions; the gate stayed
open until these were done and attempt 7 ran.

- **P1, the runbook on the real host.** The play now installs every host file the recovery
  section names (`/opt/fbx/deploy/recovery/*.sh`, `database-backup.sh`, the backup overlay
  `compose.backup.yaml` + `compose.pilot-backup.yaml` in the unit and in both drop-ins), the
  backup, metric and sealing timers, the owner's age recipients and the pgBackRest cipher pass;
  `fbx-postgres` is the fifth image (Terraform repository, `push-images.sh`, `pilot-play.sh`,
  rollout W1 and W7, IAM check); `stack_running=false` keeps the unit and timers stopped for
  R3; every step names where it runs, its credentials, its bucket and its image.
  `check/pilot_deploy.sh` fails if a host path the runbook names is not installed.
- **P2a.** Every stop line stops: each restore step's check is a function the selftest
  (`check/recovery/rehearsal_selftest.py`, run by `check/pilot_deploy.sh`) feeds a planted
  failure, and the driver ends the restore at the first one, before serving.
- **P2b.** The fence variant: the old host's disk is kept at the disaster; after the restore the
  old stack restarts with its data and its old credentials (A), with its data and valid
  credentials (B: refused, "behind the archive"), and with empty volumes and valid credentials
  (C); an order is sent to it each time; its log lines carry timestamps compared with the first
  order of the restored stack; its journal rows past the archive head must not be in the bucket.
  The rig models IAM's `TokenIssueTime` deny by disabling the old host's own MinIO user (each
  "host" has its own records user, as each EC2 host gets its own role session); not proven until
  AWS: IAM's evaluation of `aws:TokenIssueTime` and `ec2:SourceInstanceARN`, the 6-hour life of
  instance credentials, Object Lock on AWS; and the rig's old host can still push WAL to the
  database backup repository with the shared rig key (on AWS the same R1 deny covers it).
- **P2c.** Inside the loss window (after a forced WAL switch, before the kill): a new
  registration with an account, a faucet credit and an order; a new API key; a key revocation;
  a password change. R8 reports the lost owner (`lost-owner`, prove-accounts.sh `--cut`), and the
  runbook gives exactly one answer per difference.
- **P2d.** R2 reads the whole archive: 1.8 ms a record on the rig; at the pilot's ~350,000
  records a day that is about 11 minutes per day of history (5.5 hours after 30 days). Above 30
  minutes it is replaced by the verifier's checkpoint plus a walk of the segments after it
  (runbook R2).
- **P3.** Invites come from the operator's copy, not the destroyed host; the records secret is
  per host, so nothing is rewritten after R4; the disaster time is taken before the kill;
  sign-in and key answers are kept raw (`r9-raw.json`); the replay's vector-only seal check is
  excluded and nothing else recomputes commitments: issue #331. Re-linking a lost owner:
  issue #330.

## 9. Attempts 7 and 8 (2026-12-05, DL380 server 1)

Attempt 7 ran the offline checks first (`check/pilot_deploy.sh`, push-images, compose and
rollout selftests: two pre-check runs stopped there, on the open-registration drop-in's file
order and on the snapshot role's AWS-managed policy, which the IAM check cannot judge; both
fixed) and then the rehearsal, which restored and STOPPED at R9 on its own stop line: a TOTP
user's old password answers 422 (second factor required), not the 200 the harness expected.
Serving had started at R9a; nothing after R9 ran. The expectation was corrected and the
rehearsal run again from the top.

Attempt 8 (head fc59a20d; evidence `g14-rehearsal/attempt8/`, `g14-rehearsal-attempt8.log`,
re-derivable with `g14-rehearsal/WITNESS.txt`):

- Journal 137,148 records at the cut, one hash chain from seq 1; 26,426 acknowledged orders,
  0 missing (position, account, kind and order id). Restored head equals the archive walk's
  end, hash included; last acknowledged 137,132.
- Loss window: a forced WAL switch archived segment 25, then within 4.5 s a new registration
  with an account (opened at 137,036), a faucet credit and an order (137,075), a new API key, a
  key revocation and a password change; the database cut is 136,838. R8 printed exactly one
  `lost-owner` (the new account, with its balance) and PASS for the six others; R9: the new user
  cannot sign in (400), the new key is unknown (401), the revoked key works again (200) until its
  owner revokes it again (then 401), the old password works with TOTP (aal2) and the new one
  does not (400), as the runbook's table says.
- RTO 380.7 s to the first new order (seq 137,913, archived). R1 6.1 s, R3 7.4 s, R2 228.4 s,
  R4 10.7 s, R5 49.0 s, R6 8.9 s, R7 16.7 s, R8 2.7 s, R9a 25.8 s; load 1.9-3.2 at those steps
  (other agents' runs raised it to 23-30 during the later proofs).
- Served balances 6 of 6 and R8's balances equal the archive's; replay 0 failures (one
  vector-only check excluded, issue #331); 6 of 6 sign-ins at aal2, 10 keys 200, the 2 keys
  revoked before the window 401, 12 resting orders.
- Fence, each after the restored stack's first order (22:26:58Z): A, the old host's data and
  its fenced credentials, refused by the bucket at 22:30:54Z ("Your account is disabled"); B,
  its data and valid credentials, refused at 22:32:06Z ("the database is behind the archive");
  C, empty volumes and valid credentials, refused at 22:33:14Z ("has archived nothing"). The
  order sent to it each time got no answer (not listening); its 2 journal rows past the archive
  head are not in the bucket; the bucket holds one generation before and after.

## 10. The witness's rulings on attempt 8 (2026-12-05)

**Keys and sessions after any recovery.** A key revoked inside the loss window came back. Two
rules were weighed:

- Journal every key revocation so the archive carries it (the loss window becomes empty for
  revocations). Production keys already are journaled: a revocation's reply waits for its
  record in the archive, and `Keys::catch_up` revokes a restored row the journal revoked
  (c0afd611/e70e1675). Certification keys are not, and journaling them is a record-format change.
- Suspend every key at every recovery until its owner, signed in with password and TOTP,
  confirms it (`POST /v1/keys/<id>/confirm`, which exists for region-loss recoveries).

Chosen: suspend every key (`fbx-exchange restore suspend-keys`, runbook R7b), because it closes
the hole for both phases and for every kind of key change in the window (a revocation, a scope
change, a key made after the cut) with one small statement and no format change; its cost is
that every owner re-enables their keys once. Passwords: a change lost in the window cannot be
detected, so every Kratos session ends at R7b (a session from before the disaster answers 401)
and the R9 notice tells users to change a password changed in the hour before `T_d`. Account →
API keys explains suspension and gives each suspended key a Re-enable and a Revoke action.

**R2 bounded** (runbook R7, section 19.3 C). Run R2 after catch-up and before the keys and sessions step. Reuse the bounded
start's two-segment probe and page walker (plans 1j and 1zp). `restore verify` takes the journal lease, probes the archive head and checks the latest
archive audit checkpoint against both the restored journal and its archived segment. It
compares the segments from that checkpoint through the reconciled head, or starts at genesis
without a matching checkpoint. It refuses a recorded
breach or a distance over 350,000 records, so it never walks more than 350,000 segments even at
one record per segment. The verification has 20 minutes after it takes the lease. Plan 1j P3
and P4 measured about 48 ms per segment and 7,250 segments per hour on the pilot. At that rate
the deadline allows `1,200 s / 0.048 s ≈ 25,000 segments`, or about `25,000 / 7,250 ≈ 3.4 hours`
of history. Advance the background checkpoint at each UTC hour using `ARCHIVE_WALK_EVERY`.
At the pilot rate that hour holds `350,000 / 24 ≈ 14,583 records` and the measured segment rate
estimates `7,250 × 0.048 s = 348 s` to verify it. The bounds still apply if the periodic walk was
delayed. The rig
reports the actual distance, segments and wall time for the attempt-8-sized history and a
history of at least `10 × 137,148 = 1,371,480` records.
R7 still handles the WAL gap separately: `350,000 / 86,400 × 60 ≈ 243` records at the pilot rate.

The restarted exchange runs the whole DB-to-bucket walk in the background from genesis.
The database stores the first breach and stops further starts. For a distance or time
refusal, keep the exchange stopped and run `restore audit`; once plan 1zzd S4 lands, its clean
result stands for R2 at that head, since no new checkpoint is published (plan 1zzd section 9.3). Trading can reopen after the trading stop lines pass. Require an independent
full R12 walk before the two-key rail resume. See runbook R7 for the R2 timing gate and
R12–R13 for the separate money-movement gate.

**Rig fence of the backup repository.** Each rig host has its own database backup user, and R1
disables the old host's: the old host's WAL pushes after the fence are refused, checked as no
timeline-1 WAL object newer than the fence in the repository.

## 11. Attempt 9 on DL380 server 1

Attempt 9 used `e5ba33f7`. The session ended during the first growth batch before the batch
saved client acknowledgements. Only the build, seed and backup steps completed. The last
reported journal head was 105,815, from `tail -n 1 attempt9-grow-1.log`. The original growth
process's exit code was unavailable. Check `jq -r '[.step,.rc] | @tsv' attempt9/evidence/steps.jsonl`
for the exit codes of the steps that did complete. Attempt 9 failed to complete, so attempt 10
starts on fresh volumes to account for every client acknowledgement.

A small server-1 recovery passed through R12 and stopped at the old-host order probe. The
client exited when `/v1/markets` answered 503 before it could send the order. The probe uses
the generation already recorded for R2 and sends the order directly. Keep PostgreSQL off
the records network so old and restored exchange processes have separate DNS names for their
local PostgreSQL service. The backup bucket joins its own network for both PostgreSQL clients.

Growth reached the account open-order cap in attempt 10. The last 2,000 journal rows at the
time included 1,004 `too_many_open` refusals and 819 `self_trade` refusals. The SQL is in
`fence-commands.txt` and the rows by reason are in `rig-diagnosis.log`. Growth orders now use
immediate-or-cancel, and the next batch cancels open orders left by earlier growth while
keeping the two seeded resting orders per user. The initial batch's acknowledgements stay
with the same rig.

Attempt 10's first growth command exited 1 after saving the batch. A checkout sync replaced
the Compose overlay while the old process was still using it, before the baseline measurement.
`jq -r 'select(.step == "grow") | [.journal_to,.acked] | @tsv' attempt10-interrupted/evidence/steps.jsonl`
shows 137,242 records and 21,101 acknowledged orders. The baseline was restarted on that rig
with the new checkout and the saved acknowledgements. The primary had not been destroyed.
`grep 'STEP R2.baseline' attempt10-baseline.log` reports exit 0 in 74.6 s at head 137,485.
R2 checked 8,750 segments and `137,485 - 3 = 137,482 records`.

The small run's retry proved the three exchange refusals and then failed the backup proof.
`smoke-fence-retry/evidence/fence-old-stack.log` shows pgBackRest exited 32 before any S3
request, because the probe used a relative WAL path from `/`. Run it from the PostgreSQL data
directory as PostgreSQL does. The fence still requires a storage denial and zero new timeline-1
WAL objects after R1.

The fence rerun exited 0. In `smoke-fence-wal/evidence/steps.jsonl`, use
`jq -c 'select(.step == "fence.old_stack_restarted" and .rc == 0)'` to see a direct WAL push exit
103 with a storage denial, zero post-fence timeline-1 objects, and a refusal in each of the
three modes. This small run restored 8,083 records and re-derived all 1,485 acknowledged orders
from the archive with none missing or different (`P.archive_proofs` in the same file).

## 12. Attempt 10 at full scale

The resumed primary grew to 1,373,749 records. R2 checked 22,092 records in 2,109 segments
after checkpoint 1,454,279 in 17.4 s.
See `jq -c 'select(.step == "grow.checkpoint" or .step == "R2.verify_checkpoint")'
attempt10/evidence/steps.jsonl`. R9 stopped on a transport timeout after Compose
started the services. The evidence has no R9 response file and no new test order.
The diagnostics found HTTP 401 for the old session and every one of the 106 keys
after startup. Those observations do not turn the failed R9 into a pass.

Retry transport failures on the first old-session read within its existing
30-second budget, preserving the first HTTP response as the verdict. Keep each
socket attempt short enough to retry within that budget. Stop the serving
containers if a recovery check fails after starting them. Re-run the serving
checks on the same restored cut only after verifying the original cut hash,
checking the journal for only automatic records since the cut, and proving zero
sessions and active keys.


The first R9 retry confirmed the old-session transport deadline could expire
during startup. Compose had reported running and the exchange had bound its
listener, while the HTTP handler had yet to answer. Check readiness by requiring
markets in the recovered generation and a 401 from the anonymous session
endpoint within the existing 2,400 s stack startup budget, including Compose.
Then check the old session under its original 30 s request budget. A readiness
failure and any unexpected authenticated verdict both stop recovery.

R9 then passed after 44.7 s to HTTP readiness. The first new order was accepted
and archived, all saved acknowledgements matched, and R10 completed.
The restored background walk compared 85,614 segments in 561,479 ms (561.479 s).
The harness's 61.0 s step measured only the observer's wait. R12 still
hit its 3,600 s bound. The one-off process had used over an hour of CPU
(`tail -n 6 sol3-r12-diagnosis.log`). The chain walk rescanned and cloned the
parsed prefix for each segment when looking for unreadable objects.
At 85,614 segments that is about `85,614 × 85,615 / 2 ≈ 3.66 billion` prefix
lookups. Record the first unreadable key by generation during the existing
overlap pass and consult that index at each boundary. Keep the first
unreadable-key, overlap and branch verdicts and the 3,600 s command limit.
Remove the independent walk's one-off container if the command times out.

After the prefix fix, R12 exited 0 in 348.3 s at sequence
1,509,742. `R12-check-records.txt` shows
98,404 segments, zero off-chain and `stop: end`. The delayed fence ran all
three modes, recorded no old archived rows, and saw a direct old-host WAL
push denied with exit 103. No timeline-1 WAL object appeared after the fence.
Use `jq -c 'select(.step == "after.background_walk" or .step == "R12.full_walk"
or .step == "fence.old_stack_restarted")' attempt10/evidence/steps.jsonl`
and `grep -E '^(segments|records|end|stop):' attempt10/evidence/R12-check-records.txt`.

The baseline R2 checked 137,482 records after its checkpoint in 74.6 s. The full-scale R2
checked 22,092 records after its checkpoint in 17.4 s. The last recorded client watermark was
within the recovered cut. Replay matched 211,104 independently saved client acknowledgements,
with zero missing or different. Another 37,519 batch-4 acknowledgements came from the primary
database and were checked against the archive. Batch 4 had no independently saved receipts.

Sequence 1,483,429 was the first accepted order on the replacement. The
elapsed time from disaster was 2,842.5 s, including both R9 stops and the
operator's diagnosis and retries. The uninterrupted rig recovery time remains
unmeasured at this scale. See `jq -c 'select(.step == "P.archive_proofs" or
.step == "R9a.first_new_order" or .step == "measure")' attempt10/evidence/steps.jsonl`
and the recomputation in WITNESS.txt. The final resume controller exited 0.

## 13. Attempt 11's witness and the two-stage reopening it requires (2026-12-05)

The independent witness (`g14-witness11-deepseek.txt`) reproduced attempt 11's numbers and
failed it on one code gap (its P3): a rail resume was refused only by the harness and the
runbook, never by the exchange. `crates/fbx-server/src/ledgers.rs:1898` checked only that the
rail was paused, so a two-operator `rail_resumed` reached the writer while this process had
never finished its start-up genesis audit, and while the archive might hold a prefix breach
that the bounded R2 (a suffix walk) cannot see. The runbook admitted it: "the rail command
itself does not check the R12 artifact" (`docs/pilot-runbook.md:1037`). The same run showed
trading is **not** gated on the audit either: the first order was accepted 201.96 s after the
disaster, before the background walk (`archive walk: … done in …`) finished.

Ruling: a **writer-side** refusal closes the money gap.

### 13.1 What the start-up audit reports, and where

`App::archive_walk` (`crates/fbx-api/src/http.rs:2275`) walks from genesis once at start and
then each UTC hour. `walk_once` (`http.rs:2750`) returns `(checked, expired, through)`; the
walk is **clean from genesis** exactly when it returns `Ok` with `done == true`,
`through == upto` (the acknowledged head), and `complete_prefix && expired == 0` at the final
page (`http.rs:2789-2820`). `complete_prefix` (`http.rs:2285`) starts `true` and is cleared by
any expired segment in any page, so it carries the whole prefix's verdict in-process. A
**breach** (`page.breach`) goes to the writer's `note_walk`. The writer places a local
`archive-breach` marker before attempting to record the breach under its PostgreSQL lease,
then stops. `Archiver::reconcile` refuses subsequent starts when `archive_walk.breach` is
set. The local marker also blocks resumes after a failed database write, even when a later
startup audit finishes cleanly. The independent R12 full walk must pass before an operator
removes the marker using the runbook.

The writer can tell whether this process completed a clean genesis audit. That verdict lives
in the writer for the active generation. The database reporting mark `through` can advance
across expired segments, so the writer derives its verdict from the pages read during this
process.

### 13.2 The design: a writer-side gate, carried like the existing latches

The writer owns the startup audit state. The background task sends the pages it actually
walked to the writer over its existing `NoteWalk` service command. The writer counts contiguous
pages from genesis, discards progress across an expired segment, and marks the audit clean only
when the last page reaches the walk's acknowledged head in the writer's generation. A database
reporting mark can suppress a duplicate write of the mark. It cannot stand in for any page.
The writer's existing stop latch handles a breach. PostgreSQL refuses later starts on a
recorded breach, and the local marker independently keeps resumes blocked. Command
serialization gives the audit verdict and the resume one ordering at the writer.

`Writer::pilot_inventory` checks the process-local audit before applying a mainnet
`rail_resumed`. The typed refusal leaves the rail paused and writes no record.

**Why no new journal record kind and no format change.** A mainnet journal's format is frozen
before launch (`specs/001c-record-format-2.md:74`). This is a writer-side refusal of a record
the journal already has (`rail_resumed`, spec 1c section 4); the record is unchanged.

**Why replay cannot re-prove it, and why that is acceptable.** The journal holds the signed
`rail_resumed`. It has no record of the writer's startup audit state. Replay verifies the two
operator signatures and restores the recorded rail flags. Operators sign after reading the R12
evidence, and the live writer independently requires its own clean audit before accepting a
new resume. A restart begins with the live resume gate closed. The rails are closed in a
recovery because the restored exchange refuses to serve until every rail of its journal is
paused (section 17), and a pause holds until a two-key `rail_resumed`.

**Trading is not gated by this latch** (ruling 2, section 14): the writer gate stops only
`rail_resumed`. Orders keep trading after the bounded R2.

### 13.3 Tests (failing first)

1. A resume before the audit completes is refused, plain words, nothing written.
2. After a clean audit completes in the process, the same resume is accepted.
3. A planted prefix breach latches the writer and refuses every start, and the resume stays
   refused across a restart.
4. Trading requests (a place, a cancel) are unaffected by the gate at every stage above.

### 13.4 Plan choices where this section meets the code

The brief's rule: where the plan is ambiguous or meets the code differently, choose the reading
that cannot lose or strand money and record it here.

- **"Money must not move" is narrowed to what leaves or enters as money.** It covers a
  `rail_resumed` (which releases deposits, withdrawals, sweeps, top-ups and prepares on a rail)
  and leaves orders alone (section 14). It also covers nothing about a deposit or withdrawal
  cancel already in flight: refusing a resume never strands a hold, because the rails stay
  paused and the holds stay put until the audit passes.
- **"This process has not yet seen its start-up genesis audit complete cleanly" is in-memory,
  not durable.** A durable "completed cleanly" bit would let a stale completion from a previous
  process satisfy the gate after a restart, which is exactly the state the witness found
  unproven; the in-memory latch cannot. A restart therefore starts with the resume refused
  until its own walk completes. The cost (a resume delayed by one genesis walk per process) is
  the safe side, and re-walking is what the R12 step asks for anyway.
- **The latch is armed only by a `test-util`-independent path.** The gate uses the walk result
  the process actually computed; it never trusts a fixed setting, so a build cannot be started
  "already audited".

- **One writer owns the audit and stop state.** Passing each fresh verdict through the existing
  service command keeps the ordering of a breach and a new resume in the same task. The database
  reporting mark may be ahead of a startup page after a restart. That page still reaches the
  writer, and the database mark stays monotone. A checkpoint upload is a separate operation
  after the full read and its verdict.
- **Exercise the restored writer in the rehearsal.** The rig builds with `test-util` and adds
  a route to the restored exchange's mTLS operator listener. The harness holds the existing
  `FBX_TEST_PAUSE=archive_walk:<fifo>` hook, submits the signed fixture, and requires the
  writer's pending-audit refusal before releasing the hook. The mainnet HTTP fixture verifies
  that the same request is accepted after the real background walk and stays refused after a
  breach.
- **Persist the marker using the repository's file and directory sync pattern.** The
  verifier checkpoint already uses both syncs. The marker needs the directory flush to
  persist its name and uses create-only semantics to keep the first report.
  [Rust File](https://doc.rust-lang.org/std/fs/struct.File.html),
  [Linux fsync](https://man7.org/linux/man-pages/man2/fsync.2.html).
- **Mutation checks for the new money transition.** The gate test
  `recovery_rail_gate_refuses_a_forged_head_checkpoint_until_genesis_is_audited` must fail
  if a resume bypasses the gate, the writer starts with an audited generation, or a clean
  genesis walk never arms the gate. The test
  `recovery_rail_gate_stays_closed_after_a_planted_prefix_breach_and_restart` must fail
  if reconciliation ignores the durable breach.

## 14. Accepted design: trading reopens before the full audit; money does not

Ruling on attempt 11: **trading** reopens after the bounded check R2 (runbook R7, `fbx-exchange restore
verify`, 20 minutes / 350,000 records), before the full genesis audit finishes. **Deposits
and withdrawals do not**: they wait for the writer gate of section 13, and the recovery pause of
section 17 keeps every rail paused until the two-key `rail_resumed`.

Worst case until the full audit ends: **orders may trade on a ledger whose early history is
unverified.** No money can leave. A breach latches the writer and stops trading. This is a
deliberate, recorded trade-off: the alternative — no trading until genesis is walked — costs
the RTO by the full walk time (attempt 10: 348.3 s at 1,509,742 records; about 40 minutes at
30 days and 121 minutes at 90 days of the pilot's planning rate), and the money gate does not
need it.

## 15. Known limitation: unauthenticated checkpoints (ruling 3)

A checkpoint object in the archive bucket (`audit-checkpoints/<gen>/<u64::MAX−verified_at>`,
`store.rs:41-51`) is authenticated **only by its hash link to the previous object**
(`store.rs:421-429`): there is no signature and no key. A principal able to **add** objects to
the archive bucket can therefore add a self-consistent forged NEWER checkpoint naming the
journal head (a smaller key sorts first, `store.rs:392-401`), and R2 (`restore::verify`,
`restore.rs:56-57`) trusts it without checking the prefix, so R2 checks nothing.

- **Who can exploit it:** the exchange host's **archive write role** — the same role that
  already puts segments. It is not an outside attacker who cannot write the bucket.
- **What it gains them:** under rulings 1 and 2 it can only **reopen trading early** (a forged
  checkpoint makes R2 pass so trading starts before the full audit); it **cannot release
  money**, because a rail resume still needs this process's clean genesis audit (section 13)
  and two operator signatures.
- **What is required before any tester's money (Scope T):** **signed checkpoints**, written by
  the separate verifier of spec 1n, so a checkpoint is bound to a key the host does not hold.
  That is not built here; it is listed in the runbook's "not yet true" section. The rig test
  in `crates/fbx-io/tests/bounded_start.rs` records today's behaviour: a self-consistent
  forged newer checkpoint makes R2 pass, the genesis audit still walks everything, and a rail
  resume stays refused until that audit completes.

## 16. Rig evidence for Object Lock (ruling 4)

The rehearsal records and proves the bucket's object-lock configuration and tests an overwrite
and a delete of an existing checkpoint object and of an archive segment. Both results are
saved in the harness's evidence (`object-lock.json`), and a refusal that MinIO cannot enforce
is marked unproven until AWS. Ruling: if MinIO in the rig cannot enforce it, say so plainly.


The rig uses the pinned AWS CLI's S3 API calls for the configuration and object operations.
The option check, `docker run --rm public.ecr.aws/aws-cli/aws-cli:2.22.0 s3api put-object
--generate-cli-skeleton`, shows `IfNoneMatch`. AWS documents
[version retention and delete markers](https://docs.aws.amazon.com/us_en/AmazonS3/latest/userguide/object-lock.html)
and [create-only writes](https://docs.aws.amazon.com/us_en/AmazonS3/latest/userguide/conditional-writes.html).
For each object the harness records the existing version and compliance deadline. It attempts a
create-only overwrite and an unconditioned overwrite as the rig exchange role, a version-specific
delete as the rig bucket administrator, and a key delete as the rig exchange role. The overwrite
attempts send the original bytes, so a MinIO that allows a new version cannot alter the ledger
used by the rest of the rehearsal. AWS policy enforcement remains to be demonstrated on AWS.

## 17. The recovery pause: a restored exchange refuses to serve until every rail is paused

Witness finding on attempt 13 (2026-12-07): nothing paused the rails in disasters D1 and D2
(same generation). The earlier text said spec 1m's recovery pause did it, but the only
automatic pause is the region-loss one, and region loss is not built. A restored exchange could
have served with deposits and withdrawals running.

**Decision: a start refusal, not a journaled pause (option b).** Option (a), the recovery
start journaling its own `rail_paused`, needs a pause cause that is no operator's. The grammar
allows five causes, `node`, `operator`, `provider`, `uncertain_send` and `usdt_check`
(`crates/fbx-journal/src/custody_kinds/pilot.rs`, `check_specific`); each names a custody or
operator event, and none says "the exchange was restored". A sixth value changes a record's
grammar, and a mainnet journal's format is frozen before launch
(`specs/001c-record-format-2.md:74`). Using `operator` with no signature would put a pause in
the journal that no operator made. Option (b) writes nothing to the journal.

**How a recovery start is recognised.** `fbx-exchange restore check`, `catch-up`, `verify`,
`audit` and `suspend-keys` each write the marker `recovery-pending` in the exchange's data
directory (`FBX_DATA_DIR`, the `exchange-data` volume) before they read anything. Every
recovery runs `restore check` (R6), so a start after a restore finds the marker. A start that
finds it:

1. on a journal without pausable rails (a certification journal, or any journal that is not a
   pilot-rules journal) removes the marker and serves, as before;
2. on a pilot-rules journal answers every public request with the typed 503 `recovering`
   (`outcome: not_applied`, `Retry-After`) while any rail of the journal has no live pause, and
   serves the operator listener meanwhile, so the operator can pause each rail with ONE key
   (`fbx-operator pause`, plan 1zq). When every rail has a live pause it removes the marker
   (and refuses to open if it cannot) and opens;
3. refuses to start, saying why, when the marker stands, the journal has rails and no operator
   listener is set, because nothing could ever open it.

The gate is `crates/fbx-api/src/recovery.rs`; `main.rs` guards the public router with it.
The marker is a local file and never a record, so a restart after the exchange opened does not
gate again, and a resume after R12 is a plain two-key `rail_resumed`.

**Tests (failing first).** In-process (`tests/http.rs`): the gate answers 503 `recovering`
while any of the vector journal's three rails runs, opens after the third one-key pause and
removes the marker; it changes nothing without a marker, without rails, and refuses a start with
no operator listener. Real binary (`tests/binary.rs`): every restore step writes the marker and
a malformed one does not; a mainnet journal restarted with the marker answers 503 `recovering`,
takes three one-key pauses through the operator listener over mutual TLS, serves and removes the
marker, and serves after a restart; a certification journal serves and loses the marker.

**Rig proof.** The rig's main journal is a certification journal, so it shows only that
certification is unaffected: the marker is there after `restore catch-up` (`R6.recovery_marked`)
and gone after the restored exchange serves (R9). The rails drill (`phase rails`,
`check/recovery/rails.py`) restores a pilot-rules journal (the first 28 records of the mainnet
vector journal, its published test operator keys held by an `ssh-agent` the harness starts) in a
stack of its own and runs: `restore check`, `catch-up` and `check` end level and mark the volume;
the public route answers `recovering` while the operator listener answers; three `fbx-operator
pause` calls with one key each; the exchange serves and the marker goes; a two-key
`fbx-operator` resume sent while the startup audit is held is refused (409, plain reason); R12 passes;
after the audit the two-key resume is accepted; a planted archive breach with the database's
recording right revoked leaves the breach marker and no database latch; after a clean audit the
resume is refused because of the marker; the documented removal step, a clean audit and a resume
accepted.

**Unproven until AWS.** The drill replays a test journal; a real mainnet journal's operators,
the IAM fence, and a real two-key ceremony on separate devices are not exercised.


## 18. Witness 15's findings: the gate covers every listener, R4 marks first (plan, 2026-12-08)

Witness 15 (`g14-witness15-opus.txt`) failed head 14b911ca on one P1 and four P2s. This section is
the plan for each ruling (A-H). Tests are written first and must fail on 14b911ca.

**A. The gate closes every listener, not only the public one (P1).** While the marker holds on a
pilot-rules journal and a rail runs, every request on every listener answers the typed 503
`recovering`, except the routes listed here as open. The routes come from the routers themselves
(`internal::custody_calls()`, `operator_calls()`, `verifier_calls()`), so a route added later is
closed by default.

| Listener | Open while recovering | Why |
| --- | --- | --- |
| public | `GET /v1/live` (200, `state: recovering`) | read-only liveness (F) |
| custody | `GET /v1/live` | read-only liveness. Every custody call, `credit`, `authorize`, `broadcast`, `sent`, `withdrawals`, `prepared`, `completed`, `failed`, `cut`, `lease`, `rail_pause` and the rest, is closed: each one either changes the journal or feeds a send. The custody service's own `rail_pause` is closed too: the recovery pause is the operator's, one key per rail (section 17), so nothing else can open the gate. |
| operator | `GET /v1/live`, `GET /operator/v1/identity`, `POST /operator/v1/pilot/rail_paused` | the pin read and the one-key pause are the only way to open the gate. `rail_resumed`, `suspense_credit`, `house_adjust`, `limits_change` and every other operator call are closed until the gate opens. |
| verifier | `GET /v1/live` | the verifier's publication can wait for the gate; nothing in recovery needs it. |

`/v1/status` is closed on every listener: it would say `serving` while every other route is closed.

Tests: in-process (`tests/http.rs`), every route each router lists answers 503 `recovering` while
the gate holds, except the open ones above, and passes the gate after the last pause. Real binary
(`tests/binary.rs`), the restored mainnet journal's custody listener answers `GET
/internal/v1/withdrawals` 503 `recovering` before the pauses and 200 after them. Rig: the rails
drill calls the custody listener with the custody client certificate before and after the pauses
(`rails.custody_refused_while_recovering`, `rails.custody_served_after_the_pauses`), each with a
planted failure in `rehearsal_selftest.py`.

Runbook R9: keep custody stopped is a command with a check, before the start command: on the
custody host `sudo systemctl disable --now fbx-custody`, then `systemctl is-active fbx-custody`
prints `inactive` and `systemctl is-enabled fbx-custody` prints `disabled`; stop otherwise. R13
starts it again after the two-key resume.

**B. R4 marks the data volume before pgBackRest changes anything (P2).** A new subcommand
`fbx-exchange restore mark` writes the marker and nothing else (it needs only `FBX_DATA_DIR`).
`restore-database.sh` runs it through the stack's own `exchange` service after its refusals (stack
running, volume present) and before `pgbackrest restore`; a failed mark ends the script with
nothing restored. Tests: the binary writes the marker with no database and exits 0; a shell
selftest (`check/recovery/restore_database_selftest.sh`, with `docker` replaced by a recorder on
`PATH`) shows the mark comes before `pgbackrest` and that a failed mark stops the script before
it; the rig checks the marker in the new volume right after R4 (`R4.recovery_marked`), before R6
writes it again.

**C. No silent fallback for a pilot-rules journal (P2).** `serve` reads the launch record before
the lease (as the backup-position check does) and refuses to start, naming `FBX_DATA_DIR`, when
the journal is pilot-rules (`Custody::is_pilot_rules`: mainnet or rehearsal) and `FBX_DATA_DIR`
is unset. A certification journal keeps the fallback to the master key's directory. The `restore`
subcommands require `FBX_DATA_DIR` for every journal: they write the marker before they read
anything, so they cannot know the journal's kind, and a marker written elsewhere than where the
restored exchange looks would let it serve ungated. This is stricter than the ruling ("may keep
the fallback") on purpose. Tests (binary): a mainnet journal without `FBX_DATA_DIR` exits naming
it before it writes, and a certification journal without it serves; a restore step without it
exits 2 naming it and marks nothing. The fixture helper `exchange_on_records` now sets
`FBX_DATA_DIR` to the directory the master key is in, which is the directory the fallback chose,
so every other fixture test runs as before.

**D. R2 gives the start for a restored real-money exchange (P2).** R2 runs the same plays the
host was deployed with, with `stack_running=false`: the base play, then, for a journal with rails,
the custody overlay (`overlay=custody`) with the deployed leaf-key lists, recomputed from the
client certificates. `FBX_PILOT_PHASE` is the phase the host ran (`production` for real money).
Expected: the unit's drop-in `custody-listeners.conf` names `compose.pilot-custody.yaml`, and
`/opt/fbx/custody.env` holds the two lists. R4-R8 keep `FBX_COMPOSE` without the custody file (the
restore steps open no listener); R9 starts the unit, which carries the overlay.

**E. The drill goes through the real restore path, with the production image (P2 evidence).**
The main rig journal stays a certification journal: the binary refuses to launch a pilot-rules
journal (`launch_terms.rs`: a mainnet launch is the ceremony's, spec 1p, not built), and a
pilot-rules journal refuses the faucet (`book.rs`, "the faucet is unavailable on mainnet"), which
is how the rig's users get the funds that grow it to 150,000 records. So the rails drill becomes a
second, small disaster on a pilot-rules journal: the vector journal's 28 lines (published test
operator keys) in a full stack of the main rig's compose files with the custody overlay's
listeners, its own records bucket in the rig's S3 and its own pgBackRest path in the rig's backup
bucket. A full backup, the exchange runs (it journals the scheduled times since the vector's
launch, thousands of records, archived), then the stack, its volumes and its secrets are lost.
The restore runs the main run's steps: R1 fence (the drill's records and backup users disabled),
R3 unseal by name, R4 `restore-database.sh` (marks first), R5, R6 check/catch-up/check (catch-up
now appends the archived records the backup missed), R7 verify, R8 suspend-keys, then R9: the
start answers `recovering` on the public and custody listeners, three one-key pauses by
`fbx-operator`, the exchange opens, custody is served. Then the early resume refused, R12, the
two-key resume accepted, and the breach-marker steps, as before. The drill's RTO is measured
from its disaster to the public routes serving after the last pause, with the pause step reported
on its own; the main run's RTO plus that pause step is reported as the estimate for a large
pilot-rules journal.

Images: both runs build the exchange from the production `Dockerfile` (which fails if the binary
holds a test hook, `check/production_binary.sh`). One step needs a test build: the early resume
must arrive while the startup audit still runs, and on a small journal the audit ends in
milliseconds, so `rails.early_resume_refused` and `rails.two_key_resume_accepted` run a
`test-util` image with `FBX_TEST_PAUSE=archive_walk:<fifo>` (`check/recovery/exchange.Dockerfile`,
`rails.held.compose.yaml`). Other rig stand-ins, none of them in the binary: the trusted `chronyc`
fixture (the rig has no NTP source the exchange trusts), MinIO for S3, and the vector journal
loaded with `fbx_append`.

**F. Small corrections (P3).** `recovery.rs` names section 17. The runbook says that any
`restore` subcommand run against a live exchange's data volume makes its next start wait for the
rail pauses. The recovering answer is built by one helper, `unavailable::refused(State)`, also used
by `holding()`, with a new `State::Recovering`. Health while recovering: `GET /v1/live` answers
200 `{"state":"recovering"}` on every listener (the process is alive: a monitor must not restart
it), and `GET /v1/status` answers 503 `recovering` (it is not ready). The runbook's R9 and
`openapi.json` say so; the deploy's readiness check (`/v1/markets` 200, W8) is not met until the
pauses, and R9's own readiness loop waits for it.

**G. The `exchange-data` volume in a deploy check (condition 5).** `pilot-wipe.sh` already runs
for real in `check/pilot_play.py` check 3.7: a privileged Debian host with its own `dockerd`, both
volumes created, the wipe run, both gone (only `systemctl` is a recorder there, as the test host
has no `fbx-pilot` unit). `pilot-rollout.sh`'s host probe was a here-document sent over SSH, so
only the selftest's fake ran it. It moves to `deploy/aws/pilot-host-state.sh`, which the rollout
sends the same way (`sh -s`); check 3.7 runs that file on the test host before the wipe (`fbx_exchange-data=true`) and after it (`false`). What still needs AWS: the
rollout's SSH and the real host's unit.

**H.** `openapi.json` states `recovering` for `/v1/status` and `/v1/live`;
`check/openapi_check.py` and its selftest pass.

**Build-or-buy.** Nothing here is a new capability: an allow-list in an axum middleware
([axum middleware](https://docs.rs/axum/latest/axum/middleware/index.html)), a subcommand on the
existing marker, and moving a shell probe into a file.

## 19. The procedure as reviewed scripts (plan, 2026-12-23)

Status: plan. Class A: it recovers a money system, and a wrong step destroys or forks it. Nothing
here touches AWS or the pilot; every script is proven with stand-in tools, as
`check/pilot_rollout_selftest.py` proves `deploy/aws/pilot-rollout.sh`.

### 19.1 What an audit found, checked on main 1e088cd3

| Step | Gap | Checked by |
| --- | --- | --- |
| R1 | The fence is hand-run AWS CLI: an association id to paste and the pilot account typed into an ARN | `grep -n 'arn:aws:ec2:us-east-1:688090942172' docs/pilot-runbook.md` (one line, in R1) |
| R2 | `pilot-tf.sh plan -replace=aws_instance.exchange` with a typed AMI, the plan read by eye, leaf-key digests computed by hand. **It cannot work**: `aws_instance.exchange` has `lifecycle { prevent_destroy = true }` (`deploy/aws/terraform/pilot/main.tf`), and Terraform refuses any plan that destroys such a resource, a `-replace` included | spike below |
| R4-R8 | The commands exist; their stop lines are judged by eye on the host. Only `check/recovery/rehearsal.py` checks them, on the rig | runbook R4-R8 |
| R8 | The witness compares the owners with "the list kept before the disaster"; nothing makes that list | `grep -rn owners deploy/` finds only `prove-accounts.sh`'s own query |
| R11 | `~/.config/fbx/recovery-allowed-signers` (runbook R11) exists nowhere; this plan (3.7, 3.10, 4) and the runbook's operator keys step 3 name `deploy/recovery/allowed_signers`, which is absent | `ls deploy/recovery/allowed_signers` fails |
| all | `check/production_binary.sh` refuses three test hooks, not `fbx-recover-at` | `grep -n marker check/production_binary.sh` |

**The R2 spike** (Terraform 1.9.8, the version CI pins; a local state with two `terraform_data`
resources, the first with `prevent_destroy`, the second taking its id, as `aws_eip.exchange` takes
the instance's): `terraform plan -replace=terraform_data.exchange` ended with "Resource
terraform_data.exchange has lifecycle.prevent_destroy set, but the plan calls for this resource
to be destroyed". After `terraform state rm terraform_data.exchange`, `terraform show -json` of the
next plan gave exactly `terraform_data.eip ["update"]` and `terraform_data.exchange ["create"]`
(format version 1.2).

### 19.2 Build or buy (searched 2026-12-23)

- Plan checking: OPA/Conftest policies and HCP Terraform's policy sets read the same
  `terraform show -json` output and allow-list `resource_changes[].change.actions`
  ([OPA Terraform](https://openpolicyagent.org/docs/terraform),
  [JSON format](https://developer.hashicorp.com/terraform/internals/json-format)). Chosen: the
  documented JSON format checked by a short Python function against one exact set of changes;
  OPA would add a tool the repo does not pin for one rule.
- Leaving a protected resource: HashiCorp prefers a `removed` block to `terraform state rm`
  ([state rm](https://developer.hashicorp.com/terraform/language/state/remove)). A `removed`
  block is a code change to the module for one recovery; `state rm` changes only the state, and
  the script records the resource first.
- Signatures: `ssh-keygen -Y verify` and `-Y find-principals` with an `allowed_signers` file (its
  `namespaces=` and `valid-before=` options), the scheme section 3.11 already names. Spike (OpenSSH
  9.6): a good signature prints `Good "fbx-recovery" signature for <principal> with ED25519 key
  SHA256:<fingerprint>`; an expired key prints `key has expired` and exits 255; an unknown key
  `No principal matched.`, 255; a wrong namespace `namespace does not match`, 255.
- Stop lines: the rehearsal's own verifier functions, moved into a module both use (19.4).
- Nothing new is hand-rolled where a tool exists: AWS CLI, Terraform, pgBackRest, `age`,
  `ssh-keygen` and Docker do the work; the scripts order the calls, record them and refuse.

### 19.3 Decisions on the contradictions

Review round 1 changed D (no tag; the fence is refused across recoveries), E (the signers come from the
release commit) and F (every list version R1 fetched, with journal heads); 19.7 says how.

- **A. Section 3.7's `rebuild` and `new-generation`.** The code has neither (`RESTORE_USAGE` in
  `crates/fbx-api/src/main.rs`: `check | catch-up | verify | audit | suspend-keys | mark | replay`).
  A rebuild is `restore catch-up` on an empty journal (test
  `catch_up_rebuilds_an_empty_journal_from_the_archive_alone`). `new-generation` is region loss,
  issue #324, and stays outside this gate (section 6). Section 4's table is the tool as built.
- **B. Section 3.4 steps 3-4 (fresh secrets, role passwords reset) against section 4 and runbook
  R2-R3 (the whole sealed directory restored, no reset).** Not decided here: whether a host loss
  rotates the secrets that protect no stored data is a safety question for the owner. The scripts
  follow the procedure as rehearsed (section 4, attempts 6-10): R3 restores the whole sealed
  directory. Recommendation: keep that for D1 and D2 with no sign of compromise (sessions end and
  keys are suspended at R8 either way); treat a suspected compromise of the host as a separate
  procedure that also rotates `csrf_key`, the Kratos cookie key and the role passwords.
- **C. "R2".** The runbook's numbers are the procedure's: R1 fence, R2 new host, R3 unseal, R4
  database, R5 PostgreSQL, R6 catch-up, R7 bounded verify, R8 keys, sessions and owners, R9
  start, R10 backups, R11 approvals, R12 full walk, R13 resume, R14 old host. Where sections 10,
  13, 14 and 15 say "R2" for the bounded verification, read runbook R7 (`restore verify`);
  sections 5-12 record attempts in the numbering of their day and stay as written. The rehearsal's
  step records already use runbook numbers; its verifier names (`verify_r2`, `verify_r4` ...) are
  older and stay as aliases.
- **D. R2 leaves the old instance outside Terraform instead of replacing it.** `prevent_destroy`
  stays. The script records the state's `aws_instance.exchange` (its id must be the fenced
  instance), removes it from the state, and applies only a plan of exactly `aws_instance.exchange`
  created and `aws_eip.exchange` updated with its address kept. The old instance stays stopped,
  fenced and whole for evidence in every disaster; R14 terminates it after the owner's decision.
  The new instance uses the AMI the old one ran (R1 records its `ImageId`), not a typed one.
- **E. One signers file: `deploy/recovery/allowed_signers`** in the repository, so the deployed
  commit fixes who may approve and a change to it is reviewed. It is committed empty: the owner
  adds two lines (`<principal> namespaces="fbx-recovery" ssh-ed25519 <key>`); no key is invented
  or committed by an agent. The runbook's `~/.config/fbx/recovery-allowed-signers` goes.
- **F. The owners list kept before the disaster.** `fbx-seal-secrets.service` (daily, 04:00 UTC)
  also runs `snapshot-owners.sh`: every `account` row (account, identity, state) read from the
  identity database, put as `owners/<host>-<time>.json` in the database backup bucket (Object Lock
  COMPLIANCE, the host may not delete a version), with `--checksum-algorithm SHA256`, holding the
  sha256 of its own owners list. R1 names the old host's newest list; R8 fetches it and refuses a
  missing list, another host's list, or a list whose digest does not match. A list is compared
  whatever its age, and the result names its time. R8 then stops on any account listed before the
  disaster that now has another owner, or
  that the restored journal and key store no longer know; an account opened after the list is
  reported unlisted, one listed but opened after the database cut is reported as a lost owner whose
  identity is known.
- **G. `fbx-recover-at` never ships.** Three checks: `check/production_binary.sh` refuses a binary
  holding the name (the production Docker build runs it); `recover.sh` refuses to run when the
  exchange image it would use holds a file of that name (`docker export` listing) or when any
  recovery script in its own directory calls it.

### 19.4 The scripts

| Step | Script (runs on) | Inputs | Refuses | Records |
| --- | --- | --- | --- | --- |
| R1 | `deploy/recovery/fence.sh <recovery id> D1\|D2 [--instance <id>] [--host <name>] [--after <earlier id>] [--compromise-suspected]` (operator) | the instance id from Terraform's output or `--instance`; `--host` for a terminated or gone instance | credentials of another account; an instance not found in us-east-1 (unless `--host` names a gone one) or not named `fbx-pilot-exchange`; a profile whose role is not a writer role; **a `recovery-fence` holding another recovery's fence unless `--after` names the newest one and the instance launched after it; the same recovery fencing another instance; statements it did not write**; a second fence after the first passed; any failed call; an instance that does not reach `stopped` | the instance, its profile and associations, each role's earlier policy before the change, what it keeps and adds, the fence time from AWS's clock (STS `Date`) and the local clock, both policies as read back, the seal key, every owners list version of the fenced host (fetched, with digests, in `R1-owners.json`) |
| R2 | `deploy/recovery/new-host.sh <recovery id> <deployed commit> certification\|production [--ami <ami>] [--no-owners-list <sig> <sig>] [<custody client cert> <operator 1 cert> <operator 2 cert>]` (operator) | R1's record, a clean checkout of the commit | no passed R1; R1 with no seal or a suspected compromise; a checkout not at the commit or not clean (before `state rm` and again before the apply); no owners list without two signed approvals; an AMI that no longer exists (before `state rm`); a state entry that is not the fenced instance; a plan that is not only the instance created and the address moved to it (19.7); a plan changed between its check and the apply; a new instance id equal to the old; operator or custody certificates sharing a key; the new host not ready | the state entry before `state rm`, `removing`/`removed` and `applying`/`applied` around each change and their reconciliation on a re-run, the plan JSON and its digest, the D2 snapshot id before the wait, the old pinned host key, the host checks, `r2.json` and the owners lists copied to the host with their digests checked there |
| R4-R8 | `/opt/fbx/deploy/recovery/recover.sh <recovery id> run [<restore target> [<repo time>]] \| retry <step> <what was done> \| status` (new host) | R2's `r2.json` and owners lists, R3's secrets, `FBX_COMPOSE` | a host that is not R2's instance (instance metadata) or has no `r2.json` for this id; an image or script holding `fbx-recover-at`; R3 not done; a one-off container still running; a second run holding the lock; inputs that differ from the first run's; a step whose earlier attempt stopped, never ended or was cut off in the record, unless `retry` names it; a step before its predecessors passed; an existing database volume at R4; a volume other than R4's later; every stop line of R4-R8 | each command's output and sha256, each step's begin, pass or stop (fsynced, under a lock), the volume's creation time, the cut, `H_archive`, the session count before truncating |
| R8 list | `deploy/recovery/snapshot-owners.sh <bucket>` (host, daily) | the running stack | an unreadable journal or identity database | the key, owner count, journal head and digest; an empty key store writes an empty list |
| R9, R11, no list | `deploy/recovery/verify-approvals.sh <recovery id> r9-signoff\|r11-reopen\|no-owners-list [--steps <file>] (--print \| <sig> <sig>)` (operator) | the operator's record, the host's `steps.jsonl`, `allowed_signers` at R2's commit | a statement that cannot be rebuilt (missing R1/R2, steps not all passed); a checkout not at R2's commit or not clean; fewer than two signatures or keys; a key or principal listed twice; a wildcard principal; any option but the namespace and validity; an unknown or expired key; a signature over another statement; two signatures by one key | prints the statement and both principals and fingerprints |

`deploy/recovery/stoplines.py` holds the stop lines R4-R8 judge: the functions the rehearsal
had (`check/recovery/rehearsal.py` now imports them under its old names), so the rig and the host
apply one definition. `recover.py` (run by `recover.sh`) adds only what the harness did not check:
`restore check` exits 0 or 3 with `level` or `behind`, `catch-up` says `level`, the final `check`
is level with the same head, and the owners list comparison (`owners.py`). The waits are the
runbook's own: PostgreSQL leaves recovery within 600 s; the script may be told a shorter bound,
never a longer one. Nothing is retried. Each script fails hard on a missing tool or input.

The play installs `recover.sh`, `recover.py`, `stoplines.py`, `owners.py` and
`snapshot-owners.sh` in `/opt/fbx/deploy/recovery`. `fence.sh`, `new-host.sh`,
`verify-approvals.sh` and `allowed_signers` stay in the operator's checkout of the deployed
commit; `check/pilot_deploy.sh` accepts exactly those four checkout paths in the runbook's
recovery section and still refuses any other.

### 19.5 Tests (failing first): `check/recovery_scripts_selftest.py`

The cases below are round 0's; round 1 added one or more for each finding in 19.7.

Stand-in `aws`, `terraform` (through `pilot-tf.sh`'s stub), `ssh`, `docker`, `host-key.sh` and
`pilot-play.sh` on `PATH`, recording every call, as the rollout selftest does; real `ssh-keygen`
with keys made in a temporary directory. For each script a valid control, then plants:

- fence: another account; the instance missing in us-east-1 (every EC2 call names the region even
  with `AWS_REGION=us-west-2` set); an instance with another name tag; no seal (nothing written);
  a refused policy write; an instance that never stops; a second run after a pass (no second
  policy); the ARN built from the verified account.
- new host: no R1; a state entry for another instance (no `state rm`); a plan with one extra
  change, a deletion, or an address change (no apply); the same instance id after apply; one key
  in both operator certificates; the unit enabled on the new host.
- recover: `fbx-recover-at` in the image's file list; a recovery script calling it; R3 not done;
  each stop line failing (restore not reported, PostgreSQL staying in recovery, catch-up head not
  the final check's, a verify head that differs, sessions left, a `FAIL` from prove-accounts);
  resume after a failed step (refused; `retry` runs that step and skips the passed ones); an
  interrupted step; changed inputs; a missing owners list, a list from another host, a list
  whose digest is wrong, an owner who changed.
- approvals: one signature; two by one key; one key under two principals; an expired key; an
  unknown key; a changed evidence file; an empty signers file.
- `production_binary.sh`: a binary holding `fbx-recover-at` (its selftest's marker list).

The wrong-build table (each guard removed, the case that turns red) is in the PR.

### 19.6 Unproven until the rig or AWS

The selftests prove the scripts' order, records and refusals against stand-ins that behave as the
documented tools do in the cases that matter here (19.7). Only a real run can prove:

- a rehearsal that drives `recover.sh` itself on the rig instead of the harness's own calls (the
  stop lines are shared, the driver is not);
- IAM's evaluation of the fence policy (`aws:TokenIssueTime`, `ec2:SourceInstanceARN`), read-after-
  write of the policy, and the 6-hour instance credentials;
- `state rm`, `terraform show -json` of the real module's plan (whether the AWS provider marks the
  Elastic IP's moving attributes unknown exactly as 19.7 allows, or something else) and the apply;
- the real shapes of a terminated and a gone instance in `describe-instances`, and `stop --force`;
- `host-key.sh` pinning the new host from its console, and the plays on a fresh host;
- the instance metadata service's answer on the new host, and `docker export` of the real image;
- the owners lists under real Object Lock: `list-object-versions`, `get-object --version-id
  --checksum-mode ENABLED`, and the daily unit on the host;
- the owner's two real keys in `allowed_signers` and a two-person signing.

Round 2 adds, each with the command the rehearsal runs (account 688090942172, us-east-1):

- the profile gone after the disassociation:
  `aws ec2 describe-instances --instance-ids <old> --query 'Reservations[0].Instances[0].IamInstanceProfile'` prints `null`;
- a terminated instance's shape and its Elastic IP:
  `aws ec2 terminate-instances --instance-ids <scratch>`, then within the hour
  `aws ec2 describe-instances --instance-ids <scratch> --query 'Reservations[0].Instances[0].[PrivateDnsName,IamInstanceProfile,BlockDeviceMappings]'`
  and `aws ec2 describe-addresses --public-ips <eip> --query 'Addresses[0].InstanceId'` (expected empty);
- the plan after `state rm` for a terminated host: `bash deploy/aws/pilot-tf.sh plan -var exchange_ami=<ami>` then
  `jq '.resource_changes[] | select(.address=="aws_eip.exchange") | .change' <(terraform show -json <copy>)`;
- the Elastic IP's expression resolving to the new instance: after apply,
  `aws ec2 describe-addresses --public-ips <eip> --query 'Addresses[0].InstanceId'` equals `terraform output -raw exchange_instance_id`;
- IAM's size accounting: `aws iam put-role-policy` of a document just over the aggregate fails with `LimitExceeded`;
- `DateLessThan` at the second boundary: credentials issued in the cutoff second are denied;
- the real R5 time of a day's WAL replay from the backup region against 600 s.

### 19.7 Review round 1 (Codex terra P1 x5, P2 x3; Opus P1 x1, P2 x6, P3s), 2026-12-23

| Finding | Disposition |
| --- | --- |
| Codex P1-1, Opus P1-1: the second-fence guard is a local file; another id or machine fences the new host; a later fence replaces the earlier deny | Fixed in `fence.sh`: the policy itself is the record. Statements carry the recovery id (`R<hex id>Sessions`, `R<hex id>Instance`). Another recovery's fence refuses unless `--after` names the newest one and the instance launched after it; the same recovery may not fence another instance; foreign statements refuse; a new fence adds its two statements and keeps every earlier one. |
| Coordinator: R2 tags the new instance with the recovery id | **Rebutted, replaced.** A tag added outside Terraform on `aws_instance.exchange` is drift the provider removes or reports at the next plan (it manages `tags` and `tags_all` whole), so the rollout's W2 gate would see a change; an `ignore_changes` on one tag key could not be spiked offline (no provider, no AWS); reading tags through the instance metadata service needs `instance_metadata_tags`, which the module does not enable. The server-side policy (above) plus `LaunchTime` gives the same refusal without touching the module, and `recover.sh` proves the host by its instance id (below). |
| Opus P3: the fence time is the laptop's clock | Fixed: the `Date` of an STS answer (AWS's clock); the record names it and keeps the local clock beside it. |
| Codex P1-2, Opus P3 (plan gaps): the plan check allows other Elastic IP changes, ignores outputs, metadata, duplicates | Fixed in `new-host.sh`: the Elastic IP's full before/after is compared; only `instance` (unknown, referring to `aws_instance.exchange.id` in the configuration) and the association's own `association_id`, `network_interface`, `private_ip`, `private_dns` may change; every other entry must be a plain no-op (no read, `replace_paths`, `action_reason` or deposed object); entries are keyed by address and deposed key; outputs other than `exchange_instance_id` must be no-ops; the `exchange_ami` variable must be the old AMI; the checkout is the commit and clean before `state rm` and before the apply; the plan is read again just before the apply and must be unchanged. Plants for each. |
| Codex P1-3: `recover.py` can mutate another host | Fixed: `r2.json` (written by R2 for this id) and the instance id from the instance metadata service must match before anything; R4 refuses an existing volume; later steps require R4's volume (creation time). |
| Codex P1-4, Opus P3 (owners list): forged or empty list, key typed later, newest version only | Fixed: R1 fetches every version of the fenced host's lists by version id with digests; R2 copies them with `r2.json`; R8 uses only those, by digest; each list holds its journal head, and an account opened before a list's head that the list leaves out stops R8 (an empty list is right only before any account); every list in the window must agree. See 19.10 for what it still cannot do. |
| Codex P1-5, Opus P2-5, P2-6: approvals not bound; signers from the working tree; `cert-authority` and wildcards | Fixed in `verify-approvals.sh`: the signed text is one rebuilt line (recovery, gate, old and new instance, commit, `H_archive`, steps digest); signers come from `git show <R2 commit>:deploy/recovery/allowed_signers` with HEAD at that commit and a clean tree; only `namespaces`, `valid-before`, `valid-after`; plain principals. |
| Codex P2-6, Opus P3 (re-runs): R2 cannot resume after an interrupted apply or state rm | Fixed: `removing`/`applying` are recorded before each change; a re-run reads the state (and describes the instance in it) to decide, never doing either twice. |
| Codex P2-7, Opus P2-4: no list makes the recovery unpassable; R1 dies on the real CLI's empty listing; an empty key store never gets a list | Fixed: `sort_by(Contents \|\| \`[]\`, ...)` with JSON output (also in `unseal-secrets.sh`; text output applies a query per page); an empty key store writes an empty list; no list is an owner-approved path (two signatures of the `no-owners-list` statement given to R2, carried in `r2.json`). The stand-in AWS CLI now fails `sort_by` on an empty listing as the real one does. |
| Codex P2-8: sessions truncated after a failed suspension | Fixed: the suspension is checked before the sessions are counted or truncated; a plant asserts no `TRUNCATE`. |
| Opus P2-1: the old host's pin blocks the new host's key | Fixed: after the apply the pin moves to the evidence folder; the stand-in `host-key.sh` now refuses a mismatched pin as the real one does. |
| Opus P2-2: `-var` before `-var-file`, so pilot.tfvars wins | Fixed in `deploy/aws/pilot-tf.sh` (`-var-file` first; Terraform takes the last value, spiked with 1.9.8), a test runs the real script, the plan's `exchange_ami` is checked, and the AMI is described before `state rm`. |
| Opus P2-3: a terminated instance cannot pass R1 | Fixed: the stand-in describes a terminated instance as EC2 does (no DNS name, volume or profile); `--host` names it and both denies are written; a gone instance (no longer described) gets both denies when `--host` names it; `--ami` then gives R2 its AMI. Decided: the script handles these and the no-seal case instead of keeping manual commands, because the fence is right in every case and a script records it; R2 refuses after no seal. |
| Opus P3: no lock or fsync; a cut-off line breaks every command | Fixed: an exclusive lock for run and retry; each event is fsynced (and the directory on creation); an unparseable line is kept, reported by `status`, and treated as the running step never ending. |
| Opus P3: R4 cannot be retried once the volume exists; an orphaned container | Decided and documented: R4 never removes a volume; the owner decides, or the recovery restarts from R2 on a fresh host; a one-off container still running refuses; a timeout's message names it. |
| Opus P3: R5's wait is longer than the runbook's | Fixed: one 600 s bound from the start of `up` (whose subprocess timeout is the time left) to the end of recovery; before, `up` alone had 1,800 s. Runbook and test agree. |
| Opus P3: the host's lost-owner check compares a value with itself | Fixed: `owners_proved` takes no expectation on the host (the rig keeps its own). |
| Opus P3: no forced stop | Fixed: the refusal names `stop-instances --force`. |
| Opus P3: the profile's role is not resolved | Fixed: `get-instance-profile`; a role other than the two writer roles refuses. |
| Opus P3: the AWS CLI image by tag | Fixed: `aws-cli:2.22.0@sha256:de60944022e0...` (the index digest, read with `docker buildx imagetools inspect`) in `seal-secrets.sh`, `unseal-secrets.sh` and `snapshot-owners.sh`. |
| Opus P3: R14 boots the old host to disable its unit | Fixed: never boot it; read its disk from a volume made from the evidence snapshot. |
| Opus P3, decision B: no stop line for a suspected compromise | Fixed: `--compromise-suspected` on R1 fences and records it; R2 refuses; the runbook's disaster table says stop. |
| Opus P3: guards with no wrong build (D2, read-back, custody key, profile, allocation, duplicate principal, bound 0 and non-digits, retry order) | Fixed: a case for each; the wrong-build table in the PR lists them. |
| Opus P3: the D2 snapshot waiter makes another snapshot on a re-run | Fixed: the snapshot id is recorded before the wait and waited for again. |
| Opus P3: owners lists and seals never expire | Not changed here: retention of pseudonymous owner data is an owner decision (open question). |
| Opus suspicions: the Elastic IP's attributes unknown in a real plan; private IP use by custody; IAM read-after-write | The allowed set is the association's own attributes; anything else refuses, so a real plan that differs stops before apply (19.6). Custody and the operator forward reach the host by the Elastic IP; the play reads the new private IP. Read-after-write: a mismatch refuses and a re-run of the same recovery repeats only its own statements. |

### 19.8 Review round 2 (Codex terra P1 x4, P2 x6, P3; Opus P2 x5, P3s), 2026-12-24

Both reviewers accept the instance metadata rebuttal; Opus accepts the tag rebuttal, and Codex's
objection to it (chronology is not intent) is met by the new-incident approval (F6). Round 1's
findings are closed except the terminated instance (F2). Shapes confirmed in AWS documentation are
named; what could not be confirmed offline is in 19.6 with the command the rehearsal runs.

| Finding | Disposition |
| --- | --- |
| Codex P1 retry fences the replacement and drops the compromise; Opus P2-A R1 wedged after the profile is removed (F1, S2) | Fixed. A re-run of the same recovery keeps the session cutoff already in the policy, never a later one. The compromise decision is written into the policy (`R<hex id>SessionsCompromised`) and never dropped by a re-run without the flag; R2 reads it from the policy. A missing profile is expected once the record holds this recovery's R1 `begin` for the instance, whose profile and volume are used. The stand-in drops `IamInstanceProfile` after the disassociation (the profile shown in `DescribeInstances` is the associated one). Plants: re-run after a timed-out stop wait and after a read-back mismatch, both keeping the first cutoff; a re-run without the flag keeps the compromise. |
| Codex P1 two operators lose an update (S1) | Out of scope by decision S1 (19.9). Added: when the policy holds this recovery's statements and the local record does not know them, R1 and R2 refuse: "this recovery was started elsewhere: copy its record folder here, or stop". |
| Codex P1 the owners manifest not bound to R1 (F7) | Fixed: R2 checks `R1-owners.json`'s SHA-256 and list count against R1's pass record before using it. |
| Codex P1, Opus P3 partial apply; Codex P2 apply outcome unknown (F8) | Fixed: `applied` is recorded only after `describe-addresses` shows the Elastic IP on the new instance; otherwise R2 stops for reconciliation. When `applying` is recorded and the state holds no instance, a running or pending `fbx-pilot-exchange` launched after the mark stops R2 for reconciliation. A state read that fails for any reason but "No instance found" is not taken as absence, in the apply and in the `state rm` reconciliation. |
| Opus P2-B terminated old host refused at the plan (F2) | Fixed: an empty or null `before.instance` (and empty association fields) is accepted only when R1 recorded the instance `terminated`, `shutting-down` or `gone`; EC2's termination page says an instance's Elastic IP is disassociated at termination. The stand-in shows it. |
| Opus P2-C a typo'd gone id; a vanished host in a second incident (F3) | Fixed: on the gone path the id must equal Terraform's `aws_instance.exchange` id, read before anything changes; with no readable state, R1 refuses. A vanished host in a second incident passes `--after` on the same proof plus F6. |
| Codex P2 `--after` is not an incident (F6) | Fixed: `--after` needs `--approvals <sig> <sig>`, two signatures over the `new-incident` line (`recovery=<new id> gate=new-incident old=<instance to fence> new=- commit=<HEAD> head=after:<earlier id> evidence=-`), verified by verify-approvals.sh with signers from that commit on origin/main. |
| Opus P2-D lists of an earlier journal (F4) | Fixed: lists carry `journal` (the hash of the journal's record at sequence 1, its launch, format `fbx-owners-3`); R8 compares only the lists of the restored journal's launch and counts and prints the others (`other-journal`). Lists without a journal (format 2) are counted, printed and left out. No pilot list exists yet (the daily unit is in this branch, not deployed). With no list of this journal, R8 stops for the waiver; new-host.sh `waive-owners` takes two signed `no-owners-list` approvals over R8's stop (its steps file) and puts the waiver into the host's r2.json. The hole this leaves: an operator could wipe the journal on purpose to escape a list; the waiver needs two signatures, and the stop names the lists left out. |
| Opus P2-E rows still opening (F5) | Fixed: a listed row whose account the journal never opened, all its rows `opening`, is counted and printed (`opening-never-opened`), as prove-accounts ignores it. |
| Codex P2 move and import metadata (F9) | Fixed: entries with `previous_address` or `change.importing` refuse. Deeper validation of the Elastic IP's expression (that it resolves to the new id) is a limitation the rehearsal covers (19.6). |
| Codex P2 the plan can be swapped (F10) | Fixed: the saved plan is copied into the record folder (mode 600); that copy is shown, checked, digested and applied (`pilot-tf.sh show -json <copy>` and `apply <copy>`, accepted only for `<config>/recovery-*/R2-plan.tfplan`); `other.plan` is still refused. |
| Codex P2 R5 over 600 s (F11) | Fixed: every R5 subprocess gets the time left, including the first probe and the cut query (whose default was 1,800 s); a completion after the deadline stops R5. Nothing widened. |
| Codex P2, Opus P3 policy size (F12) | Fixed: before either role changes, each role's inline policies are listed and their non-whitespace characters plus the new `recovery-fence` are summed against IAM's 10,240-character aggregate per role (IAM quotas page: "Role policy size: 10,240 characters", white space not counted); over it, R1 stops. Retiring old statements is an owner-reviewed manual step in the runbook, not built. |
| Codex P3 the cutoff second (F13) | Fixed: the cutoff is the second after the STS `Date` (`fence_clock` `aws-date+1s`). |
| Opus P3s (F14) | Fixed: R9 and R11 files live in the record folder; the witness prints the line from the host's `r2.json` and `steps.jsonl` (`--r2`); the restart text says what works (a new recovery id, R1 `--after` with the approvals); verify-approvals.sh and new-host.sh require the release commit on `origin/main`; recover.sh checks for `curl`. `-var` with pilot-tf.sh: runbook 165 runs an old checkout's own pilot-tf.sh (unchanged); 211 and 251 pass `exchange_ami`, which now wins over pilot.tfvars, and `aws_instance.exchange` ignores AMI changes, so nothing is replaced; 349 passes `verifier_ami`, which now wins and would replace a running verifier whose AMI differs (`aws_instance.verifier` has no `ignore_changes`): that step now stops if the plan destroys or replaces anything; scripts: pilot-rollout.sh passes no `-var`; new-host.sh passes `exchange_ami` for a create. |
| Not in this slice | The prove-accounts stop after an earlier lost owner or an abandoned holder (pre-existing; filed by the overseer). |

### 19.9 What the scripts do not defend against

- **S1. One operator machine owns a recovery.** Its record folder (`~/.config/fbx/recovery-<id>.jsonl`
  and `recovery-<id>/`) is the authority. The scripts do not serialise two operators acting at once
  (IAM has no conditional write for a role policy), and do not defend the milliseconds between a
  check and its use against another process on the operator's machine. When the policy holds a
  recovery's statements and the local record does not know them, R1 and R2 refuse: "this recovery
  was started elsewhere: copy its record folder here, or stop".
- **S2. The policy keeps what matters across machines.** A retry never advances an existing
  session cutoff; the compromise decision is a statement Sid of that recovery, so a re-run without
  the flag cannot drop it, and R2 reads it from the policy.
- The owners list (19.10) is written by the host it protects.
- **The account is dedicated.** The pilot's account (688090942172) holds this deployment alone, so
  an instance named `fbx-pilot-exchange` there is this deployment's; the scripts do not scope
  instances further. The stray-instance stop still asks the operator to establish whose an
  instance is before anything is done to it.
- **The record's copy.** R1 and R2 copy the record folder to `recoveries/<id>/` in the database
  backup bucket (Object Lock) with the operator's credentials after every event. A copy R1 could
  not make is recorded and printed last; R2 refuses to start until the copy is present and equal by
  digest. A record lost with no copy is an owner-reviewed manual reconciliation (runbook R1).

### 19.10 What the owners list cannot do

The list is written by the exchange host itself. A host compromised before the disaster can write
a false list, and its digest proves only that the list was not changed after it was written. What
the list can do: R1 fetches every version from the Object Lock bucket, so a list once written
cannot be changed or removed inside the lock (35 days), and every list in the window must agree
with the restore. A compromise that changed an owner after the oldest list in the window is caught;
one older than the window, or one that also wrote every list since, is not. An independent witness
needs a list written by a role the host does not hold (for example a daily job on the operator's
side reading the identity database through a read-only role), or the digest of each daily list
kept off the host (for example by the rollout, which already runs from the operator's machine).
The cheap version, comparing every version in the lock window, is built here; the independent one
is not.

### 19.11 Review round 3 (Codex terra P1, P2 x5, P3; Opus P2, P3s), 2026-12-24

Opus found every round 2 P2 closed and S1 and S2 implemented. One P2 remained for both reviewers.

| Finding | Disposition |
| --- | --- |
| Codex P2-2, Opus P2-1: a lost record folder has no way back (G1) | Fixed. After every R1 and R2 event the record (`recovery-<id>.jsonl` and `recovery-<id>/`) is copied with the operator's credentials to `s3://<database backup bucket>/recoveries/<id>/` (Object Lock keeps every version). R1, an emergency action, goes on when a copy fails, records it and prints it last; R2 refuses to start until the copy is present and equal by digest (it fetches it back and compares every file). The "started elsewhere" refusal names the copy and the `aws s3 cp --recursive` that puts it in place. A record lost with no copy: one runbook paragraph, an owner-reviewed manual reconciliation that keeps the policy's cutoff and compromise Sid, with the read commands. |
| Opus P3: the live role is written second (G1 d) | Fixed: the role the old host's profile resolves to is written first, then the other (with no profile, `fbx-pilot-writer`, production's, first). |
| Codex P1, Opus P3: the owners waiver is not bound at use (G2) | Fixed: r2.json carries R1's manifest digest; R8 rebuilds the waiver line from its own evidence (recovery, gate, old and new instance, commit, `H_archive`, and the digest of the steps file as it stood at an R8 stop for no list of this same journal, or R1's manifest digest for a waiver given at R2) and requires the approved line to equal it. The truncated stand-in waiver is now refused; a waiver for one stop is refused at another. |
| Codex P2-3: the vanished-instance proof after a partial R2 | Rebutted (as Opus): R1 is never re-run after its pass; an instance already fenced needs no new id. The neighbouring edge is fixed as G3. |
| G3 (Opus, from Codex P2-3): an old host stopped at R1 and terminated before R2's plan | Fixed: R2 describes the old instance again before the plan; when it is now terminated or gone, that is recorded and the unassociated address is accepted; a running or stopped old host with an unassociated address is still refused. |
| Codex P2-4: unrelated instances block reconciliation and are offered for termination (G4) | Fixed in wording: the stop says an instance named `fbx-pilot-exchange` was launched since the apply began and the operator first establishes whose it is; it suggests nothing to terminate. Scoping beyond the name: not built (the account is dedicated, 19.9). |
| Opus P3: the stray check compares AWS's clock with the laptop's (G4) | Fixed: the mark is the STS `Date` read when `applying` is recorded. |
| Codex P2-5: invalid lists classed as another journal (G5) | Proven and fixed: each list's envelope (JSON, a known format, the fenced host, its own digest) is checked before it is classed by journal; a malformed, unknown-format, wrong-host or bad-digest list beside a valid list of the recovered journal stops R8. |
| Codex P2-6, Opus P3: the plan path check follows symlinks (G6) | Fixed: a symlinked plan file or recovery folder is refused, and the folder's resolved path must be the config folder's. |
| Codex P3, Opus P3: runbook `retry R8.prove_owners` without its note; the waiver command's bare steps path (G7) | Fixed. |
| Opus P3: R2's "run R1 again" after a partial fence cannot be done (G7) | Fixed: the stop says to wait and run R2 again (IAM is eventually consistent), and if it persists, reconcile with the owner as for a lost record. |
| Opus P3: `describe-addresses` lag after the apply sends the operator to the owner (G7) | Fixed: the stop says a plain re-run of R2 reconciles it from the state. |
| Opus P3: redundant guards for the deposed entry and the data source read | Left: harmless (the no-op rule refuses both). |
| Opus P3: the wrong-build table's numbering is not in the repository | Left: the table is in the PR body and the report. |

### 19.12 Review round 4 (Opus MERGE; Codex P2 x2; Opus follow-ups), 2026-12-24

| Finding | Disposition |
| --- | --- |
| Codex P2: a current-format list's `journal` is classed before it is checked | Fixed: in format `fbx-owners-3` the field must be 64 hex characters or empty; missing or malformed stops R8. Empty means the list was taken before the journal's launch, so it names no journal and is left out (`other-journal ... none`). |
| Codex P2, Opus F-6: the lost-record paragraph writes a `pass`, which stops R1 | Fixed: rebuild the R1 `begin` line only, with the owner's verified fields; R1 then keeps the policy's cutoff and writes its own pass (a case runs that sequence). |
| Opus F-3: the record copy carries pilot.tfvars values | Fixed: plan and apply files (`R2-plan*`, `R2-apply*`) are never copied (their digests stay in the record); the copy check and a fetched record work without them, and a fetched record makes a fresh plan. |
| Opus F-1: the waiver digest rules differ | Fixed: verify-approvals.sh digests the steps file up to and including its last R8 stop, as R8 does. |
| Opus F-4: older CLIs and Object Lock | Fixed: uploads pass `--checksum-algorithm SHA256` (in `aws s3 cp help` of the pinned CLI 2.22.0). |
| Opus F-5: the copy delays the fence | Fixed: R1's first copy is made after the deny is written; earlier events go with it. |
| Record only: the host roles can write a newer copy under `recoveries/` that a machine which lost its folder would fetch | Follow-up (filed by the overseer): deny the host roles on `recoveries/*` in the bucket policy. |
| Record only: an invalid or unknown-format owners list stops R8 with no waiver, and versions cannot be deleted | Follow-up (filed by the overseer): a later format must keep reading `fbx-owners-3`, and a bad list needs an owner-approved way through before the daily unit is deployed. |
| Record only (F-7): the bucket name is fixed in the scripts, not read from Terraform | Kept: R1 must run without Terraform's state. |
| Record only (F-8): a vanished certification host gets the writer role written first | Kept: with no profile to read, production's role goes first; the second write follows at once. |


# Plan 1zp: the production recovery procedure (gate G14, issue #268)

Status: plan, part 1 (inventory and gaps). Class A. The design, the backups, the runbook and the
rehearsal follow in later parts of this file.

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

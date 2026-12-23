# Plan 1zzd: the remote verifier that gates real money

Status: plan, draft 3, 2026-12-23 (draft 1 `244b6325`, draft 2 `8bf1446d`; Codex and Opus reviews
rounds 1 and 2: REWORK, answered in section 18). Class A (journal backup, custody gates, keys,
IAM). Read at fbx-exchange `1e088cd3` (origin/main) and fbx-custody `main` (read through `gh api`
on 2026-12-23); line numbers are there. Amends specs 1n, 1o, 1zp, 1p and 1zs (section 16). No
product code changes before this plan is approved. Nothing here is applied to AWS without the
owner's word (slice S6).

**Summary for the owner.**
- **The hazard.** Real money waits on one number: how far the backup region holds the journal,
  complete, linked and locked. Today nothing produces that number. `crates/fbx-verifier` is a
  library with no binary, the Ansible play only makes a directory, and the number the exchange
  would accept is unsigned. Worse, the library gives no number at all while replication lags.
  Under steady trading that is always, so every money gate would close after 5 minutes.
- **The fix.** A verifier host in the backup region reads only the backup bucket. It signs the
  longest verified prefix, "fresh but behind", as a standard signed note, and posts it to the
  exchange over a VPC peering. The exchange and custody each check the signature, and the age on
  their own clocks at the moment they act. Custody proves the exact record it acts on. Recovery
  step R2 trusts only signed notes, and only for the archive they bind.
- **What it does not do.** The verifier is a trusted signer. If its host and the exchange host are
  both compromised, custody can be made to act on a made-up record (section 11). It does not cover
  an AWS administrator. A second witness and a separate account are production items.
- **The work.** Six slices: the note crate, the verifier binary, the consumers, R2, the deploy,
  and a proof on AWS that the owner authorises. Custody adds one slice in its own repo.
- **The cost.** About US$27.50 a month for the verifier, plus about US$5 once for the AWS proof (an
  estimate, section 14). No journal record, replay rule or snapshot encoding changes (section 13).
- **Your decisions.** One open question remains (section 17).

## 1. Today's code

These references describe the code at `1e088cd3`, not the plan.

| Behaviour today | Code |
| --- | --- |
| A pass returns a run only when it reaches the source's head. Every other ending, a missing segment included, returns no run and no `verified_at`. | `crates/fbx-verifier/src/verifier.rs:131-159`, `:303-324`, `:364-370`, `:914-921` |
| The position path reads the primary bucket too: versions of every key and its retention and legal hold, in both buckets. | `verifier.rs:567-591` (`versions_both`), `:593-611` (`retention_both`), `:404`, `:435`, `:465`, `:485`, `:550` |
| An already-verified key is not read again by the position path; only launch, the last key and new keys are. | `verifier.rs:403-465`, `:485` |
| The required retention is `last record time + config.retention`, which defaults to `RECORD_RETENTION` (2,555 days). | `verifier.rs:76-85`, `:613-677` |
| The checkpoint file holds bucket, launch, generation, rails, snapshot and last segment; a file without rails, or a generation change, walks again from launch. | `crates/fbx-verifier/src/checkpoint.rs:27-41`, `:117-132`; `verifier.rs:378-383` |
| The hourly audit lists both whole buckets in one stream each and compares the latest version's size and ETag for keys older than 15 minutes; it reads no retention; a backup-only key is a finding only in a replacement bucket. | `crates/fbx-verifier/src/audit.rs:56-61`, `:285-293`, `:457-541`; `fbx-budget/src/lib.rs:338` |
| Segments are created once (`If-None-Match: *`) with a SHA-256 checksum; a second, different put at a key is an integrity breach. | `crates/fbx-io/src/store.rs:605-620`, `:627-645` |
| The journal stores each record's exact line; a segment's bytes can be rebuilt from its rows. | `crates/fbx-io/migrations/V1__journal.sql:10-25`; `crates/fbx-io/src/db.rs:1218` (`JournalDb::segment`), `src/reader.rs:105` |
| The exchange reads `FBX_RETENTION_DAYS` with the environment. | `crates/fbx-api/src/main.rs:20`, `:539-541` |
| The verifier reads segment definitions from the exchange through `SegmentSource`. | `crates/fbx-verifier/src/source.rs:69-79` |
| The crate has no binary. One test asserts no run on a gap; two assert that a primary problem stops the pass. | `crates/fbx-verifier/Cargo.toml`; `tests/pass.rs:41-78`, `:190-217`, `:377-407` |
| The holder accepts an unsigned five-field position under five rules; equal `seq` with an older `verified_at` is accepted. | `crates/fbx-api/src/verified_run.rs:29-52` |
| "Inside" checks generation, `seq` and age at use, and refuses a future `verified_at`. It ignores clock error. | `verified_run.rs:61-75`; `fbx-budget/src/lib.rs:539` (`VERIFIED_RUN_MAX_AGE` 5 minutes) |
| A trusted clock reports an error bound; above 1 ms it is a fault. Every pilot host's chrony uses the Amazon Time Sync endpoint alone. | `crates/fbx-api/src/clock.rs:7-25`; `fbx-budget/src/lib.rs:27-28`; `deploy/aws/ansible/pilot-common.yml:25-46`; `001p:238` |
| The verifier listener serves two calls; custody reads `GET verified_run` on its own listener. | `crates/fbx-api/src/internal.rs:162`, `:195-199`, `:1062-1093` |
| The submission is JSON `{bucket, generation, seq, hash, verified_at}`; the answer has the same five fields. | `crates/fbx-api/src/internal_protocol.rs:1727-1752`, `:2295-2320` |
| The exchange looks up the hash at `seq` before the holder sees the position. | `crates/fbx-api/src/http.rs:280-311`; `service.rs:1872-1892` |
| The address gate and the read of the position. | `service.rs:1894-1923`, `:1954-1968`; `http.rs:4565-4583` |
| The public route returns the five fields with `no-store`. | `http.rs:2597`, `:5893-5919` |
| A mainnet start needs `FBX_BACKUP_POSITION=verifier`; the verifier listener needs three settings. | `http.rs:1799-1808`; `main.rs:578-583`, `:1730-1736` |
| R2 (`restore verify`) starts at the newest `audit-checkpoints/` object, which is unsigned and written by the writer role, and checks only the segment ending there. On success R2 and `restore audit` end the same way. | `crates/fbx-io/src/restore.rs:47-57`, `:95-128`; `store.rs:42-52`, `:472-509`, `:511-560`; `main.rs:1128-1175` |
| The background audit and `restore audit` both publish that object; the runbook's remedy for an over-bound R2 is `restore audit`, then R2 again. | `http.rs:2996-3010`; `restore.rs:65-75`; `001zp:561-564` |
| The rig rehearsal waits for an `audit-checkpoints/` object and proves its lock. | `check/recovery/rehearsal.py:645-661` |
| Three rig tests plant an unsigned checkpoint. | `crates/fbx-io/tests/bounded_start.rs:1475`, `:1511`; `crates/fbx-server/tests/writer.rs:12208` |
| About 24 HTTP tests and helpers submit or read five-field positions. | `crates/fbx-api/tests/http.rs:6642-7551`, `:9896-10628`, `:11925`, `:19394`, `:19598`; `tests/verified_run.rs`; `tests/internal_protocol.rs` |
| The writer role lists both buckets (`s3:ListBucket`), not the backup's versions. Both buckets deny deletes to every principal and require create-only puts with compliance locks. No statement refuses SSE-C or SSE-KMS puts. | `deploy/aws/terraform/pilot/main.tf:84-131`, `:190-230`, `:263-276`, `:435`, `:445` |
| The verifier role reads objects, retention and holds in both buckets and pulls ECR images. | `main.tf:133-149`, `:459-466`, `:493-498`, `:543-547` |
| The verifier host sits in the backup region's default VPC with SSH from the operator's /32 and an Elastic IP; the exchange is one host in the primary's default VPC, whose role `var.phase` picks. Both default VPCs are `172.31.0.0/16`. | `main.tf:11-20`, `:749-773`, `:781-856`; `aws --profile fbx-pilot ec2 describe-vpcs --filters Name=is-default,Values=true --query 'Vpcs[].CidrBlock'` in both regions |
| The host is off by default; replication alarms exist. | `variables.tf:88-91`; `main.tf:664-703` |
| The Ansible play makes one directory. Nothing sets `FBX_VERIFIER_LISTEN`. | `deploy/aws/ansible/verifier.yml:1-33`; `rtk proxy grep -rn FBX_VERIFIER deploy` finds nothing |
| 1n's 10-second replication-status poll has no code. | `rtk proxy grep -rln 'replication_status\|ReplicationStatus' crates deploy check` finds nothing |
| Custody trusts the exchange's age check: its gate reads only `generation` and `seq`. | fbx-custody `crates/fbx-custody-service/src/lib.rs:623-636`, `:2599-2622` |
| Custody moves a deposit cursor only after every disposition of the batch is inside; it broadcasts only after its `prepared` record is inside. It has no signing gate: that belongs to the 1zs manual adapter. | fbx-custody `src/pass.rs:1023-1056`, `:2347-2356`; `specs/003a-3-custody-service.md:913-914` |
| The five deposit dispositions. | `crates/fbx-server/src/book.rs:282-368` |

## 2. The defect, with evidence

The verifier advances through a contiguous run of verified segments. When the next segment is
not in the backup yet, `verify_segment` returns `Stop::Missing` (`verifier.rs:487`, `:493`). The
walk then settles with `Outcome::Stopped`, and `Self::stopped` builds `Pass::nobody`: no run and
no `verified_at` (`verifier.rs:364-366`, `:685-695`, `:914-921`). Only reaching the source's head
gives a run (`verifier.rs:309-324`). The test `a_gap_stops_at_the_first_missing_segment_then_advances_when_it_is_filled`
pins this: `first.run.is_none()` (`tests/pass.rs:56-57`).

A segment is cut every 250 ms under load (spec 1n section 5), and replication takes seconds. So
while anyone trades, the head is almost never in the backup when a pass reads it. No position
would be published, and every gate would close 5 minutes after the last quiet moment. Spec 1n
already asks for the opposite: "The test verifier can hold a fresh but behind position"
(`001n:166`) and "A fresh but behind run permits only eligible records" (`001n:200`).

A second problem is trust. The holder takes any five fields that name a real record
(`verified_run.rs:29-52`). Mutual TLS is the only thing between the exchange host and a position
it makes up. Custody believes whatever the exchange answers.

## 3. Decisions

The overseer took D1 to D10, R1 to R11 (round 1) and T1 to T9 (round 2). D11 to D16 are this
plan's, where the code or AWS forced a detail; each says why.

- **D1. The position path reads the backup bucket only.** Primary metadata is read only by the
  audit. A primary outage must not close the money gates while the backup is intact, also after
  an exchange restart (T3). The verifier still reads segment definitions from the exchange (spec
  1n section 3); each is checked against the backup's own bytes, so a lying source can stop the
  verifier but cannot move a note.
- **D2. A gap or lag publishes the verified prefix.** A mismatch, a second version, a delete
  marker or a weak lock in the backup signs nothing, also when the audit finds it.
- **D3. The position is a C2SP signed note with a tlog-checkpoint layout, Ed25519.** The hash is
  a chain hash (the SHA-256 of the record line at that sequence, which names its predecessor), not
  a Merkle root. Tlog consistency and inclusion proofs do not apply.
- **D4. The key is made offline and held only on the verifier host** as a 0600 file for the pilot.
  The exchange, custody and R2 pin the public note keys, in two slots so a rotation overlaps.
- **D5. Publication keeps spec 1n's push.** There is no second publication path.
- **D6. Age is checked at use, with clock error counted against the note** (section 5.6). No time
  bound is widened.
- **D7. Custody proves the exact record it acts on** (section 6).
- **D8. R2 trusts only signed notes, and only for the archive they bind** (section 9).
- **D9. Deployment** in its own peered VPC, with the IAM, egress and alarms of section 10.
- **D10. One AWS account for the pilot.** Accepted and recorded as a risk (section 11).
- **R1. Trading never reopens on an unchecked prefix:** R2 skips only what its own archive's check,
  or signed evidence binding that archive, covers.
- **R2. The verifier is a trusted signer** (section 11).
- **R3. Gated kinds** are the five deposit dispositions, `attempt_authorized` and
  `withdrawal_prepared`. An act on no record needs only a fresh, valid note.
- **R4. A record the list does not show is proven by hash chain.** Unknown kinds are ignored.
- **R5. A clean `restore audit` stands for R2 at that head.** Key names carry the deployment.
- **R6. The clock floor is saved only after a 200.**
- **R7. Rotation removes the old pin only after a new-key note is archived and locked**, with a
  ratchet, an alarm and an emergency revocation.
- **R8. Clock error counts against the note**; the age check is the last step before an act.
- **R9. Peering, not a public port.**
- **T1. Egress is complete and destination-specific** (section 10.1), and S6 tests each dependency.
- **T2. The lag alarm measures the oldest unverified segment's age**: warn at 60 s, page before the
  gates' bound (section 10.3).
- **T3. Rule 8 lists the backup only** and compares with the exchange's own segment bytes.
- **T4. A new-key note can be archived at an unchanged sequence**, and the old pin goes only after
  that note is archived, locked and seen in the backup.
- **T5. The audit is incremental**, with a daily full sweep, alarms on primary findings and on
  `fbx-primary`'s lag, an operator acknowledgement, and a bucket policy refusing puts that S3 will
  not replicate.
- **T6. S6 can run:** the verifier takes `FBX_RETENTION_DAYS`; the proof pair has its own roles,
  policies and a short-lived exchange host.
- **T7. The limits of the guarantee are stated** (section 11), and `fbx-primary` signs the primary
  bucket's name.
- **T8. The remaining reviewer items are adopted** (section 18).
- **T9. Q1 to Q6 are decided:** peering (Q1), signed-only R2 everywhere (Q2), a pinned git
  dependency for custody (Q3), the records route with caps (Q4), the lag alarm (Q5), resuming
  across a generation change (Q6). KMS stays open.
- **D11. The custody list is a trailing window** of the newest 512 gated records with a `floor`.
  A range-only list is lost when custody misses a note or the exchange restarts.
- **D12. Custody reads record lines through one new read route**, `GET /internal/v1/records`.
  Custody's write answers give only a position (`001o:256-258`).
- **D13. Only the custody listener serves the note.** The public `GET /v1/backup-position` keeps
  its five fields: the note would reveal how often money moves, and costs up to 64 KB an answer.
- **D14. The verifier gets its own VPC, `10.82.0.0/16`, peered across regions with the exchange's
  VPC.** Only the two peered ranges must differ; 1p already plans this VPC (`001p:107`).
- **D15. The exchange archives held notes for R2.** The verifier's role cannot write. The note is
  signed, so the writer role can carry it; it can only withhold one or offer an older one.
- **D16. The note carries `fbx-primary`**, the primary bucket and the sequence through which the
  audit found the primary equal to the backup (section 7.2): R1's signed evidence for the primary.

## 4. Build or buy (searched 2026-12-23)

| Candidate | What it gives | Used here |
| --- | --- | --- |
| C2SP [signed-note](https://c2sp.org/signed-note) | Text, a blank line, signature lines; Ed25519 key IDs; vkey strings; rules for unknown keys; several signatures per note. | **Adopted.** Several signatures make a second witness possible later. |
| C2SP [tlog-checkpoint](https://c2sp.org/tlog-checkpoint) | Origin, size, base64 hash, extension lines. | **Layout adopted.** The hash is not an RFC 6962 root, so this is not a conforming checkpoint. The spec calls extension lines "NOT RECOMMENDED" because log monitors cannot audit them; we have none, and Ed25519 signs them. |
| Rust crate [`signed_note`](https://docs.rs/signed_note) 0.2.0 (Cloudflare azul) | A C2SP signed-note implementation. | **S1 spikes it** against this plan's vectors and Go's `golang.org/x/mod/sumdb/note`. Adopt it if it passes and fits the lockfile; else hand-roll on `ed25519-dalek` and `sha2`, already in `Cargo.lock`. |
| Rekor, C2SP witnesses, Tessera | Transparency logs and cosigning. | **Deferred.** They need a Merkle log; ours is a hash chain. |
| S3 Replication Time Control and replication metrics | That copies arrive, and how late. | **Alarms only** (kept). They prove a copy, not a complete, linked, locked chain. |
| S3 Object Lock and legal hold | Immutability of each version. | **Checked by the verifier**, not a substitute. |
| S3 Inventory | A daily or weekly listing file. | **Later replacement** for the daily full sweep (`001n:388`). |
| VPC interface endpoints for ECR, CloudWatch and STS | Private paths to those services. | **Not used.** They cost hourly per endpoint and zone; 443 to the internet through the gateway is correct and already paid for (section 10.1). |

## 5. The signed note

### 5.1 Grammar

A note is UTF-8 text: the body, one empty line, then signature lines. `LF` is U+000A.

```
note-body   = origin LF seq LF hash LF bucket LF verified LF clock LF primary LF floor LF
              *(custody LF)
origin      = "fbx/" 64(lowhex) "/" 32(lowhex)      ; launch record hash / active generation
seq         = decimal                               ; last record of the verified run
hash        = b64-32                                ; SHA-256 of the record line at seq
bucket      = "fbx-bucket " bucket-name             ; the backup bucket read
verified    = "fbx-verified-at " decimal            ; trusted UTC at the pass's start, microseconds
clock       = "fbx-clock-error " decimal            ; the verifier clock's error bound, microseconds
primary     = "fbx-primary " bucket-name SP decimal ; section 7.2; 0 when not established
floor       = "fbx-floor " decimal                  ; every gated record in [floor, seq] is listed
custody     = "fbx-custody " decimal SP kind SP b64-32
kind        = 1*64(%x61-7A / "_")
decimal     = "0" / (%x31-39 *DIGIT)                ; no leading zero; fits u64
b64-32      = 44 characters: canonical RFC 4648 base64 of 32 bytes, with "="
bucket-name = 3*63(%x61-7A / DIGIT / "." / "-")
signature   = %xE2.80.94 SP key-name SP b64-sig LF  ; em dash
```

Rules beyond the grammar:
- `seq` is at least 1; `floor` is from 1 to `seq`; the `primary` sequence is from 0 to `seq`;
  `clock` is at most 1,000 (above 1 ms the clock is in a fault, `fbx-budget/src/lib.rs:27-28`).
- Custody lines rise strictly by sequence, each in `[floor, seq]`, at most 512
  (`VERIFIER_NOTE_CUSTODY_MAX`, a new `fbx-budget` constant).
- The **gated kinds** today are `deposit_credited`, `deposit_suspense`, `house_funded`,
  `deposit_quarantined`, `foreign_received`, `attempt_authorized` and `withdrawal_prepared`. A
  consumer ignores a line whose kind it does not know. A record of a kind the verifier does not
  list is proven by section 6.3.
- The whole note is at most 65,536 bytes (`VERIFIER_NOTE_MAX_BYTES`). At 512 lines of at most
  about 95 bytes the body is under 49 KB (`python3 -c 'print(512*95)'`).
- A consumer reads at most 16 signature lines, the floor C2SP sets.

### 5.2 Key, key ID and signature input

- **Key name:** `fbatchex.com/verifier/<deployment>-<n>`, for example `fbatchex.com/verifier/pilot-1`.
  Every consumer has `FBX_VERIFIER_DEPLOYMENT` and refuses to start with a pinned key whose
  deployment part differs, so a rig key can never be pinned in production. The deployment
  `example` is refused everywhere.
- **Key ID:** the first 4 bytes of SHA-256 over the name's bytes, `0x0A`, the type byte `0x01`, and
  the 32-byte Ed25519 public key.
- **Public key string (vkey):** `<name>+<8 lower-case hex key ID>+<base64(0x01 ‖ public key)>`.
- **Signature input:** the body bytes exactly, through the `LF` ending the last body line. The
  empty separator line is not signed. Ed25519 is RFC 8032's pure form. The signature line carries
  base64 of the 4-byte key ID and the 64-byte signature.
- **Private key file:** the encoding of Go's `golang.org/x/mod/sumdb/note`
  (`PRIVATE+KEY+<name>+<hex ID>+<base64(0x01 ‖ seed)>`). S1's spike pins this against Go first.

### 5.3 Worked example

The key is a test key whose seed is SHA-256 of the ASCII text `fbx-note worked example, never a real key`.
Every other value is made up. The signature is real, made with the repo's
`check/ed25519_rfc8032.py`; S1 checks it in as a vector.

vkey: `fbatchex.com/verifier/example-1+f9023bb8+Aau7UoQbqw9mJM3dNb/S9feY7v33iq27P3683+SVdBuF`

```
fbx/7b1a23d3e35159072a5ac64b12ac4d02843be63729959da84a6a795e2427b2c5/7c2f4e9a1b3d5f60718293a4b5c6d7e8
184467
hdZg/UBNbpXPbQSqEvumFN63y/6HHPk/kiVCuIlCjJ8=
fbx-bucket fbx-pilot-records-backup-688090942172-us-west-2-an
fbx-verified-at 1798027200123456
fbx-clock-error 250
fbx-primary fbx-pilot-records-primary-688090942172-us-east-1-an 179032
fbx-floor 1
fbx-custody 183902 deposit_credited R8boNsfY6irJvSW1I+ly2oWC5E8ajWi4PI/zfKG38FI=
fbx-custody 184311 attempt_authorized I1+uwRjXmUkvcKA0WsI60E405QZCz5t/stQJivsb7eg=
fbx-custody 184460 withdrawal_prepared fLZehkhnZ583pX72oNmnLLn2ZRoJLRH5tf+6i0EuRs4=

— fbatchex.com/verifier/example-1 +QI7uHf2ODclVZxu4rQsM81oYZG/artq0YDMuvBTlUNgGLwKFTuN5j1+DIf8C+LXc2CU6yjpB79XT4xxr4DCUTugRAo=
```

It reads: on the journal launched with that hash, in that generation, a pass that began at
2026-12-23T12:00:00.123456Z (±250 µs) verified that the backup bucket holds every record from 1 to
184,467, linked and locked. The record at 184,467 hashes to the third line. The audit found the
named primary bucket equal to the backup through 179,032. Every gated record from 1 to 184,467 is
listed; there are three. The body's SHA-256 is
`dfbf2b761ee4b2c7643d4070458d4112f85fce3b9d839cbddcc4c0bd5b2640f7`. Its deployment is `example`,
so every consumer refuses it.

### 5.4 Verification, in order

`fbx-note` does steps 1 to 5 for every consumer. No journal or bucket lookup runs before step 5
passes.

1. The note is at most 65,536 bytes, valid UTF-8, has no control character but `LF`, and ends
   with `LF`. Else `note_malformed`.
2. Split at the last empty line. The part before it, with its final `LF`, is the body; the part
   after holds 1 to 16 signature lines. Else `note_malformed`.
3. Each signature line has the em dash, a space, a name, a space and canonical base64. Else
   `note_malformed`.
4. A signature counts only if both its name and its key ID match a pinned key. For each one that
   counts, the decoded value is exactly 68 bytes and the Ed25519 check over the body passes. If any
   counting signature fails: `note_bad_signature`, and the whole note is refused. If none counts:
   `note_unknown_key`. Signatures of unknown keys are ignored.
5. The body matches section 5.1 exactly. Else `note_malformed`.

### 5.5 Refusal codes

| Code | Raised by | Meaning |
| --- | --- | --- |
| `note_malformed` | `fbx-note` | Size, encoding, layout or grammar. |
| `note_unknown_key` | `fbx-note` | No signature by a pinned key. |
| `note_bad_signature` | `fbx-note` | A pinned key's signature fails. |
| `note_retired_key` | holder, custody | Signed by slot A after a slot-B note was accepted (section 10.4). |
| `note_origin` | holder, custody, R2 | Launch hash or generation is not this journal's active chain. |
| `note_bucket` | holder, custody, R2 | Not the configured backup bucket, or (R2) not the primary bucket named. |
| `note_record` | holder | The journal's record at `seq` has another hash. |
| `note_custody` | holder | A listed record's hash or kind disagrees with the journal. |
| `note_not_in_backup` | holder | The backup has no object for the segment ending at `seq`, or its size or ETag differ from the exchange's own bytes (rule 8). |
| `note_behind` | holder | Lower `seq`; equal `seq` with another hash; or an older `verified_at`. |
| `note_future` | holder, custody | Certainly in the future (section 5.6). |
| `note_clock` | holder, custody | The consumer has no trusted time. |
| `note_stale` | every gate, at use | Possibly older than 5 minutes (section 5.6). |

The exchange answers a refused submission 409 `{"code":"refused","reason":"<code>"}`, the shape
`internal_protocol.rs:2356` already gives a `Refused` reason.

### 5.6 Time, with both clocks' errors

Let `v` be `fbx-verified-at` and `ev` be `fbx-clock-error`. At use, the consumer reads its trusted
clock: `now` with error `ec` (`ClockHealth.error_ns`, `clock.rs:12-13`, rounded up to whole
microseconds). A fault means `note_clock`.

| Test | Rule | Why |
| --- | --- | --- |
| Certainly future | refuse `note_future` if `v − ev > now + ec` | The note was signed after the latest possible real now. |
| Possibly stale | refuse `note_stale` if `(now + ec) − (v − ev) > 5 minutes` | The real signing time is at least `v − ev`, the real now at most `now + ec`, so a note that passes is at most 5 real minutes old. |

The window is never widened; at most it shrinks by `ev + ec`, under 2 ms. The age test is the last
step before every act: after the archive wait at the exchange (`001o:44-47`), and after every
network call at custody.

## 6. What custody checks

### 6.1 The list

For each verified record of a gated kind, the verifier keeps (sequence, kind, SHA-256 of the
record line), the newest 512. When it drops one, `floor` becomes the dropped sequence plus one;
until then `floor` is 1. The list and `floor` live in the checkpoint file (section 7.3).

### 6.2 The records route

The custody listener gains `GET /internal/v1/records?from=<a>&through=<b>`:

- It answers 200 `{"generation", "records": [{"seq", "line"}…], "next"}` with the **stored**
  `journal.line` of each record (`V1__journal.sql:13`), the exact bytes that were hashed, never a
  re-serialisation, in order on the active chain.
- At most 10,000 records (`VERIFIER_PROOF_MAX`) and at most 8 MiB of lines (`VERIFIER_PROOF_BYTES`).
  When the byte cap ends the answer early, `next` names the first record not sent.
- It is a read: no lease, no record written. A range off the chain is 400 `malformed`.
- Custody spends at most 4 such calls per pass (`CUSTODY_PROOF_CALLS`). Its lines are untrusted;
  custody trusts only a signed hash.
- It shows custody every record in the range, not only gated ones, because a chain proof needs
  them. The custody listener is mutual-TLS and already reads withdrawals and deposits; a
  compromised custody host could now copy the journal, a wider exposure the overseer accepted (Q4).

### 6.3 Membership proof

For a record at sequence `s` in the note's generation, with `s ≤ seq`:

1. **Listed.** A custody line has sequence `s`. Read `records?from=s&through=s`. The SHA-256 of the
   line's bytes equals the listed hash, and the line's `seq` and `kind` match.
2. **Not listed** (below `floor`, a kind the verifier does not list, or a verifier fault). The
   anchor is the lowest custody line with sequence above `s`, else the note's head (`seq`, `hash`).
   Read lines downward from the anchor. Each line's SHA-256 must equal the `prev` of the line above
   it, and the anchor line must hash to the signed value. The proof ends when line `s` is reached.
3. A proof may span passes. Custody keeps a proven (sequence, hash) **for each pending record**,
   plus the lowest proven point of the walk, and the generation. A new generation discards them.
   The chain is locked in the backup, so a hash proven once stays true for that generation.
4. If `s` lies in `[floor, seq]`, its kind is gated, and it is not listed, custody pages
   `custody_list_incomplete`.
5. A record inside `[1, seq]` unproven for 30 passes (`CUSTODY_PROOF_PAGE_PASSES`) pages
   `custody_record_unproven`. Custody keeps trying; nothing waits for the owner.

### 6.4 The check before each act (custody slice C1, and the 1zs adapter)

1. Read `GET /internal/v1/verified_run` and take `note`. No note: wait. Custody refuses an answer
   without a note when its own settings say so: on a mainnet journal, which it decides from its own
   rail settings and never from the exchange's answer, and whenever `FBX_CUSTODY_REQUIRE_NOTE` is
   true (for test journals, such as S6's).
2. Steps 1 to 5 of section 5.4 against custody's own pins; refuse slot A after a slot-B note.
3. `origin` names the launch hash custody pinned from `GET journal` (`001o:287`, `:696`) and the
   generation custody has noted. A new generation follows today's `NewGeneration` path.
4. `fbx-bucket` equals custody's configured backup bucket.
5. For each record the act waits on: `s ≤ seq`, and section 6.3 proves its line.
6. The line says exactly what custody is about to do: for a deposit disposition, the rail, the
   deposit identity and its kind; for a preparation, the transaction bytes and txid; for an
   authorization, the withdrawal id, attempt, kind, destination, amount, inputs or nonce, and fence.
7. **Last:** the time test of section 5.6 on custody's own clock.

An act on no record (a cursor move over an empty batch, `003a-3:913-914`) needs steps 1 to 4 and 7.
If any step fails, custody does not act and checks again next pass. One check serves one act
(`lib.rs:2579-2580`).

**Owners.** fbx-custody-service owns the cursor gate (`pass.rs:1046-1056`) and the first-broadcast
gate (`pass.rs:2347-2356`); C1 changes both. The signing gate belongs to the 1zs manual adapter,
custody slice 18 onward, which is not built. It applies this section when it is built.

## 7. The verifier

### 7.1 One pass

A pass runs every `VERIFIER_EVERY` (10 s, `fbx-budget/src/lib.rs:332-333`).

1. Read the trusted clock. A fault, or a time at or before the saved clock floor, ends the pass.
2. If the audit latch is set (section 7.2), sign nothing.
3. Walk the source's active chain from the checkpoint, checking each backup segment's bytes,
   records, hashes, continuity, single version, compliance retention and legal hold **in the
   backup bucket only**. The walk reads up to 16 segments ahead concurrently and links them in
   order, so a walk from launch is not bound by one request at a time.
4. The walk ends one of four ways:

| Ending | Note |
| --- | --- |
| Reached the pinned head | Sign the head. |
| `Stop::Missing`: the next segment is not in the backup yet | Sign the last verified record: the prefix. |
| `Stop::Mismatch`, `Stop::Versions`, `Stop::Retention` | Sign nothing. Report an integrity breach. |
| `Stop::HeadBehind`, `Stop::HeadChanged`, any `Failure` | Sign nothing. |

5. Before the launch segment verifies, there is no note (spec 1n section 2). When nothing lies
   beyond the checkpoint, the pass re-reads the last verified object and its versions in the backup
   before it signs a fresh time.
6. Build the body with `verified_at` and its error from step 1, sign it, and post
   `{"note": "<text>"}` to `POST /internal/v1/verified_run`. A refusal or a timeout is logged and
   counted; the next pass signs again.

`Verifier::pass` changes so that `Stop::Missing` returns `run: Some(prefix)` and `verified_at:
Some(now)`, with `Verdict::Stopped(Stop::Missing(key))` kept as the reason. Every other stop and
failure keeps `Pass::nobody`.

**After a new generation** (a recovery), the verifier resumes from its checkpoint instead of
walking from launch when all of these hold: the saved last segment's key and end hash appear in the
new chain's definitions with their original generation; the backup copy of that segment is re-read
and checked as `bind_saved` does today (`verifier.rs:377-477`); and the launch is the same. The
custody list, `floor` and `published_bound` carry across. Otherwise it walks from launch.

**Walk time from launch,** for an emergency revocation or a lost checkpoint, estimated at the R2
rate of 48 ms a segment (`001zp:551`) with 16 segments in flight and 7,250 segments an hour: about
4.4 hours at one month, 2.2 days at one year, and 15 days at seven years
(`python3 -c 'print(5.22e6*.048/16/3600, 63.5e6*.048/16/86400, 444.5e6*.048/16/86400)'`). The
gates stay closed throughout. S6 measures the real rate.

### 7.2 The audit

The audit replaces 1n's hourly full listing with two passes.

| Pass | When | What it lists | What it costs to run |
| --- | --- | --- | --- |
| **Incremental** | every 15 minutes (`VERIFIER_AUDIT_EVERY`) | Both buckets' versions from a high-water mark per top-level prefix (`key-marker`), so only new keys. `verifier-notes/` keys do not rise (section 9.1), so that prefix keeps a seen-set instead (about 100 keys a day). | O(new keys); at the 250 ms peak about 3,600 keys per run per bucket, 4 pages. |
| **Full sweep** | once a day | Both whole buckets in 8 parallel key ranges. | At 7,250 segments an hour (`001zp:551`) and an assumed 0.2 s a page: about 2.2 minutes at one month, 26 minutes at one year, 3.1 hours at seven years. S3 Inventory is the later replacement. |

Both passes check what the hourly audit checks today: every version and delete marker; size and
ETag of primary against backup for keys over 15 minutes old; and they add:

1. **Locks of new keys.** For each key the incremental pass sees for the first time, it reads
   `GetObjectRetention` and `GetObjectLegalHold` on the primary and the backup copy. Replication
   copies both, so they must be equal: `PrimaryRetention` if the mode or retain-until date differs,
   `HoldDiffers` if the hold differs. The full sweep does not re-read locks (section 11, limits).
2. **Missing in primary.** A backup key with a 32-hex generation prefix and no primary key, in a
   bucket that is not a replacement: `MissingInPrimary`.
3. **`fbx-primary`.** At each incremental run's start the verifier fixes `S`, the sequence of its
   last signed note. When the run ends with no unacknowledged finding, and the high-water mark of
   the generation's prefix has passed the key of the segment ending at `S`, `fbx-primary` becomes
   `S`. Any unacknowledged finding, from either pass, sets it to 0 until a clean run.
4. **The latch.** A backup finding (second version, delete marker, weak retention or differing hold
   on the backup copy) sets a latch file, and the verifier signs nothing until the operator clears
   it with `fbx-exchange verifier clear-latch <finding>`. A listing failure or a clock fault is
   `AuditIncomplete`, not an integrity breach.

**Acknowledging a finding** (`fbx-exchange verifier ack-finding <key> <reason>`):
- Who: an operator with SSH to the verifier host. The exchange host has no path to that host (its
  security group admits SSH only from the operator's /32, section 10.1), so the exchange host alone
  cannot acknowledge.
- What may be acknowledged: `HoldDiffers`, and any finding on a key that is not a segment of the
  active chain (the verifier checks the key against the source's definitions). A finding on an
  active-chain segment cannot be acknowledged; it is repaired (Batch Replication) and a clean run
  follows.
- Record: key, finding, operator, reason and time, in the checkpoint file and the verifier's log.
  An acknowledged finding stops resetting `fbx-primary` and stops `PrimaryFinding`.

The comparison is size and ETag, as today (`audit.rs:290`). For a single-part SSE-S3 upload the
ETag is the MD5 of the bytes, which the replica keeps. The bucket policies gain a statement denying
`s3:PutObject` with an SSE-C header or any server-side encryption other than `AES256` (S5), so a
put S3 would not replicate, or whose ETag is not the MD5, is refused.

### 7.3 The checkpoint file

The file (`checkpoint.rs:117-132`) gains: `custody` (up to 512 entries), `floor`, `primary` (bucket
and sequence), the audit's high-water marks and notes seen-set, acknowledged findings,
`published_bound` (the highest sequence ever published from this bucket, for 1n's replacement
rule), and `clock_floor`.

- **The clock floor** is the `verified_at` of the last note the exchange answered 200. It is saved
  only after that 200. A pass whose time is at or before it signs nothing.
- If `clock_floor − now` exceeds 5 minutes, the verifier pages `verifier_clock_floor_ahead`. The
  documented reset, with the service stopped, is `fbx-exchange verifier reset-clock-floor`.
- A file without the new fields walks again from launch, as a file without `rails` does today
  (`verifier.rs:381-383`).

### 7.4 The binary and its settings

The verifier is a subcommand, `fbx-exchange verifier`, dispatched beside `restore`
(`main.rs:245`). The verifier role already pulls the pilot's ECR images (`main.tf:543-547`); the
subcommand reuses the chrony-fed `SystemClock` (`clock.rs:190-344`), which reads the host's chrony
through its monitoring port as the exchange does (`crates/fbx-api/src/chrony.rs`, `001p:238`).

| Setting | Meaning |
| --- | --- |
| `FBX_ENVIRONMENT` | `production` refuses `FBX_S3_PATH_STYLE`, `AWS_ENDPOINT_URL` and `AWS_ENDPOINT_URL_S3`, as the exchange does (`001n:120-124`). |
| `FBX_RETENTION_DAYS` | The required retention, read with the environment exactly as the exchange's `retention` does (`main.rs:539-541`): 2,557 in production, short in certification. |
| `FBX_VERIFIER_DEPLOYMENT` | Must equal the note key's deployment part. |
| `FBX_BACKUP_BUCKET`, `FBX_BACKUP_REGION` | The bucket the note is about. |
| `FBX_PRIMARY_BUCKET`, `FBX_PRIMARY_REGION` | Read by the audit only; signed into `fbx-primary`. |
| `FBX_METRICS_REGION` | `us-east-1`, where the alarms and the alerts topic live. |
| `FBX_VERIFIER_EXCHANGE_URL` | `https://<exchange private address>:9445`, over the peering. |
| `FBX_VERIFIER_SERVER_CA`, `FBX_VERIFIER_CLIENT_CERT`, `FBX_VERIFIER_CLIENT_KEY` | Mutual TLS, from 1p's verifier leaf (`001p:154`). |
| `FBX_VERIFIER_NOTE_KEY` | The note key file, 0600, owned by the service user. |
| `FBX_VERIFIER_STATE` | The checkpoint directory, `/opt/fbx/state/verifier` (0700). |

Each setting is required; a missing one stops the start and names it.

### 7.5 Metrics

Once a minute the verifier puts, in namespace `FBX/Verifier` in `FBX_METRICS_REGION`, every metric
below, zero included, so missing data means the verifier is gone:

| Metric | Value |
| --- | --- |
| `Heartbeat` | Notes accepted that minute. |
| `IntegrityBreach` | 1 if a pass ended in an integrity stop, a backup finding is latched, or the clock floor is over 5 minutes ahead. |
| `AuditIncomplete` | 1 if the last incremental run or the last daily sweep did not complete. |
| `OldestUnverifiedAgeSeconds` | Age of the oldest segment the verifier knows of and has not verified: `now` minus the time a pass first saw a source head at or beyond that segment. 0 when nothing is pending. It grows under a backlog even while the signed sequence keeps rising. |
| `PrimaryFinding` | Unacknowledged primary findings. |
| `FbxPrimaryLagSegments` | Segments from `fbx-primary` to the signed sequence. |

## 8. The consumers

### 8.1 The exchange's holder

`VerifiedRun` (`verified_run.rs`) holds the note's text and its parsed fields. It takes a note only
when all of these hold, checked in this order, and otherwise refuses it and keeps what it held:

1. Steps 1 to 5 of section 5.4 under `FBX_VERIFIER_NOTE_KEYS`, and not slot A after a slot-B note.
2. `origin`'s launch hash is the journal's launch record hash, and its generation is the active one.
3. `fbx-bucket` is `FBX_BACKUP_BUCKET`.
4. The journal's record at `seq` on the active chain has exactly `hash`.
5. Not behind: on the same generation `seq` is at or above the held `seq`; an equal `seq` has the
   same `hash`; and `verified_at` is at or after the held `verified_at`.
6. The exchange has a trusted time and the note is not certainly future (section 5.6).
7. Each custody line whose sequence is above the held `seq` (every line, when none is held) names
   a journal record with that kind and hash.
8. **The independent check.** When `seq` differs from the last checked one, the exchange rebuilds
   the bytes of the segment ending at `seq` from its own rows (`JournalDb::segment`, `db.rs:1218`)
   and lists the backup bucket for that key with one `ListObjectsV2` call. The backup must hold the
   key with the same size and an ETag equal to the MD5 of those bytes. **No primary call is made.**

Steps 1 and 3 need no lookup, so the signature is checked before any journal or bucket call; S3
moves today's hash lookup (`http.rs:284-297`) after step 1. Rules 2 to 6 hold spec 1o's five; the
launch hash, the time part of rule 5, and rules 1, 7 and 8 are new. A generation change drops the
held note, as today.

**What rule 8 adds.** A compromised verifier host alone cannot get a note accepted whose last
segment is absent from the backup or differs from the exchange's own bytes: signing ahead of the
backup needs the exchange host too. It does not depend on the primary, so D1 holds after an exchange
restart during a primary outage (an S3 test).

**What rule 8 does not add.** It checks only the last segment: a gap or changed segment earlier in
the prefix, versions, locks and custody lines are still the verifier's word. A compromised exchange
skips it. It uses the writer role's existing `s3:ListBucket` on the backup (`main.tf:118-123`).

"Inside" stays the address gate's test, with section 5.6's time rule, checked at use
(`verified_run.rs:61-75`). `FBX_VERIFIER_NOTE_KEYS` holds one or two vkeys separated by a space. A
mainnet start with `FBX_BACKUP_POSITION=verifier` and no key, or a key of another deployment, stops
and names the setting, beside `check_backup_position` (`http.rs:1799-1808`).

**A future-dated held note.** If the exchange took a note signed by a fast clock (both clocks
fast), rule 5 refuses every honest later note. The documented reset is to restart the exchange.

### 8.2 The routes

| Route | Change |
| --- | --- |
| `POST /internal/v1/verified_run` (verifier listener) | Body `{"note": "<text>"}` only. No client exists yet. |
| `GET /internal/v1/verified_run` (custody listener) | Adds `note`, the held text byte for byte. 503 `backup` unchanged. |
| `GET /internal/v1/records?from=&through=` (custody listener) | New, section 6.2. |
| `GET /v1/backup-position` (public) | Unchanged: five fields from the held note, never the note. |

With `FBX_BACKUP_POSITION=primary` (certification) there is no note; `GET verified_run` answers
`"note": null`.

### 8.3 Cross-repo order

Ship exchange S3 first. Today's custody ignores the new `note` field (its `VerifiedRunBody` has no
`deny_unknown_fields`, `lib.rs:632-636`), so meanwhile the trust model is today's. Custody C1 ships
next. Real money needs C1. If C1 shipped first, its gates would stay closed: safe.

## 9. Recovery step R2

**Today.** R2 skips the prefix up to the newest `audit-checkpoints/<gen>/` object and walks the rest
(`restore.rs:47-57`, `:95-128`). The object is unsigned, written by the writer role, and only the
segment ending there is checked (`001zp:804-825`).

### 9.1 Archiving notes

The exchange puts its held note under
`verifier-notes/<generation as 32 hex>/<20-digit u64::MAX − seq>-<8-hex key ID>-<20-digit primary sequence>`,
create-only, with the segments' compliance retention:

- at least once an hour (`VERIFIER_NOTE_ARCHIVE_EVERY`, 1 hour), and at once whenever the held
  note's `fbx-primary` or signing key differs from the newest archived one;
- skipping the put when that exact key already exists (`store.rs:627-645` would refuse a second
  put with different bytes as a breach).

Keys sort by sequence descending, then key ID, then `fbx-primary` ascending. So at one sequence a
reset (`fbx-primary` 0) sorts before a higher value, and a new key's note can be archived at an
unchanged sequence (T4).

### 9.2 Which prefix R2 may skip

R2 reads one archive: the bucket in `FBX_BUCKET`. It reads two listings of
`verifier-notes/<head generation>/`:

1. **Ahead.** Keys before the first possible key of the archived head's sequence (that is, notes
   claiming a later sequence). It reads at most 16; a valid one refuses and pages `r2_note_ahead`
   (the archive was truncated or the journal forked); invalid ones page `r2_note_junk` and count
   for nothing.
2. **Candidates.** From `start-after` the last possible key of sequence head + 1, in key order, at
   most 16 objects (`VERIFIER_NOTE_R2_TRIES`). Junk claiming a later sequence cannot use these up.

It takes the first candidate for which: the key matches the body (`seq`, key ID, `fbx-primary`);
steps 1 to 5 of section 5.4 pass under the pinned, unrevoked keys; `origin` names this journal's
launch and the head's generation; and `fbx-bucket` is R2's configured backup bucket
(`FBX_BACKUP_BUCKET`). No age is checked: an archived note is evidence about a locked chain, not a
gate. Then:

| R2 reads | It may skip through | Why that is covered |
| --- | --- | --- |
| The backup bucket (a region loss, or any restore from the backup) | the note's `seq` | The note is signed evidence about this archive. |
| The primary bucket named in `fbx-primary` (a disk or host loss) | `fbx-primary`'s sequence, if above 0 | The audit bound this bucket to the backup's verified prefix through that sequence. |
| Any other bucket (a replaced primary or backup) | nothing | No note binds it. |

R2 then checks, as `checkpoint` does today (`restore.rs:113-127`), that the archived segment ending
at the start sequence exists and ends with the journal's hash there, and walks to the head. A
disagreeing hash refuses and pages `r2_note_fork`. With no usable note, or a primary sequence of 0,
R2 walks from genesis within its bound (`main.rs:1128`: 350,000 records and 20 minutes; about
25,000 segments, `001zp:551-552`).

**In a region loss** only the old backup exists. The runbook sets both `FBX_BUCKET` and
`FBX_BACKUP_BUCKET` to it for R2; if `FBX_BACKUP_BUCKET` named the replacement, every note would fail
and R2 would walk from genesis.

**How far behind the start is.** On the primary path, `fbx-primary` lags its note by at most one
incremental run (15 minutes plus the run), and a changed `fbx-primary` is archived at once. So the
start is at most about 30 minutes plus the replication lag behind the head. At the 250 ms peak that
is about 7,200 segments, and at the 7,250-an-hour average about 3,600: both inside R2's 25,000. The
incremental cost does not grow with history, so this holds at one month, one year and seven years
alike, as long as no unacknowledged finding holds `fbx-primary` at 0 (the `FbxPrimaryLag` and
`PrimaryFinding` alarms page first).

**When `fbx-primary` is behind** (an unrepaired finding), a host or disk loss needs a full
`restore audit` with the exchange stopped. At the 1zp rates (about 40 minutes at 30 days and 121
minutes at 90 days, `001zp:800-801`), extended linearly: about 8 hours at one year and 57 hours at
seven years. That is the residual cost of a finding left unrepaired.

**Why not list both buckets inside R2.** At a year of history that is about 63,500 pages per bucket,
about 26 minutes even in 8 ranges at an assumed 0.2 s a page: past R2's 20 minutes. The audit does
the comparison ahead of time, incrementally.

### 9.3 When R2 refuses over its bound

A clean `restore audit` for the same head stands for R2: it walks every segment from genesis, and on
success `verify_recovery` ends the same way for both (`main.rs:1128-1175`). The 1zp runbook says so.

### 9.4 What stops, and the migration

- The exchange stops writing `audit-checkpoints/`; R2 stops reading them; `audit_checkpoint` and
  `publish_audit_checkpoint` are removed.
- `restore verify` reads `FBX_VERIFIER_NOTE_KEYS`, `FBX_VERIFIER_DEPLOYMENT` and `FBX_BACKUP_BUCKET`.
- Existing `audit-checkpoints/` objects are locked; they stay and are ignored. The real-money journal
  starts empty (`001zp:280-283`).
- `verifier-notes/` is never a cut source. The cut stays 1n's: the backup chain's first gap
  (`001n:216-221`). `new-generation` also refuses a cut below the newest valid archived note's `seq`.
- Recovery's segment reads skip prefixes that are not a generation (`store.rs:191-224`, `:137`,
  `:165`).
- The rig rehearsal (`rehearsal.py:645-661`) waits for a signed note from a rig verifier with a rig
  key (S4).
- After an emergency revocation every archived note may be signed by the revoked key; R2 then walks
  from genesis, or a clean `restore audit` stands for it.

### 9.5 Bucket replacement

A replaced backup bucket has a new name. Notes for the old bucket fail rule 3 and custody's step 4,
so the gates close until the verifier has walked the new bucket through `published_bound`
(1n's rule, carried in the checkpoint file) and custody is redeployed with the new name. The
replacement manifest includes every `verifier-notes/` object, so the audit does not flood with
`MissingInBackup`. A replaced primary bucket has a new name too, so no existing `fbx-primary` covers
it until the audit binds it.

## 10. Deployment

### 10.1 Host, network and egress

| Part | What |
| --- | --- |
| VPC | `fbx-pilot-verifier`, `10.82.0.0/16`, us-west-2, with DNS support and DNS hostnames on; one public subnet `10.82.0.0/24`; an internet gateway; an S3 gateway endpoint for us-west-2 (free). |
| Peering | `aws_vpc_peering_connection` from the verifier VPC to the exchange's VPC in us-east-1 (today its default VPC, `172.31.0.0/16`), accepted by `aws_vpc_peering_connection_accepter`. |
| Routes | Verifier subnet: the exchange's private address /32 to the peering, `0.0.0.0/0` to the internet gateway. Exchange VPC: the verifier's private address /32 to the peering. No /16 is routed, so the verifier cannot reach the rest of the default VPC. |
| Verifier egress | TCP 443 to `0.0.0.0/0`: ECR (API, registry and its layer bucket in us-east-1), S3 in us-west-2 (through the endpoint) and us-east-1 (the audit), CloudWatch in us-east-1, STS. TCP 9445 to the exchange's private /32 only. Nothing else. |
| Verifier ingress | TCP 22 from the operator's /32. |
| Exchange ingress | TCP 9445 from the verifier's private /32, by `aws_instance.verifier[0].private_ip` (cross-region peering cannot reference the other region's groups). |
| Listener | The exchange's verifier listener on port 9445 of its private address, by a new overlay `deploy/aws/compose.pilot-verifier.yaml` (as the custody overlay does for 9443). It answers only 1n's two calls, over mutual TLS with `verifier_ca`. Traffic to the Elastic IP on 9445 lands on the same private address and the group refuses it. |
| Server name | The verifier dials the exchange's private address; the server certificate carries it as an IP SAN, or the verifier pins the server key. S5 tests one. |
| Host | `t4g.small`, Ubuntu, 20 GB encrypted root, IMDSv2, Elastic IP, all with `count` on `verifier_host`. Start order: chrony, then `fbx-verifier.service`, the `fbx-exchange` image by digest. |

**Why 443 to everywhere.** ECR, CloudWatch and STS have no stable prefix list. Interface endpoints
would cost hourly per service and zone. 443 to `0.0.0.0/0` through the internet gateway costs
nothing beyond the public IPv4 already counted, and mutual TLS and SigV4 protect what is sent.

**Time and DNS.** chrony uses the Amazon Time Sync endpoint, a link-local address
(`deploy/aws/chrony.host.conf`, `pilot-common.yml:25-46`). DNS uses the VPC's Route 53 Resolver.
Our understanding is that security groups do not filter either path; **to confirm in S6** by the
connectivity test. If they are filtered, egress adds UDP 123 to the time endpoint's /32.

When 1p slice 9d moves the exchange to `10.81.0.0/16`, the peering, the routes and the rule move
with it; `10.82.0.0/16` overlaps neither range. Peering adds no hourly charge.

### 10.2 IAM and bucket policy

`fbx-pilot-verifier`, replacing `main.tf:133-149`:

| Statement | Effect | Actions | Resource |
| --- | --- | --- | --- |
| `ReadBackup` | Allow | `s3:GetObject`, `s3:GetObjectVersion`, `s3:GetObjectRetention`, `s3:GetObjectLegalHold` | backup objects |
| `ListBackup` | Allow | `s3:ListBucket`, `s3:ListBucketVersions`, `s3:GetBucketLocation`, `s3:GetBucketVersioning`, `s3:GetBucketObjectLockConfiguration` | backup bucket |
| `AuditPrimary` | Allow | `s3:ListBucket`, `s3:ListBucketVersions`, `s3:GetObjectRetention`, `s3:GetObjectLegalHold`, `s3:GetReplicationConfiguration` | primary bucket and objects; no `s3:GetObject` |
| `Metrics` | Allow | `cloudwatch:PutMetricData` with `cloudwatch:namespace` = `FBX/Verifier` | `*` |
| `NeverSecrets` | Deny | `ssm:*`, `secretsmanager:*`, `kms:Decrypt` | `*` |
| `NeverDatabaseBackup` | Deny | `s3:*` | the database-backup bucket and its objects (`recovery.tf:32`) |
| `NeverWrite` | Deny | `s3:Put*`, `s3:Delete*`, `s3:BypassGovernanceRetention`, `s3:Replicate*` | `*` |

The role keeps `AmazonEC2ContainerRegistryReadOnly`. The records buckets use SSE-S3, so reads need
no KMS. The host is administered by SSH; if it moves to Session Manager, the `ssm:*` deny must
narrow to parameter reads and `ssm:SendCommand`. The writer role gains `cloudwatch:PutMetricData`
limited to `FBX/VerifierHeld`. Both records buckets' policies gain `DenyUnreplicatedPuts`: deny
`s3:PutObject` when `s3:x-amz-server-side-encryption-customer-algorithm` is present, or when
`s3:x-amz-server-side-encryption` is present and not `AES256`. IAM Access Analyzer validates all of
them before apply (`001n:290`).

### 10.3 Alarms

All in us-east-1, `treat_missing_data = breaching`, with `count` on `verifier_host`. "Page" sends to
`fbx-pilot-alerts`; "warn" has no action and shows on the alarm list.

| Alarm | Metric | Fires | Kind |
| --- | --- | --- | --- |
| `fbx-pilot-verifier-heartbeat` | `Heartbeat`, Sum, 60 s | below 1 for 2 periods: about 3 minutes before the gates close | page |
| `fbx-pilot-verifier-integrity` | `IntegrityBreach`, Maximum, 60 s | 1 or more for 1 period | page |
| `fbx-pilot-verifier-lag-warn` | `OldestUnverifiedAgeSeconds`, Maximum, 60 s | above 60 for 2 periods | warn |
| `fbx-pilot-verifier-lag` | `OldestUnverifiedAgeSeconds`, Maximum, 60 s | above 170 for 2 periods | page |
| `fbx-pilot-verifier-audit` | `AuditIncomplete`, Maximum, 900 s | 1 for 2 periods | page |
| `fbx-pilot-verifier-primary-finding` | `PrimaryFinding`, Maximum, 900 s | 1 or more for 1 period | page |
| `fbx-pilot-verifier-primary-lag` | `FbxPrimaryLagSegments`, Maximum, 900 s | above 20,000 for 2 periods (80% of R2's 25,000) | page |
| `fbx-pilot-verifier-held-note-age` | `FBX/VerifierHeld HeldNoteAgeSeconds`, Maximum, 60 s | above 60 for 2 periods | page |
| `fbx-pilot-verifier-two-keys`, `fbx-pilot-custody-two-keys` | `PinnedNoteKeys` from the exchange host, and from custody, Minimum, 1 day | 2 for 7 periods | page |

**The lag page's number.** A record waits on the gates for as long as its segment is unverified,
and a gate refuses at 5 minutes (`VERIFIED_RUN_MAX_AGE`). The page must arrive before an unverified
segment reaches that age: 300 s, less the alarm's two 60-second periods, less one 10-second pass,
leaves 170 s. The warning at 60 s keeps 1n's "pending over 60 seconds" without paging on a normal
replication tail. S6 measures the real tail at pilot load.

The `FBX/VerifierHeld` metrics come from a timer on the exchange host, like the database-backup
freshness timer (`001zp` section 3.2): the held note's age (86,400 on a 503) and the number of keys
in `FBX_VERIFIER_NOTE_KEYS`, which the restore command uses too, so R2's pins are covered. Custody
(C1) puts its own `PinnedNoteKeys` in `FBX/CustodyHeld`. S5 confirms that CloudWatch accepts seven
one-day periods; if not, the runbook's weekly check replaces that alarm. The replication alarms stay
(`main.tf:664-703`).

### 10.4 Keys: making, rotating and revoking

**Making.** The owner runs `fbx-operator note-key <deployment>-<n>` (new in S1) on the offline
device. It prints the vkey and writes the private file. Ansible copies the file once, with
`no_log`, from an operator-local path to `/opt/fbx/state/verifier/note.key` (0600, `fbx`). It is
never in git, Terraform state or Ansible variables (`001p` section 5).

**Rotating** (planned, old key trusted):

1. Make key `-2`. Pin it as slot B on the exchange, custody and R2's settings. Deploy.
2. Switch the verifier's key file. Notes are now signed by slot B; the exchange archives one at
   once, even at an unchanged sequence (section 9.1).
3. **Ratchet.** Once the holder or custody accepts a slot-B note, it refuses slot-A notes
   (`note_retired_key`). After a restart it re-arms on the first slot-B note, within one pass.
4. Check that slot-B note in **both** buckets: `aws s3api get-object-retention` on the primary key
   shows `COMPLIANCE` with the segments' date, and the same key exists in the backup with the same
   ETag.
5. Remove slot A everywhere and deploy. The two-keys alarm pages if this waits 7 days.

**Emergency revocation** (key stolen or suspected, so old signatures cannot be trusted):

1. Remove that key's pin at once from the exchange, custody and R2. All gates close.
2. R2 ignores every note signed by the revoked key, archived ones included (section 9.4).
3. Build a new verifier host with a new key. Its old checkpoint file is not trusted, so it walks
   from launch, and the gates stay closed for that walk (section 7.1: about 4.4 hours at one month,
   2.2 days at one year).

## 11. Threat model

"Before" is specs 1n and 1o as written: an unsigned five-field position and unsigned R2
checkpoints. "After" is this plan. **The verifier is a trusted signer:** a valid signature proves
who signed, not that the signer read the bucket.

| Who | Before: can make the system believe | After: can make the system believe |
| --- | --- | --- |
| **Compromised exchange host** (writer role, journal, its own TLS keys) | Any fresh position, by setting its in-memory holder; custody then signs and broadcasts records the backup lacks. A different record at a sequence custody acts on. A forged `audit-checkpoints/` object, so R2 skips the prefix. | Nothing fresh: it holds no note key. It can withhold notes (gates close: safe), replay an older valid one (stale at use, or a shorter prefix), or archive an older note so R2 skips less or uses an older `fbx-primary`. A fake record line fails custody's hash proof. It still defeats its own address gate and anything not gated. |
| **Compromised verifier host alone** (note key, read-only S3, verifier TLS leaf) | Any position whose record the exchange has. | It can sign a prefix the backup does not fully hold, with any past time: rule 8 stops only a missing or different *last* segment. An honest exchange still refuses a note whose head or custody lines disagree with its journal (rules 4 and 7), so custody acts only on journaled records. It can sign `fbx-primary` falsely, so R2 skips a primary prefix that was not checked; the genesis audit before money (1zp section 13) still walks it. |
| **Both hosts compromised** | Everything above. | **Custody can be made to act on a made-up record:** the verifier signs a custody line, and the exchange skips rules 4, 7 and 8 and serves a matching made-up line. Custody's other checks still apply (the lease, its own terms, 1zs's owner inventory and the hardware wallet under Variant M). |
| **Lying storage provider** | That a missing or changed copy is present. | It can hide or delay objects: the note stays behind (safe). Wrong bytes fail the hash walk. It can claim a lock or copy it does not keep; only restore drills (`001n` section 4) test that. Residual. |
| **AWS account administrator** (shared account, D10) | Everything. | Still everything. They can snapshot the verifier's volume and read the key, change roles, policies, alarms and pins, stop either host, and turn off CloudTrail. Compliance mode stops them shortening a lock or deleting a locked version, even as root. Accepted for the pilot. |

**Limits of what a note and R2 prove.**
- The guarantee does not cover administrator-level changes to bucket policies, roles or
  replication made after a check.
- Lock metadata is mutable where the rules allow: the operator role can change legal holds
  (`main.tf` operator policy), and the audit reads locks only when it first sees a key. A later
  hold change on an old key is not seen; compliance retention cannot be shortened.
- R2 does not consult the newest audit state. It can use an older valid signed note, and that
  note's `fbx-primary`, after a later finding. That lets R2 skip a primary prefix the audit once
  found equal. It does not let R2 skip anything no signed note covered, and it does not touch the
  backup path. A reset reaches R2 as soon as the exchange archives the next note, at once on any
  change of `fbx-primary` (section 9.1); a compromised exchange can delay that (row 1).
- ETag equality is MD5 for these uploads. Equal size and MD5 for different bytes would need a
  crafted collision written past the create-only, delete-denying policy, an administrator's power.

**Production items, not pilot:**
- **A second witness:** an independent verifier with its own key, host and account, whose
  signature custody and R2 also require. C2SP notes carry several signatures.
- **A separate account for the verifier.** Plan 1zze (`specs/001zze-production-records.md`, branch
  `q/27`) puts production in its own account, away from the pilot, with the exchange and verifier
  together; a verifier account apart from the exchange's is a further item on top of 1zze.

## 12. Failure modes

"Closed" means the gate refuses; "prefix" means records up to the note's sequence pass and later
ones wait. Custody's gates (deposit cursor, signing authorization, first broadcast) follow one
rule. Trading is never gated.

| Event | Verifier | Exchange address gate | Custody gates | Alarm |
| --- | --- | --- | --- | --- |
| Verifier down | No notes. | Held note ages; closed 5 minutes after `verified_at`. | Same, on custody's clock. | Heartbeat, held-note age |
| Bucket lag, steady or growing | Signs the prefix each pass. | Prefix. | Prefix, by exact record. | Lag warn at 60 s, lag page at 170 s |
| Gap (a copy failed) | Signs the prefix, still fresh. | Prefix; later records wait for Batch Replication. | Same. | Replication failure, lag |
| Mismatch, second version, delete marker or weak lock in the backup (walk or audit) | Signs nothing; latched if from the audit. | Closed at 5 minutes. | Same. | Integrity, then heartbeat |
| Primary bucket outage, with or without an exchange restart | Unaffected (D1); the audit fails. | Prefix: rule 8 reads only the backup. | Prefix. | Audit incomplete |
| A finding on the primary | Unaffected; `fbx-primary` held at 0 until repaired or acknowledged. | Unaffected. | Unaffected. | Primary finding, then primary lag |
| More than 512 gated records in one pass, or custody returns after a backlog | Unaffected. | Unaffected. | Older records proven by hash chain. | `custody_record_unproven` after 30 passes |
| Exchange unreachable from the verifier | No definitions, no new note. | If up, its held note ages and closes at 5 minutes. | Same. | Heartbeat, held-note age |
| Exchange restarts | Next pass's note is taken (10 s). | Closed until then. | Same. | None |
| Recovery (new generation) | Resumes from its checkpoint, or walks from launch (section 7.1). | Closed until a note of the new generation. | Same; custody re-learns positions. | Heartbeat during a walk |
| Clock fault on the verifier, or clock behind its floor | Signs nothing. | Closed at 5 minutes. | Same. | Heartbeat; integrity if the floor is over 5 minutes ahead |
| Clock fault on the exchange | Notes refused (`note_clock`). | Closed. | `GET verified_run` answers 503. | Held-note age |
| Clock fault on custody | Unaffected. | Unaffected. | Closed. | Custody's own clock page |

## 13. Format gate (spec 001a)

This plan changes **no journal record, no replay acceptance rule and no snapshot encoding.**

- The note is not a record. It is held in the exchange's memory, served by a route, and stored as
  an object under `verifier-notes/`. Replay and snapshot restore never read it; recovery's segment
  reads skip non-generation prefixes (section 9.4).
- The verifier's checkpoint file is the verifier's own file (`001n:153-156`); it gains fields.
- R2's starting point changes. R2 is a check before reopening, not replay.
- The records route reads stored lines and writes nothing. Rule 8 rebuilds segment bytes from
  existing rows and writes nothing.

`git diff 1e088cd3 -- crates/fbx-journal check/journal_lines.py check/snapshot_encoding_*.py`
must stay empty through every slice; each slice's PR states that it is.

## 14. Cost

Estimate, USD a month, first month. It reuses 1n section 5's rates (fetched 2026-11-16) and its
workload (432,720 objects a month). Recheck at apply time; this is not a quote.

| Item | Calculation | Month |
| --- | --- | ---: |
| Verifier EC2 | Oregon `t4g.small`, $0.0168/hour × 720 | $12.10 |
| Disk and public IPv4 | 20 GB gp3 $1.60; $0.005/hour × 720 $3.60 | $5.20 |
| Backup reads | Four GET-class per object (1n) | $0.69 |
| Backup version checks | One LIST per new object, $0.005/1,000 × 432,720 | $2.16 |
| Audit listings | Incremental runs about 6,600 LISTs; daily sweeps about 13,000 in the first month (`python3 -c 'print(216e3/1000*2*30)'`); at $0.005/1,000 | $0.10 |
| Lock reads | Four GET-class per new object (two buckets, retention and hold), $0.004/10,000 × 1,730,880 | $0.69 |
| Holder's rule 8 | One LIST per note with a new sequence, at most 259,200 × $0.005/1,000 | $1.30 |
| Custom metrics and alarms | Nine metrics (six verifier, two exchange host, one custody) × $0.30; ten alarms (two-keys counts twice) × $0.10 | $3.70 |
| Metric calls | Three hosts, once a minute: 129,600 × $0.01/1,000 (rate to confirm) | $1.30 |
| Notes across regions | Worst case 49 KB × 8,640 a day × 30 at $0.02/GB | $0.25 |
| **Total** | `python3 -c 'print(round(12.10+5.20+0.69+2.16+0.10+0.69+1.30+3.70+1.30+0.25,2))'` | **~$27.49** |

The daily sweep grows with retained objects: at seven years, 36.35 million objects per bucket
(`001n:246`) give about 2.18 million LISTs a month, about $10.90 (`python3 -c 'print(36.35e6/1000*2*30*0.005/1000)'`),
against 1n's $261.72 for hourly full listings (`001n:268`).

**One-off, for S6:** a `t3.small` exchange host in us-east-1 for about a week, $0.0208/hour × 168,
with 20 GB gp3 and a public IPv4 for the week: about $3.49 + $0.37 + $0.84 = **~$4.70**. The proof
buckets hold a few thousand small objects for one day. S6 also measures the real request count per
segment on S3 and prices it at four segments a second.

## 15. Slices

Order: S1, S2, S3, then custody C1, then S4, S5, S6. Each slice commits failing tests first, then
code; every test it touches must fail without its code. "Offline" means PostgreSQL and two MinIO
servers on the box or CI, standing in for the two regions.

**S2's first step is a spike:** two MinIO servers, versioned, Object Lock in compliance mode, with
`mc replicate add` between them. Pin whether MinIO replicates the lock and the hold, and how late.
If it cannot, the harness copies each object with its retention (`tests/support/mod.rs:142`,
`copy_to_backup`) on a seeded delay, and the slice states that replication timing is simulated.

### S1. The signed note (class A)

- **Files.** New `crates/fbx-note` (format, sign, verify, refusal codes, the time rule and the chain
  proof; it depends on nothing in the workspace, so custody can use it); vectors; `fbx-budget`
  constants; `fbx-operator note-key`; `check/fbx_note.py` and its selftest, an independent Python
  check of the vectors using `check/ed25519_rfc8032.py`.
- **Spike first.** The `signed_note` crate and Go's `sumdb/note` against the vectors.
- **Tests.** `the_worked_example_verifies_byte_for_byte`;
  `a_note_signed_by_go_sumdb_note_with_the_same_key_verifies`;
  `a_note_signed_by_either_pinned_key_verifies`;
  `a_flipped_body_byte_is_refused_as_a_bad_signature`;
  `a_pinned_keys_failing_signature_refuses_the_note_beside_a_good_one`;
  `a_signature_by_an_unknown_key_alone_is_refused`;
  `a_known_name_with_another_key_id_is_ignored`;
  `non_canonical_base64_is_refused`;
  `a_control_character_or_a_missing_final_newline_is_refused`;
  `custody_lines_out_of_order_or_outside_floor_and_seq_are_refused`;
  `an_unknown_kind_is_ignored_not_refused`;
  `more_than_512_custody_lines_or_a_note_over_64_kib_is_refused`;
  `the_example_deployment_is_refused_everywhere`;
  `a_key_of_another_deployment_cannot_be_pinned`;
  `a_note_at_the_age_limit_is_refused_when_both_errors_point_against_it`;
  `a_note_ahead_within_both_errors_is_accepted`;
  `a_note_ahead_beyond_both_errors_is_refused_as_future`;
  `a_chain_proof_reaches_an_unlisted_record_from_a_signed_anchor`;
  `a_chain_proof_with_one_changed_line_fails`.
- **Wrong builds to plant.** Sign the body plus the empty line; key ID without `0x0A`; accept the
  first good signature and skip a failing one; accept non-canonical base64; ignore clock error;
  refuse an unknown kind; check `prev` against the wrong neighbour.
- **Offline:** all.

### S2. The binary, the loop, the prefix fix and the audit (class A)

- **Files.** `crates/fbx-verifier/src/verifier.rs` (prefix on `Stop::Missing`; backup-only position
  path; read-ahead; resume across a generation; the custody list), `checkpoint.rs`, `audit.rs`
  (incremental and daily passes, lock comparison, `MissingInPrimary`, `fbx-primary`, the latch,
  acknowledgements), a new `src/run.rs` (loop, signing, posting, clock floor, metrics),
  `crates/fbx-api/src/main.rs` (`verifier`, `clear-latch`, `ack-finding`, `reset-clock-floor`), the
  crate README.
- **Approved test edits** (only the expectation this plan changes): the gap test
  (`tests/pass.rs:41`) now expects the prefix run at 10 with a `verified_at`;
  `a_changed_primary_legal_hold_stops_an_idle_pass` (`:190`) and
  `a_second_version_in_the_primary_stops_the_pass` (`:377`) become audit findings that leave the
  run. Each is renamed for its new outcome.
- **Tests.** `a_gap_signs_the_verified_prefix_and_then_the_head_once_filled`;
  `under_steady_load_with_replication_lag_every_pass_signs_a_note` (a writer cuts a segment every
  250 ms for 120 s with replication 2 to 5 s behind, seeded; every pass signs and the held note is
  never older than two passes);
  `a_growing_backlog_raises_the_oldest_unverified_age_while_the_sequence_still_rises`;
  `a_stopped_primary_does_not_stop_the_note`;
  `a_backup_mismatch_second_version_delete_marker_or_weak_lock_signs_nothing`;
  `an_audit_finding_in_the_backup_latches_until_cleared`;
  `a_primary_second_version_is_an_audit_finding_not_a_stopped_note`;
  `a_changed_primary_legal_hold_is_an_audit_finding`;
  `a_segment_missing_from_the_primary_resets_fbx_primary_and_pages`;
  `the_incremental_audit_lists_only_keys_past_each_mark`;
  `the_lock_check_sees_each_new_verifier_note_once`;
  `a_clean_incremental_run_raises_fbx_primary_to_the_sequence_fixed_at_its_start`;
  `the_daily_sweep_finds_a_delete_marker_on_an_old_key_and_resets_fbx_primary`;
  `an_acknowledged_finding_on_a_non_segment_key_stops_resetting_fbx_primary`;
  `a_finding_on_an_active_chain_segment_cannot_be_acknowledged`;
  `a_clock_fault_or_a_clock_behind_the_floor_signs_nothing`;
  `the_clock_floor_is_saved_only_after_the_exchange_answers_200`;
  `a_floor_more_than_five_minutes_ahead_pages_and_reset_clears_it`;
  `the_note_lists_every_gated_record_through_its_sequence_and_raises_the_floor_past_512`;
  `one_pass_over_more_than_512_gated_records_lists_the_newest_and_sets_the_floor`;
  `a_restart_keeps_the_custody_list_from_the_checkpoint_file`;
  `after_a_recovery_the_verifier_resumes_when_its_last_segment_is_inherited`;
  `after_a_recovery_that_drops_its_last_segment_the_verifier_walks_from_launch`;
  `a_checkpoint_without_the_new_fields_walks_again_from_launch`;
  `the_required_retention_follows_fbx_retention_days`;
  `production_refuses_a_custom_storage_endpoint`;
  `a_refused_or_timed_out_post_is_signed_again_next_pass`;
  `every_minute_puts_the_six_metrics`, against a local listener that speaks the CloudWatch query
  protocol.
- **Wrong builds to plant.** Sign the pinned head instead of the prefix; sign a prefix after a
  mismatch; refresh `verified_at` after a failed read; keep a primary read on the position path;
  save the clock floor before the 200; measure lag as time since the sequence rose; raise
  `fbx-primary` after a run with a finding; resume without re-reading the backup copy.
- **Offline:** all but real CloudWatch, which S6 shows.

### S3. The consumers (class A)

- **Files.** `crates/fbx-api/src/verified_run.rs` (holds the note; rules 1 to 8; the time rule in
  "inside"; the ratchet), `internal_protocol.rs`, `service.rs`, `http.rs` (signature before lookups;
  custody-line lookups; rule 8; `check_backup_position` gains the key checks), `internal.rs` (records
  route), `main.rs` (`FBX_VERIFIER_NOTE_KEYS`, `FBX_VERIFIER_DEPLOYMENT`), the exchange-host timer.
- **Approved test edits** (each moves from a five-field submission to a signed note made with a test
  key; the outcome each asserts stays): in `crates/fbx-api/tests/http.rs`,
  `deposit_address_is_pending_until_its_record_is_verified`,
  `deposit_address_uses_the_configured_backup_position_from_start`,
  `address_waiting_for_archive_is_rechecked_after_checkpoint_stales`,
  `restored_deposit_address_stays_pending_until_verified`,
  `recovered_deposit_address_stays_pending_until_new_generation_is_verified`,
  `deposit_address_fails_closed_when_time_is_stale_future_or_untrusted`,
  `verifier_submissions_are_checked_against_the_journal_and_keep_the_latest`,
  `address_waiting_for_archive_is_pending_after_recovery`, the helper `recovery_wait_binding_case`,
  `verified_run_fails_closed_when_missing_stale_or_on_another_generation`,
  `the_bound_and_generation_guard_the_held_run`, `primary_verified_run_tracks_the_acknowledged_checkpoint`,
  the helpers `verified_run_submission`, `post_submission`, `post_is_refused_checkpoint` and
  `public_backup_position`, `off_chain_checkpoints_keep_the_first_holder`,
  `equal_sequence_repeats_and_future_time_is_refused`, `malformed_submissions_are_refused`,
  `verifier_fails_closed_without_the_journal_or_trusted_time`,
  `a_refused_checkpoint_preserves_the_holder_and_recovery_drops_it`,
  `a_survivor_checkpoint_naming_the_active_generation_is_accepted_after_recovery`,
  `deposit_address_answers_name_the_account_they_are_for`,
  `status_answers_the_true_state_stopped_and_every_route_answers_stopped_as_unknown` and
  `a_backup_position_not_yet_known_carries_retry_after_and_its_outcome`; the holder tests in
  `tests/verified_run.rs` and the submission cases in `tests/internal_protocol.rs`. S3 lists the
  final set from `grep -n 'verified_run\|VerifiedRunSubmission\|backup-position' crates/fbx-api/tests/*.rs`.
- **Tests.** `the_holder_takes_only_a_note_signed_by_a_pinned_key`;
  `the_signature_is_checked_before_any_journal_or_bucket_lookup`;
  `a_replayed_older_note_moves_neither_the_held_position_nor_its_time`;
  `a_note_for_another_launch_generation_or_bucket_is_refused`;
  `a_note_whose_custody_line_disagrees_with_the_journal_is_refused`;
  `a_note_whose_last_segment_is_missing_from_the_backup_or_differs_from_the_journal_is_refused`;
  `after_an_exchange_restart_during_a_primary_outage_the_holder_takes_a_note`;
  `after_a_slot_b_note_a_slot_a_note_is_refused`;
  `the_custody_listener_returns_the_held_note_byte_for_byte`;
  `the_public_route_keeps_five_fields_and_never_shows_the_note`;
  `a_fresh_behind_note_shows_an_address_inside_it_and_hides_one_after_it`;
  `five_minutes_after_verified_at_less_both_errors_the_address_is_hidden`;
  `a_mainnet_start_without_a_note_key_or_with_another_deployments_key_is_refused`;
  `the_records_route_returns_stored_lines_within_its_record_and_byte_caps`;
  `the_verifier_listener_still_serves_only_its_two_calls`;
  `the_host_timer_puts_the_held_note_age_and_the_pinned_key_count`.
- **Wrong builds to plant.** Check age at acceptance only; skip the signature when the bucket
  matches; accept an equal `seq` with an older time; re-serialise the note; serve the note on the
  public route; list the primary in rule 8; return `Record::to_line` instead of the stored line.
- **Offline:** all, with the S2 binary as the real verifier.

### C1. Custody (fbx-custody repo, class A)

- **Files.** `crates/fbx-custody-service/src/lib.rs` (`VerifiedRunBody`, `Gate::check_all`, the
  records call, the chain proof with per-record state), `src/pass.rs` (cursor and broadcast gates),
  settings for two pinned vkeys, the deployment, the backup bucket and `FBX_CUSTODY_REQUIRE_NOTE`;
  the `FBX/CustodyHeld PinnedNoteKeys` metric. The signing gate follows with the 1zs adapter.
  `fbx-note` comes as a git dependency on fbx-exchange at a pinned commit, with the vector test in
  custody's CI; custody's CI needs a read key for this repo (an owner item).
- **Tests.** `custody_advances_the_cursor_only_when_every_disposition_is_listed`;
  `custody_moves_the_cursor_over_an_empty_batch_on_a_fresh_valid_note`;
  `custody_broadcasts_only_when_its_exact_preparation_is_in_a_fresh_signed_note`;
  `custody_refuses_a_note_the_exchange_holds_but_custody_finds_stale_on_its_own_clock`;
  `custody_refuses_a_record_line_whose_hash_is_not_listed_or_proven`;
  `custody_refuses_an_unsigned_or_unknown_key_note`;
  `custody_on_a_mainnet_journal_or_with_require_note_refuses_an_answer_without_a_note`;
  `after_a_600_output_deposit_custody_proves_the_oldest_dispositions_by_chain`;
  `a_batch_proof_spanning_passes_keeps_each_pending_records_hash`;
  `after_a_backlog_of_513_gated_records_custody_proves_its_pending_record`;
  `an_unproven_record_pages_after_30_passes`;
  `the_age_test_runs_after_the_records_call`.
- **Wrong builds to plant.** Trust the exchange's five fields; check age once per pass; hash a
  parsed record instead of the line's bytes; read "mainnet" from the exchange's answer; keep only
  the lowest proven point.
- **Offline:** regtest and the S3 exchange, as custody's suites run today.

### S4. R2 trusts only signed notes (class A)

- **Files.** `crates/fbx-io/src/restore.rs` (section 9.2), `store.rs` (`verifier-notes/` put, skip
  and read; remove the audit-checkpoint pair), `crates/fbx-api/src/http.rs` (stop publishing;
  archive notes per section 9.1), `main.rs` (`restore verify` reads the keys; `new-generation`'s cut
  rule), `check/recovery/rehearsal.py`, the rig verifier with a rig key
  (`FBX_VERIFIER_DEPLOYMENT=rig`), and the 1zp runbook text (including the region-loss bucket
  settings).
- **Approved test edits.**
  `recovery_refuses_the_prefix_breach_when_the_archive_checkpoint_hash_is_forged`
  (`crates/fbx-io/tests/bounded_start.rs:1475`) plants a note that is validly signed but carries a
  hash that disagrees with the archive, and now expects `r2_note_fork`;
  `recovery_verifies_only_the_bounded_suffix_and_latches_a_breach` (`:1511`) plants a signed note at
  `key(5)` in place of its unsigned checkpoint;
  `recovery_rail_gate_refuses_a_forged_head_checkpoint_until_genesis_is_audited`
  (`crates/fbx-server/tests/writer.rs:12208`) plants an unsigned checkpoint and no note: its R2
  assertions change from `from == Some(head)` and `segments == 0` to `from == None` and the full
  segment count, and its rail refusal stays.
- **Tests.** `r2_from_the_backup_trusts_a_signed_note_and_walks_only_the_suffix`;
  `r2_from_the_primary_skips_only_through_fbx_primary`;
  `r2_from_a_primary_other_than_the_one_named_skips_nothing`;
  `r2_from_the_primary_with_fbx_primary_zero_walks_from_genesis`;
  `a_primary_segment_missing_below_the_note_is_not_skipped`;
  `a_forged_unsigned_audit_checkpoint_no_longer_shortens_r2`;
  `a_note_by_an_unpinned_or_revoked_key_is_ignored`;
  `a_note_for_another_bucket_is_ignored`;
  `a_valid_note_ahead_of_the_archived_head_refuses_and_pages`;
  `junk_keys_ahead_of_the_head_do_not_use_up_r2s_tries`;
  `r2_tries_at_most_16_note_objects`;
  `the_exchange_archives_hourly_skips_an_unchanged_key_and_archives_at_once_on_a_new_fbx_primary_or_key`;
  `a_new_key_note_is_archived_at_an_unchanged_sequence`;
  `existing_audit_checkpoints_stay_and_are_never_read`;
  `over_its_bound_r2_refuses_then_a_clean_restore_audit_reopens_the_same_head`;
  `the_rehearsal_reaches_reopening_on_a_rig_verifiers_note`.
- **Wrong builds to plant.** Take the newest object without a signature; skip through `seq` when
  reading the primary; ignore `fbx-primary`'s bucket; count junk keys ahead as tries; take a note of
  another generation or beyond the head.
- **Offline:** all.

### S5. Deploy (class A for IAM; class B for the rest)

- **Files.** `deploy/aws/terraform/pilot/main.tf` (the verifier VPC with DNS on, subnet, gateway,
  S3 endpoint, peering and accepter, /32 routes, groups and egress; section 10.2's policies and
  `DenyUnreplicatedPuts`; the alarms with `count`; `verifier_proof` for S6), `tests/records.tftest.hcl`,
  `deploy/aws/ansible/verifier.yml` (key file with `no_log`, unit, image by digest),
  `deploy/aws/compose.pilot-verifier.yaml`, `pilot-phase.yml`, the exchange-host timer, the runbook.
- **`verifier_proof`** (default false) builds: the proof pair
  `fbx-pilot-verifier-proof-{primary,backup}-688090942172-<region>-an` (versioned, compliance lock,
  1-day default retention, replication with RTC); their own bucket policies, copied from the
  records pair (deny deletes, create-only, compliance lock, `DenyUnreplicatedPuts`); their own roles
  (`fbx-pilot-proof-writer`, `fbx-pilot-proof-replication`) and a proof statement on the verifier
  role; and the short-lived exchange host `fbx-pilot-proof-exchange` (`t3.small`, us-east-1, the
  default VPC, the proof writer role), with a /32 route and a 9445 rule like the main exchange's.
- **Approved test edits.** `the_verifier_reads_both_buckets` (`records.tftest.hcl:226`) becomes
  `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary`;
  `the_verifier_host_is_off_by_default` and `the_verifier_host_switch_builds_it` (`:623`, `:645`)
  gain the VPC, peering and alarms in their counts.
- **Tests.** `the_verifier_cannot_write_or_delete` (kept);
  `the_verifier_role_denies_ssm_secrets_and_the_database_backup_bucket`;
  `the_verifier_vpc_does_not_overlap_has_dns_on_and_routes_only_32s_to_the_peering`;
  `the_verifier_egress_is_443_to_anywhere_and_9445_to_the_exchange_alone`;
  `only_the_verifier_private_address_reaches_port_9445`;
  `the_verifier_refuses_a_server_certificate_that_does_not_name_the_exchange`;
  `both_records_buckets_deny_sse_c_and_non_aes256_puts`;
  `the_alarms_are_in_us_east_1_breach_on_missing_data_and_follow_verifier_host`;
  `the_proof_switch_builds_its_own_buckets_policies_roles_and_host_and_nothing_else`;
  `the_verifier_key_file_is_0600_owned_by_the_service_user_and_never_logged`.
- **Checks.** `terraform test`, `ansible-playbook --check`, `check/pilot_rollout_selftest.py` via
  `run-ci`, IAM Access Analyzer. The IAM and bucket-policy diff gets its own class A review.
- **Offline:** everything but AWS's enforcement.

### S6. Prove it on AWS (owner-authorised apply)

S6 never uses the pilot's production records buckets, whose objects lock for seven years. It uses
the proof pair and `fbx-pilot-proof-exchange`, running a certification-profile journal on testnet
rails with `FBX_RETENTION_DAYS=1` for both the exchange and the verifier. Everything `verifier_proof`
builds is removed after S6 once its locks expire.

1. The owner approves the apply and the one-off cost. Apply with `verifier_host` and
   `verifier_proof`; install a key with deployment `proof`. Set `FBX_CUSTODY_REQUIRE_NOTE=true`.
2. **Connectivity, each dependency from the verifier host:** pull the image from ECR; read and list
   the proof backup through the endpoint; list the proof primary in us-east-1; put a metric in
   us-east-1; assume nothing else. chrony synchronised to the Time Sync endpoint (`chronyc
   tracking`); DNS resolves the S3, ECR and CloudWatch names; TCP 9445 to the proof exchange's
   private address answers a mutual-TLS handshake; TCP 9445 to the exchange's Elastic IP and to any
   other default-VPC address does not connect.
3. Show a real segment in the backup: one version, compliance lock, replicated from the primary.
4. Show a held note: custody's `GET verified_run` returns it, and `fbx-note` verifies it on the
   operator's machine.
5. Make a candidate record for each gate on a testnet rail: an address, a deposit disposition, a
   preparation, and (once the 1zs adapter exists) an authorization.
6. Stop the verifier before they are inside. Show all the gates refuse the candidate, and keep
   refusing 5 minutes after the last `verified_at`. The heartbeat and held-note-age alarms fire.
7. Start the verifier. Show the next note lists that exact record, and each gate then passes it.
8. Run load for an hour and record the replication tail (`OldestUnverifiedAgeSeconds` percentiles);
   set the warn and page thresholds from it if 60 s and 170 s are wrong.
9. Count S3 requests per segment from the verifier's and exchange's request logs (as `fbx-io` counts
   each call, `self.log(Op::…)`), and price them at four segments a second.
10. Keep the commands, outputs and alarm history as the slice's evidence.

## 16. Amendments to other specs

Edited in drafts 1 to 3, where a sentence would otherwise contradict this plan:

| Spec | Line | Edit |
| --- | --- | --- |
| 1n | 143-146 | Per-key version checks read the backup; the audit is incremental every 15 minutes with a daily full sweep (section 7.2). |
| 1n | 164 | The idle re-read is in the backup bucket. |
| 1n | 181 | The submission is `{note}`, a signed note. |
| 1n | 188-189 | The holder applies 1o section 1's rules as section 8.1 extends them. |
| 1n | 205 | A copy pending over 60 seconds is shown by the verifier's lag warning and paged by its lag alarm, in place of a status poll. |
| 1o | 32-34 (new) | The holder verifies the signature and applies rules 5, 7 and 8; rule 8 reads the backup only. |
| 1p | 107 | The row keeps "peered with the primary VPC" and names the default VPC until slice 9d. |
| 1zp | 561-564 | A clean `restore audit` stands for R2 at that head. |

Listed, not edited (the owning slice edits them):
- **1n.** Section 4 gains section 10.3's alarms. Section 5's cost rows change as section 14 shows;
  the hourly-listing row becomes the incremental audit and the daily sweep. Section 6's
  `verifier_host` gains the VPC and peering. Section 4's cut rule gains "never below the newest
  valid archived note". Done-when row 3 adds the prefix rule; row 11 the denies and
  `DenyUnreplicatedPuts`; row 12 the incremental audit.
- **1o.** `GET verified_run` adds `note`; the custody listener adds `GET records`; done-when row 24
  adds `note_*` refusals.
- **1zp.** Section 15 is closed by S4. Section 3.10 adds "and its key pinned on the exchange,
  custody and R2". The R2-bounded text (`001zp:544-548`) names signed notes and `fbx-primary`. The
  rehearsal waits for a signed note. The region-loss steps set both buckets for R2.
- **1p.** Section 5's leaf-key row gains the note key. Slice 9d moves the peering to `10.81.0.0/16`.
- **1zs.** Item 3 (`001zs:96-98`) holds; the adapter applies section 6.4 when it is built.
- **1zze** (branch `q/27`). Its section 5 defers the verifier to this plan; the separate verifier
  account is a production item on top of it.

## 17. Open question for the overseer

1. **Q7. KMS and the production key.** A spike before the production spec must measure: whether
   KMS offers an Ed25519 key that signs in RFC 8032's pure form; the largest raw message it signs;
   and whether `fbx-note` verifies its signature over a real note body. The reviewer understands,
   unverified, that KMS signs pure Ed25519 only over messages up to 4,096 bytes; a body of up to
   49 KB would not fit. This plan asserts neither. *Fallbacks:* keep the 0600 file on a hardened host
   in the verifier's own account, or cap the signed body under the limit by moving the custody lines
   into a companion object whose SHA-256 the body carries; custody then fetches that object before
   checking a line. *Recommended: run the spike before the production spec.*

Decided in round 2 and moved out of this list: Q1 (peering, section 10.1), Q2 (signed-only R2
everywhere, S4), Q3 (pinned git dependency, C1), Q4 (records route with caps, section 6.2), Q5 (lag
alarm, section 10.3), Q6 (resume across a generation, section 7.1).

## 18. Review findings and answers

Codex (C) and the Opus reviewer (O). "Fixed" names where.

### Round 1

| Finding | Answer |
| --- | --- |
| C1 (P1) A backup note lets R2 skip an unchecked primary breach | Fixed: section 9.2 and `fbx-primary` (7.2); `MissingInPrimary`. |
| C2 (P1) The compromised-verifier claim relied on the exchange | Fixed: section 11; rule 8 (8.1); production items. |
| C3 Over-bound R2 had no remedy | Fixed: section 9.3; S4 test of the whole sequence. |
| C4 Rotation can strand R2 | Fixed: section 10.4 (completed in round 2, T4). |
| C5 The 512 window strands records | Fixed: section 6.3; S2 and C1 tests. |
| C6 Clock error ignored | Fixed: section 5.6. |
| C, closing note: audit coverage | Fixed: section 7.2. |
| O P2-1 Wrong kind for the cursor gate | Fixed: section 5.1; zero-record act in 6.4; C1 test. |
| O P2-2 Window trap | Fixed: section 6.3. |
| O P2-3 Over-bound reopen and the rehearsal | Fixed: sections 9.3, 9.4; S4. |
| O P2-4 Clock floor saved too early | Fixed: section 7.3; exchange reset in 8.1. |
| O P3 items (latch, prefix alarm, buildable lock check, R2 note handling, archive collision, bucket replacement, age order, ratchet, key names, independent check, evaluation order, open kinds, public route, signing gate owner, S3 test edits, S4 plant, 1n poll, alarms, D14, custody's mainnet test, S6, wording, chrony, settings, `no_log`, cross-repo order) | Fixed in the sections named in draft 2; carried forward. The walk from launch after a new generation became Q6, decided in round 2 (7.1). |
| O Q7 KMS 4,096-byte limit | Recorded, not asserted: Q7. |

### Round 2

| Finding | Answer |
| --- | --- |
| C P1 The verifier's group blocks S3, ECR, CloudWatch and time | Fixed: section 10.1 (443 to anywhere, 9445 to the exchange /32, DNS on, /32 routes, time path to confirm); S6 step 2 tests each dependency. |
| C P2 Prefix age misses a progressing backlog | Fixed: `OldestUnverifiedAgeSeconds` (7.5); warn 60 s, page 170 s derived from the gate (10.3); S2 backlog test; S6 measures the tail. |
| C P2 Rule 8 brings the primary back | Fixed: rule 8 lists the backup only and compares with bytes rebuilt from the exchange's rows (8.1); S3 restart-during-outage test. |
| C P2 Rotation waits on an idle sequence; new note not in the backup | Fixed: archive key carries the key ID (9.1); step 4 checks both buckets (10.4); R2's selection reads the new key shape (9.2). |
| C note on C1: limits of the guarantee | Fixed: section 11, "Limits of what a note and R2 prove". |
| O P2-A `fbx-primary` fails at scale, sticks at 0, no alarm | Fixed: incremental audit with daily sweep (7.2); `PrimaryFinding`, `FbxPrimaryLagSegments` and alarms (7.5, 10.3); `ack-finding` (7.2); 9.2's figure corrected with the peak rate and coverage at every scale; `DenyUnreplicatedPuts` (10.2); residual cost stated (9.2). |
| O P2-B S6 cannot run | Fixed: `FBX_RETENTION_DAYS` (7.4); `verifier_proof` roles, policies and host (S5); one-off cost (14). |
| O P3-1 Lock check never sees new notes | Fixed: seen-set for `verifier-notes/` (7.2). |
| O P3-2 `fbx-primary` names no bucket | Fixed: grammar 5.1; R2 compares it (9.2). |
| O P3-3 A reset reaches R2 late | Fixed: archive at once on change, and resets sort first (9.1); stated in section 11. |
| O P3-4 Rule 8 uses the primary | Fixed with C P2 above. |
| O P3-5 Junk keys use up R2's tries | Fixed: two listings with `start-after` (9.2); S4 test. |
| O P3-6 Proof state too small | Fixed: per-record proven hashes (6.3); C1 test. |
| O P3-7 Records route: stored line, caps, budget | Fixed: section 6.2. |
| O P3-8 Revocation and walk time | Fixed: sections 7.1, 9.4, 10.4. |
| O P3-9 Prefix age misses a slow verifier | Fixed with C P2 above. |
| O P3-10 Peering details | Fixed: section 10.1. |
| O P3-11 Two-keys alarm sees only the exchange | Fixed: custody's metric and R2's pins (10.3). |
| O P3-12 `writer.rs:12208` assertions | Fixed: S4 approved edits. |
| O P3-13 C1 "require a note" setting | Fixed: section 6.4 step 1; C1; S6 step 1. |
| O P3-14 Region loss and R2's bucket | Fixed: section 9.2, "In a region loss". |
| O Q1-Q6 answers | Adopted as decided (T9); section 17 keeps only Q7. |

Rebutted: none, in either round. One choice differs from the overseer's round 1 example: R2 does not
list both buckets itself (too slow at a year of history, section 9.2); the audit's signed
`fbx-primary` binds the primary instead.

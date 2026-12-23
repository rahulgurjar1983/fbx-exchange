# Plan 1zzd: the remote verifier that gates real money

Status: plan, draft 2, 2026-12-23 (draft 1 `244b6325`; Codex and Opus reviews round 1: REWORK,
answered in section 18). Class A (journal backup, custody gates, keys, IAM). Read at fbx-exchange
`1e088cd3` (origin/main) and fbx-custody `main` (read through `gh api` on 2026-12-23); line
numbers are there. Amends specs 1n, 1o, 1zp, 1p and 1zs (section 16). No product code changes
before this plan is approved. Nothing here is applied to AWS without the owner's word (slice S6).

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
  both compromised, custody can be made to act on a made-up record (section 11). A second,
  independent witness and a separate account are production items.
- **The work.** Six slices: the note crate, the verifier binary, the consumers, R2, the deploy,
  and a proof on AWS that the owner authorises. Custody adds one slice in its own repo.
- **The cost.** About US$28 a month in the first month for the verifier (an estimate, section 14).
  No journal record, replay rule or snapshot encoding changes (section 13).
- **Your decisions.** Seven open questions in section 17, each with a recommended default.

## 1. Today's code

These references describe the code at `1e088cd3`, not the plan.

| Behaviour today | Code |
| --- | --- |
| A pass returns a run only when it reaches the source's head. Every other ending, a missing segment included, returns no run and no `verified_at`. | `crates/fbx-verifier/src/verifier.rs:131-159`, `:303-324`, `:364-370`, `:914-921` |
| The position path reads the primary bucket too: versions of every key and its retention and legal hold, in both buckets. | `verifier.rs:567-591` (`versions_both`), `:593-611` (`retention_both`), `:404`, `:435`, `:465`, `:485`, `:550` |
| An already-verified key is not read again by the position path; only launch, the last key and new keys are. | `verifier.rs:403-465`, `:485` |
| The checkpoint file holds bucket, launch, generation, rails, snapshot and last segment; a file without rails walks again from launch; a generation change walks again from launch. | `crates/fbx-verifier/src/checkpoint.rs:27-41`, `:117-132`; `verifier.rs:378-383` |
| The hourly audit lists both buckets and compares size and ETag; it reads no retention; a backup-only key is a finding only in a replacement bucket. | `crates/fbx-verifier/src/audit.rs:56-61`, `:290`, `:464-499` |
| Segments are created once (`If-None-Match: *`) with a SHA-256 checksum; a second, different put at a key is an integrity breach. | `crates/fbx-io/src/store.rs:605-620`, `:627-645` |
| The verifier reads segment definitions from the exchange through `SegmentSource`. | `crates/fbx-verifier/src/source.rs:69-79` |
| The crate has no binary. One test asserts no run on a gap; two assert that a primary problem stops the pass. | `crates/fbx-verifier/Cargo.toml`; `tests/pass.rs:41-78`, `:190-217`, `:377-407` |
| The holder accepts an unsigned five-field position under five rules; equal `seq` with an older `verified_at` is accepted. | `crates/fbx-api/src/verified_run.rs:29-52` |
| "Inside" checks generation, `seq` and age at use, and refuses a future `verified_at`. It ignores clock error. | `verified_run.rs:61-75`; `fbx-budget/src/lib.rs:539` (`VERIFIED_RUN_MAX_AGE` 5 minutes) |
| A trusted clock reports an error bound; above 1 ms it is a fault. | `crates/fbx-api/src/clock.rs:7-25`; `fbx-budget/src/lib.rs:27-28` (`CLOCK_BOUND`) |
| The verifier listener serves two calls; custody reads `GET verified_run` on its own listener. | `crates/fbx-api/src/internal.rs:162`, `:195-199`, `:1062-1093` |
| The submission is JSON `{bucket, generation, seq, hash, verified_at}`; the answer has the same five fields. | `crates/fbx-api/src/internal_protocol.rs:1727-1752`, `:2295-2320` |
| The exchange looks up the hash at `seq` before the holder sees the position. | `crates/fbx-api/src/http.rs:280-311`; `service.rs:1872-1892` |
| The address gate and the read of the position. | `service.rs:1894-1923`, `:1954-1968`; `http.rs:4565-4583` |
| The public route returns the five fields with `no-store`. | `http.rs:2597`, `:5893-5919` |
| A mainnet start needs `FBX_BACKUP_POSITION=verifier`; the verifier listener needs three settings. | `http.rs:1799-1808`; `crates/fbx-api/src/main.rs:578-583`, `:1730-1736` |
| R2 (`restore verify`) starts at the newest `audit-checkpoints/` object, which is unsigned and written by the writer role, and checks only the segment ending there. | `crates/fbx-io/src/restore.rs:47-57`, `:95-128`; `store.rs:42-52`, `:472-509`, `:511-560` |
| The running exchange's background audit and `restore audit` both publish that object; the runbook's remedy for an over-bound R2 is `restore audit`, then R2 again. | `http.rs:2996-3010`; `restore.rs:65-75`; `specs/001zp-recovery-procedure.md:561-564` |
| The rig rehearsal waits for an `audit-checkpoints/` object and proves its lock. | `check/recovery/rehearsal.py:645-661` |
| Three rig tests plant an unsigned checkpoint. | `crates/fbx-io/tests/bounded_start.rs:1475`, `:1511`; `crates/fbx-server/tests/writer.rs:12208` |
| About 24 HTTP tests and helpers submit or read five-field positions. | `crates/fbx-api/tests/http.rs:6642-7551`, `:9896-10628`, `:11925`, `:19394`, `:19598`; `tests/verified_run.rs`; `tests/internal_protocol.rs` |
| The writer role lists the backup (`s3:ListBucket`), but not its versions. Both buckets deny deletes to every principal. | `deploy/aws/terraform/pilot/main.tf:84-131`, `:200-215`, `:263-276` |
| The verifier role reads objects, retention and holds in both buckets and pulls ECR images. | `main.tf:133-149`, `:459-466`, `:493-498`, `:543-547` |
| The verifier host sits in the backup region's default VPC with SSH from the operator's /32 and an Elastic IP; the exchange sits in the primary's default VPC. Both default VPCs are `172.31.0.0/16`. | `main.tf:11-20`, `:749-773`, `:781-786`, `:820-856`; `aws --profile fbx-pilot ec2 describe-vpcs --filters Name=is-default,Values=true --query 'Vpcs[].CidrBlock'` in both regions |
| The host is off by default; replication alarms exist; the records buckets use SSE-S3. | `variables.tf:88-91`; `main.tf:664-703`, `:435`, `:445` |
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

The overseer took D1 to D10 before draft 1 and R1 to R11 after review round 1. D11 to D16 are this
plan's, where the code or AWS forced a detail; each says why.

- **D1. The position path reads the backup bucket only.** Primary metadata is read only by the
  hourly audit. Reason: a primary outage must not close the money gates while the backup is
  intact. The verifier still reads segment definitions from the exchange (spec 1n section 3);
  every definition is checked against the backup's own bytes, so a lying source can stop the
  verifier but cannot move a note.
- **D2. A gap or lag publishes the verified prefix.** A mismatch, a second version, a delete
  marker or a weak lock in the backup signs nothing (R10: also when the hourly audit finds it).
- **D3. The position is a C2SP signed note with a tlog-checkpoint layout, Ed25519.** The hash is
  a chain hash (the SHA-256 of the record line at that sequence, which names its predecessor), not
  a Merkle root. Tlog consistency and inclusion proofs do not apply.
- **D4. The key is made offline and held only on the verifier host** as a 0600 file for the pilot.
  The exchange, custody and R2 pin the public note keys, in two slots so a rotation overlaps.
  Whether AWS KMS can sign these notes is an open spike (section 17, Q7).
- **D5. Publication keeps spec 1n's push.** The verifier posts the note to the exchange's verifier
  listener; the holder adds the signature check; custody checks signature and age itself. There is
  no second publication path.
- **D6. Age is checked at use, with clock error counted against the note** (R8, section 5.6). The
  verifier signs nothing on a clock fault. No time bound is widened.
- **D7. Custody proves the exact record it acts on** (section 6), with the kinds of R3 and the
  chain-proof fallback of R4.
- **D8. R2 trusts only signed notes, and only for the archive they bind** (R1, section 9).
- **D9. Deployment.** A host in the backup region in its own VPC, peered with the exchange's VPC
  (R9). IAM: read the backup; list and read lock metadata of the primary for the audit only;
  `cloudwatch:PutMetricData` in one namespace; explicit denies on SSM, Secrets Manager and the
  database-backup bucket. The verifier refuses a custom storage endpoint in production. Alarms in
  section 10. The replication alarms stay.
- **D10. One AWS account for the pilot.** Accepted and recorded as a risk (section 11).
- **R1. Trading never reopens on an unchecked prefix.** R2 may skip a prefix only when it is
  covered by R2's own check of the archive it restores from, or by signed evidence that binds that
  archive to the signed prefix. Section 9 designs both paths and a region loss.
- **R2. The verifier is a trusted signer** (section 11). The holder adds one independent check:
  it lists the backup for the segment ending at the note's sequence (section 8.1, rule 8).
- **R3. Gated kinds** are the five deposit dispositions, `attempt_authorized` and
  `withdrawal_prepared`. An act on no record needs only a fresh, valid note (section 6).
- **R4. A record the list does not show is proven by hash chain** (section 6.3). Unknown kinds in
  the list are ignored, not refused, so a new kind later never closes the gates.
- **R5. A clean `restore audit` stands for R2 at that head.** The rehearsal and its tests move to
  signed notes in S4. Key names carry the deployment; the example key is always refused.
- **R6. The verifier's clock floor is saved only after a 200** (section 7.3).
- **R7. Rotation removes the old pin only after a new-key note is archived and locked**, with a
  ratchet, an alarm and a separate emergency revocation (section 10.4).
- **R8. Clock error counts against the note**, and the age check is the last step before an act.
- **R9. Peering, not a public port** (D14 corrected).
- **R10. The Opus reviewer's P3 items are adopted** (section 18 lists each).
- **R11. KMS stays an open spike** (Q7).
- **D11. The custody list is a trailing window.** Each note lists the newest 512 gated records up
  to its sequence, with a `floor` line. A range-only list is lost when custody misses a note or the
  exchange restarts. The window does not always hold the newest range (a pass can verify more than
  512 gated records); section 6.3's chain proof covers the rest.
- **D12. Custody reads record lines through one new read route**, `GET /internal/v1/records`
  (section 6.2). Custody's write answers give only a position (`001o:256-258`).
- **D13. Only the custody listener serves the note.** Its `GET verified_run` adds `note`, the exact
  text. The public `GET /v1/backup-position` keeps its five fields and never shows the note, which
  would reveal how often money moves and costs up to 64 KB per uncached answer.
- **D14. The verifier gets its own VPC, `10.82.0.0/16`, peered across regions with the exchange's
  VPC.** Draft 1 said peering was impossible because both default VPCs are `172.31.0.0/16`. That
  was wrong: only the two peered VPCs' ranges must not overlap, and `10.82.0.0/16` does not
  overlap `172.31.0.0/16`. 1p already plans this VPC (`001p:107`).
- **D15. The exchange archives its held note hourly, for R2.** The verifier's role cannot write. The
  note is signed, so the writer role can carry it; it can only withhold one or offer an older one.
- **D16. The note carries `fbx-primary`**, the sequence through which the last clean hourly audit
  found the primary archive equal to the backup (section 7.2). It is R1's signed evidence for the
  primary archive.

## 4. Build or buy (searched 2026-12-23)

| Candidate | What it gives | Used here |
| --- | --- | --- |
| C2SP [signed-note](https://c2sp.org/signed-note) | Text, a blank line, signature lines; Ed25519 key IDs; vkey strings; rules for unknown keys; several signatures per note. | **Adopted** as the envelope. Several signatures also make a second witness possible later. |
| C2SP [tlog-checkpoint](https://c2sp.org/tlog-checkpoint) | Origin, size, base64 hash, extension lines. | **Layout adopted.** The hash is not an RFC 6962 root, so this is not a conforming checkpoint and no tlog tool may treat it as one. The spec calls extension lines "NOT RECOMMENDED" because log monitors cannot audit them; we have none, and Ed25519 signs them. |
| Rust crate [`signed_note`](https://docs.rs/signed_note) 0.2.0 (Cloudflare azul) | A C2SP signed-note implementation. | **S1 spikes it** against this plan's vectors and Go's `golang.org/x/mod/sumdb/note`. Adopt it if it passes and its dependencies fit the lockfile; else hand-roll on `ed25519-dalek` and `sha2`, already in `Cargo.lock`, and record why. |
| Rekor, C2SP witnesses, Tessera | Transparency logs and cosigning. | **Deferred.** They need a Merkle log of the journal; ours is a hash chain. |
| S3 Replication Time Control and replication metrics | That copies arrive, and how late. | **Alarms only** (kept). They prove a copy, not a complete, linked, locked chain. |
| S3 Object Lock and legal hold | Immutability of each version. | **Checked by the verifier**, not a substitute: a locked bucket can still miss a segment. |
| S3 Inventory | A daily or weekly listing file. | **Later replacement** for the hourly listing (`001n:388`). |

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
primary     = "fbx-primary " decimal                ; section 7.2; 0 when not established
floor       = "fbx-floor " decimal                  ; every gated record in [floor, seq] is listed
custody     = "fbx-custody " decimal SP kind SP b64-32
kind        = 1*64(%x61-7A / "_")
decimal     = "0" / (%x31-39 *DIGIT)                ; no leading zero; fits u64
b64-32      = 44 characters: canonical RFC 4648 base64 of 32 bytes, with "="
bucket-name = 3*63(%x61-7A / DIGIT / "." / "-")
signature   = %xE2.80.94 SP key-name SP b64-sig LF  ; em dash
```

Rules beyond the grammar:
- `seq` is at least 1; `floor` is from 1 to `seq`; `primary` is from 0 to `seq`; `clock` is at
  most 1,000 (above 1 ms the clock is in a fault, `fbx-budget/src/lib.rs:27-28`).
- Custody lines rise strictly by sequence, each in `[floor, seq]`, at most 512
  (`VERIFIER_NOTE_CUSTODY_MAX`, a new `fbx-budget` constant).
- The **gated kinds** today are `deposit_credited`, `deposit_suspense`, `house_funded`,
  `deposit_quarantined`, `foreign_received`, `attempt_authorized` and `withdrawal_prepared`.
  A consumer ignores a line whose kind it does not know. A record of a kind the verifier does not
  list is proven by section 6.3.
- The whole note is at most 65,536 bytes (`VERIFIER_NOTE_MAX_BYTES`). At 512 lines of at most
  about 95 bytes the body is under 49 KB (`python3 -c 'print(512*95)'`).
- A consumer reads at most 16 signature lines, the floor C2SP sets.
- The sequence is the last record's number on the active chain, not a Merkle tree size.

### 5.2 Key, key ID and signature input

- **Key name:** `fbatchex.com/verifier/<deployment>-<n>`, for example `fbatchex.com/verifier/pilot-1`.
  Every consumer has `FBX_VERIFIER_DEPLOYMENT` and refuses to start with a pinned key whose
  deployment part differs. So a rig key can never be pinned in production. The deployment
  `example` is refused everywhere. C2SP forbids spaces and `+` in names.
- **Key ID:** the first 4 bytes of SHA-256 over the name's bytes, `0x0A`, the type byte `0x01`, and
  the 32-byte Ed25519 public key.
- **Public key string (vkey):** `<name>+<8 lower-case hex key ID>+<base64(0x01 ‖ public key)>`.
- **Signature input:** the body bytes exactly, from the first byte of `origin` through the `LF`
  ending the last body line. The empty separator line is not signed. Ed25519 is RFC 8032's pure
  form. The signature line carries base64 of the 4-byte key ID and the 64-byte signature.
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
fbx-primary 179032
fbx-floor 1
fbx-custody 183902 deposit_credited R8boNsfY6irJvSW1I+ly2oWC5E8ajWi4PI/zfKG38FI=
fbx-custody 184311 attempt_authorized I1+uwRjXmUkvcKA0WsI60E405QZCz5t/stQJivsb7eg=
fbx-custody 184460 withdrawal_prepared fLZehkhnZ583pX72oNmnLLn2ZRoJLRH5tf+6i0EuRs4=

— fbatchex.com/verifier/example-1 +QI7uIUC3zLR3UTv8Ot6FGVuAhMUP/z+LLNxPZaA4ZScdoFaG1Bmp4QWb6wk3i4FGJ8m1yUDh4FHREyVF1OD9x63WAQ=
```

It reads: on the journal launched with that hash, in that generation, a pass that began at
2026-12-23T12:00:00.123456Z (±250 µs) verified that the backup bucket holds every record from 1 to
184,467, linked and locked. The record at 184,467 hashes to the third line. The last clean audit
found the primary equal to the backup through 179,032. Every gated record from 1 to 184,467 is
listed; there are three. The body's SHA-256 is
`4f37ec44157dacf8318c05f158521902b47a5e47184628ce10b5150dcafa249a`. Its deployment is `example`, so
every consumer refuses it.

### 5.4 Verification, in order

`fbx-note` does steps 1 to 5 for every consumer. Each consumer's own checks follow in sections 6,
8 and 9. No journal or bucket lookup runs before step 5 passes.

1. The note is at most 65,536 bytes, valid UTF-8, has no control character but `LF`, and ends
   with `LF`. Else `note_malformed`.
2. Split at the last empty line. The part before it, with its final `LF`, is the body; the part
   after holds 1 to 16 signature lines. Else `note_malformed`.
3. Each signature line has the em dash, a space, a name, a space and canonical base64. Else
   `note_malformed`.
4. A signature counts only if both its name and its key ID match a pinned key. For each one that
   counts, the decoded value is exactly 68 bytes and the Ed25519 check over the body passes. If any
   counting signature fails: `note_bad_signature`, and the whole note is refused, even beside a
   good one. If none counts: `note_unknown_key`. Signatures of unknown keys are ignored.
5. The body matches section 5.1 exactly. Else `note_malformed`.

### 5.5 Refusal codes

| Code | Raised by | Meaning |
| --- | --- | --- |
| `note_malformed` | `fbx-note` | Size, encoding, layout or grammar. |
| `note_unknown_key` | `fbx-note` | No signature by a pinned key. |
| `note_bad_signature` | `fbx-note` | A pinned key's signature fails. |
| `note_retired_key` | holder, custody | Signed by slot A after a slot-B note was accepted (section 10.4). |
| `note_origin` | holder, custody, R2 | Launch hash or generation is not this journal's active chain. |
| `note_bucket` | holder, custody, R2 | Not the configured backup bucket. |
| `note_record` | holder | The journal's record at `seq` has another hash. |
| `note_custody` | holder | A listed record's hash or kind disagrees with the journal. |
| `note_not_in_backup` | holder | The backup has no object for the segment ending at `seq`, or it differs from the primary's (rule 8). |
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
| Possibly stale | refuse `note_stale` if `(now + ec) − (v − ev) > 5 minutes` | The real signing time is at least `v − ev`, and the real now at most `now + ec`. So a note that passes is at most 5 real minutes old. |

The window is never widened; at most it shrinks by `ev + ec`, under 2 ms. A note slightly ahead
within the errors is accepted, so a verifier a little fast does not flap. The age test is the last
step before every act: after the archive wait at the exchange (`001o:44-47`), and after every
network call at custody.

## 6. What custody checks

### 6.1 The list

For each verified record of a gated kind, the verifier keeps (sequence, kind, SHA-256 of the
record line), the newest 512. When it drops one, `floor` becomes the dropped sequence plus one;
until then `floor` is 1. The list and `floor` live in the checkpoint file (section 7.3).

### 6.2 The records route

The custody listener gains `GET /internal/v1/records?from=<a>&through=<b>`, with `a ≤ b` and at
most 10,000 records (`VERIFIER_PROOF_MAX`, a new `fbx-budget` constant). It answers 200
`{"generation", "records": [{"seq", "line"}…]}` with the canonical lines (`Record::to_line`,
`fbx-journal/src/record.rs:891-896`) of the active chain, in order. It is a read: no lease, no
record written. A range off the chain is 400 `malformed`. The lines are untrusted; custody trusts
only a signed hash. The route shows custody every record in the range, not only gated ones (Q4).
At about 600 bytes a line, 10,000 lines are about 6 MB.

### 6.3 Membership proof

For a record at sequence `s` in the note's generation, with `s ≤ seq`:

1. **Listed.** A custody line has sequence `s`. Read `records?from=s&through=s`. The SHA-256 of the
   line's UTF-8 bytes equals the listed hash, and the line's `seq` and `kind` match.
2. **Not listed** (below `floor`, a kind the verifier does not list, or a verifier fault). Pick the
   anchor: the lowest custody line with sequence above `s`, else the note's head (`seq`, `hash`).
   Read lines downward from the anchor in ranges of at most 10,000. Each line's SHA-256 must equal
   the `prev` of the line above it, and the anchor line must hash to the signed value. The proof
   ends when line `s` is reached; its hash is then known.
3. A proof may span passes. Custody keeps only the lowest proven (sequence, hash) and the
   generation. A new generation discards it. The chain is locked in the backup, so a hash proven
   once stays true for that generation.
4. If `s` lies in `[floor, seq]`, its kind is gated, and it is not listed, custody also pages
   `custody_list_incomplete`: the verifier skipped a record it should list.
5. If a record inside `[1, seq]` stays unproven for 30 passes (`CUSTODY_PROOF_PAGE_PASSES`),
   custody pages `custody_record_unproven`. It keeps trying; nothing waits for the owner.

### 6.4 The check before each act (custody slice C1, and the 1zs adapter)

1. Read `GET /internal/v1/verified_run` and take `note`. No note: wait. Custody decides that the
   journal is a mainnet one from its own rail settings, never from the exchange's answer, and on a
   mainnet journal an answer without a note is refused.
2. Steps 1 to 5 of section 5.4 against custody's own pins; refuse slot A after a slot-B note
   (section 10.4).
3. `origin` names the launch hash custody pinned from `GET journal` (`001o:287`, `:696`) and the
   generation custody has noted. A new generation follows today's `NewGeneration` path.
4. `fbx-bucket` equals custody's configured backup bucket.
5. For each record the act waits on: `s ≤ seq`, and section 6.3 proves its line.
6. The line says exactly what custody is about to do: for a deposit disposition, the rail, the
   deposit identity and its kind; for a preparation, the transaction bytes and txid; for an
   authorization, the withdrawal id, attempt, kind, destination, amount, inputs or nonce, and fence.
7. **Last:** the time test of section 5.6 on custody's own clock.

An act on no record (a cursor move over an empty batch, `003a-3:913-914`) needs steps 1 to 4 and 7.
If any step fails, custody does not act and checks again next pass. One check serves one act, as
today (`lib.rs:2579-2580`).

**Owners.** fbx-custody-service owns the cursor gate (`pass.rs:1046-1056`) and the first-broadcast
gate (`pass.rs:2347-2356`); C1 changes both. The signing gate belongs to the 1zs manual adapter,
custody slice 18 onward, which is not built. It applies this section when it is built.

## 7. The verifier

### 7.1 One pass

A pass runs every `VERIFIER_EVERY` (10 s, `fbx-budget/src/lib.rs:332-333`).

1. Read the trusted clock. A fault, or a time at or before the saved clock floor (section 7.3),
   ends the pass: sign nothing.
2. If the audit latch is set (section 7.2), sign nothing.
3. Walk the source's active chain from the checkpoint as today, checking each backup segment's
   bytes, records, hashes, continuity, single version, compliance retention and legal hold
   **in the backup bucket only**. The primary bucket is not read.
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
6. Build the body (section 5.1) with `verified_at` and its error from step 1, sign it, and post
   `{"note": "<text>"}` to `POST /internal/v1/verified_run`. A refusal or a timeout is logged and
   counted; the next pass signs again.

`Verifier::pass` changes so that `Stop::Missing` returns `run: Some(prefix)` and `verified_at:
Some(now)`, with `Verdict::Stopped(Stop::Missing(key))` kept as the reason. Every other stop and
failure keeps `Pass::nobody`. `verified_at` is the pass's start, so a long walk only makes the
note older.

### 7.2 The hourly audit

The audit still lists both buckets (`audit.rs:61`). It changes in four ways.

1. **Primary locks.** For each primary key above a high-water mark (one per top-level prefix, in
   key order, kept in the checkpoint file), it reads `GetObjectRetention` and `GetObjectLegalHold`
   on the primary and on the backup copy. Replication copies both, so they must be equal:
   `PrimaryRetention` if the mode or retain-until date differs, `HoldDiffers` if the hold differs.
   Segments, snapshots and notes follow the same rule.
2. **Missing in primary.** A backup key with a 32-hex generation prefix and no primary key, in a
   bucket that is not a replacement, is a new finding, `MissingInPrimary`.
3. **`fbx-primary`.** At the audit's start the verifier fixes `S`, the sequence of its last signed
   note. If the audit completes with no finding at all, `fbx-primary` becomes `S`. Any finding sets
   it to 0 until a clean audit. It is stored in the checkpoint file and signed into every note.
4. **The latch.** A backup finding (second version, delete marker, weak retention or differing hold
   on the backup copy) sets a latch file in the state directory, and the verifier signs nothing
   until the operator clears it with `fbx-exchange verifier clear-latch <finding>` after
   investigation. Primary findings page only (D1). A listing failure or clock fault is reported as
   `AuditIncomplete`, not as an integrity breach.

The audit's comparison is size and ETag, as today (`audit.rs:290`). For a single-part SSE-S3
upload the ETag is the MD5 of the bytes. The SHA-256 checksum segments are created with
(`store.rs:611-620`) is not in a listing. Equal size and MD5 for different bytes would need a
crafted collision written past the create-only, delete-denying policy; that is an account
administrator's power, which section 11 already grants.

### 7.3 The checkpoint file

The file (`checkpoint.rs:117-132`) gains: `custody` (up to 512 entries), `floor`, `primary`, the
audit high-water marks, `published_bound` (the highest sequence ever published from this bucket,
for 1n's replacement rule), and `clock_floor`.

- **The clock floor** is the `verified_at` of the last note the exchange answered 200. It is saved
  only after that 200, never before posting. A pass whose time is at or before it signs nothing.
- If `clock_floor − now` exceeds 5 minutes, the verifier pages `verifier_clock_floor_ahead`. The
  documented reset, with the service stopped, is `fbx-exchange verifier reset-clock-floor`.
- A file without the new fields walks again from launch, as a file without `rails` does today
  (`verifier.rs:381-383`); that rebuilds the list.

### 7.4 The binary and its settings

The verifier is a subcommand, `fbx-exchange verifier`, dispatched beside `restore`
(`main.rs:245`). The verifier role already pulls the pilot's ECR images (`main.tf:543-547`); the
subcommand reuses the chrony-fed `SystemClock` (`clock.rs:190-344`) and the mutual-TLS client
code. Its container reads chrony as the exchange's stack does (the `fbx-chrony` service,
`deploy/compose.yaml:67-70`).

| Setting | Meaning |
| --- | --- |
| `FBX_ENVIRONMENT` | `production` refuses `FBX_S3_PATH_STYLE`, `AWS_ENDPOINT_URL` and `AWS_ENDPOINT_URL_S3`, as the exchange does (`001n:120-124`). |
| `FBX_VERIFIER_DEPLOYMENT` | Must equal the note key's deployment part. |
| `FBX_BACKUP_BUCKET`, `FBX_BACKUP_REGION` | The bucket the note is about. |
| `FBX_PRIMARY_BUCKET`, `FBX_PRIMARY_REGION` | Read by the hourly audit only. |
| `FBX_METRICS_REGION` | `us-east-1`, where the alarms and the alerts topic live. |
| `FBX_VERIFIER_EXCHANGE_URL` | `https://<exchange private address>:9445`, over the peering. |
| `FBX_VERIFIER_SERVER_CA`, `FBX_VERIFIER_CLIENT_CERT`, `FBX_VERIFIER_CLIENT_KEY` | Mutual TLS, from 1p's verifier leaf (`001p:154`). |
| `FBX_VERIFIER_NOTE_KEY` | The note key file, 0600, owned by the service user. |
| `FBX_VERIFIER_STATE` | The checkpoint directory, `/opt/fbx/state/verifier` (0700). |

Each setting is required; a missing one stops the start and names it.

### 7.5 Metrics

Once a minute the verifier puts, in namespace `FBX/Verifier` in `FBX_METRICS_REGION`:
`Heartbeat` (notes accepted that minute), `IntegrityBreach` (1 if a pass ended in an integrity stop,
an audit backup finding is latched, or the clock floor is ahead), `AuditIncomplete` (1 if the last
hourly audit did not complete), `PrefixLag` (pinned head minus signed sequence) and
`PrefixAgeSeconds` (seconds since the signed sequence last rose, counted only while `PrefixLag` is
above 0). It puts all five every minute, zero included, so missing data means the verifier is gone.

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
8. **The independent check.** When `seq` differs from the last checked one, the exchange lists the
   backup bucket and the primary for the key of the segment ending at `seq` (its own segment
   table names it). The backup must hold that key with the same size and ETag as the primary's.

Steps 1 and 3 need no lookup, so the signature is checked before any journal or bucket call;
today's code looks up the hash first (`http.rs:284-297`), and S3 moves that lookup after step 1.
Rules 2 to 6 hold spec 1o's five; the launch hash, the time part of rule 5, and rules 1, 7 and 8 are
new. A generation change drops the held note, as today.

**What rule 8 adds.** A compromised verifier host alone cannot get a note accepted whose last
segment is absent from the backup: signing ahead of the backup needs the exchange host too. Its
cost is two LIST calls per new sequence, at most one per note.

**What rule 8 does not add.** It checks only the last segment: a gap or changed segment earlier in
the prefix, versions, locks and custody lines are still the verifier's word. A compromised exchange
skips it. It uses the writer role's existing `s3:ListBucket` on both buckets (`main.tf:112-123`).

"Inside" stays the address gate's test, now with section 5.6's time rule, still checked at use
(`verified_run.rs:61-75`). `FBX_VERIFIER_NOTE_KEYS` holds one or two vkeys separated by a space. A
mainnet start with `FBX_BACKUP_POSITION=verifier` and no key, or with a key of another deployment,
stops and names the setting, beside `check_backup_position` (`http.rs:1799-1808`).

**A future-dated held note.** If the exchange took a note signed by a fast clock (both clocks
fast), rule 5 refuses every honest later note. The documented reset is to restart the exchange: the
holder starts empty and takes the next note.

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
`deny_unknown_fields`, `lib.rs:632-636`), so in the meantime the trust model is today's. Custody C1
ships next. Real money needs C1. If C1 shipped first, its gates would stay closed: safe.

## 9. Recovery step R2

**Today.** R2 skips the prefix up to the newest `audit-checkpoints/<gen>/` object and walks the rest
(`restore.rs:47-57`, `:95-128`). The object is unsigned, written by the writer role, and only the
segment ending there is checked (`001zp:804-825`).

### 9.1 Archiving notes

At most once an hour (`VERIFIER_NOTE_ARCHIVE_EVERY`, 1 hour, a new `fbx-budget` constant), the
exchange puts its held note under `verifier-notes/<generation as 32 hex>/<20-digit u64::MAX − seq>`,
create-only, with the segments' compliance retention. If that key already exists (the sequence has
not moved, for example on an idle exchange or while a gap waits for Batch Replication), it skips
the put; a second put would be refused as a different object at the key (`store.rs:627-645`).

### 9.2 Which prefix R2 may skip

R2 reads one archive: the bucket in `FBX_BUCKET`. It lists `verifier-notes/<head generation>/` in
key order and tries at most 16 objects (`VERIFIER_NOTE_R2_TRIES`), so locked junk keys cannot make
it read without end. It takes the first object for which:

1. the key equals `u64::MAX − seq` of the body;
2. steps 1 to 5 of section 5.4 pass under the pinned, unrevoked keys;
3. `origin` names this journal's launch and the head's generation;
4. `fbx-bucket` is the configured backup bucket.

No age is checked: an archived note is evidence about a locked chain, not a gate. Then:

| R2 reads | It may skip through | Why that is covered |
| --- | --- | --- |
| The backup bucket (a region loss, or any restore from the backup) | the note's `seq` | The note is signed evidence about this very archive. |
| The primary bucket (a disk or host loss) | `fbx-primary`, if above 0 | The note binds the primary to the backup's verified prefix through that sequence, by the last clean audit (section 7.2). |
| Another bucket (a replacement) | nothing | No note names it. |

R2 then checks, as `checkpoint` does today (`restore.rs:113-127`), that the archived segment ending
at the start sequence exists and ends with the journal's hash there, and walks from it to the head.

- A note whose `seq` is above the archived head: refuse and page `r2_note_ahead`. The archive was
  truncated, or the journal forked.
- A note whose hash disagrees with the archived segment or the journal: refuse and page
  `r2_note_fork`.
- No usable note, or `fbx-primary` of 0: walk from genesis within the bound (`main.rs:1128`: 350,000
  records and 20 minutes; the pilot verifies about 25,000 segments in that time, `001zp:551-552`).

**In a region loss** only the backup exists. R2 reads it, and the note covers it directly.

**How far behind the start is.** The archive is hourly and the audit is hourly, so on the primary
path the start is at most about two hours behind the head, inside the bound's 3.4 hours of history
(`001zp:552`). When the hourly audit cannot finish in an hour, `fbx-primary` falls behind, R2 walks
further, and it may refuse; then `restore audit` applies. The audit's own scale limit is 1n's, with
S3 Inventory as its remedy (`001n:388`).

**Why not list both buckets inside R2.** Comparing each skipped segment's size, ETag and version by
listing would bind the archive too. But at the pilot's 7,250 segments an hour (`001zp:551`) a month
is about 5.2 million keys, 5,220 LIST pages per bucket per R2 (`python3 -c 'print(7250*24*30/1000)'`),
about $0.05. A year is about 63,500 pages per bucket. Even split into 8 parallel key ranges at an
assumed 0.2 s a page, that is about 26 minutes, past R2's 20. The hourly audit already does that
comparison, so its signed result is used instead. R2 would also need `s3:ListBucketVersions` on
the backup, which the writer role lacks.

### 9.3 When R2 refuses over its bound

A clean `restore audit` for the same head stands for R2: it walks every segment from genesis, a
superset of R2's walk. The 1zp runbook says so (section 16). The exchange stays stopped throughout,
and the reopening proceeds on the audit's success.

### 9.4 What stops, and the migration

- The exchange stops writing `audit-checkpoints/`: the background audit (`http.rs:2996-3010`) and
  `restore audit` (`restore.rs:74`) no longer publish. R2 stops reading them. `audit_checkpoint` and
  `publish_audit_checkpoint` are removed.
- `restore verify` reads `FBX_VERIFIER_NOTE_KEYS`, `FBX_VERIFIER_DEPLOYMENT` and
  `FBX_BACKUP_BUCKET`.
- Existing `audit-checkpoints/` objects are locked and cannot be deleted. They stay and are
  ignored. The real-money journal starts empty (`001zp:280-283`), so it never holds one.
- `verifier-notes/` is never a cut source. The cut stays 1n's: the backup chain's first gap
  (`001n:216-221`). `new-generation` also refuses a cut below the newest valid archived note's
  `seq`, beside 1n's refusal of a cut before the verifier's checkpoint file.
- Recovery's segment reads skip prefixes that are not a generation (`store.rs:191-224`, `:137`,
  `:165`), so a `verifier-notes/` object is never taken for a segment.
- The rig rehearsal (`check/recovery/rehearsal.py:645-661`) waits for a signed note from a rig
  verifier with a rig key, not an `audit-checkpoints/` object (S4).

## 10. Deployment

### 10.1 Host and network

| Part | What |
| --- | --- |
| VPC | `fbx-pilot-verifier`, `10.82.0.0/16`, us-west-2; one public subnet `10.82.0.0/24`; an internet gateway for SSH from the operator's /32, ECR pulls and CloudWatch in us-east-1; an S3 gateway endpoint for the backup bucket. |
| Peering | `aws_vpc_peering_connection` from the verifier VPC to the exchange's VPC in us-east-1 (today the default VPC, `172.31.0.0/16`), accepted by an `aws_vpc_peering_connection_accepter` in us-east-1. |
| Routes | Verifier subnet: `172.31.0.0/16` to the peering. Exchange VPC's route table: `10.82.0.0/16` to the peering. |
| Security groups | Exchange: TCP 9445 from the verifier's private address /32, by `aws_instance.verifier[0].private_ip` (cross-region peering cannot reference the other region's groups). Verifier: TCP 22 from the operator's /32; egress 443 and 9445 to the exchange's private /32. |
| Listener | The exchange's verifier listener, on port 9445 of its private address, by a new overlay `deploy/aws/compose.pilot-verifier.yaml` (as the custody overlay does for 9443). It answers only 1n's two calls, over mutual TLS with `verifier_ca`. Public sources reaching the Elastic IP are refused by the group. |
| Server name | The verifier dials the exchange's private address. Its server certificate carries that address as an IP SAN, or the verifier pins the server key; S5 tests one. |
| Host | `t4g.small`, Ubuntu, 20 GB encrypted root, IMDSv2, Elastic IP, all with `count` on `verifier_host`. Start order: chrony, then `fbx-verifier.service`, the `fbx-exchange` image by digest. |

When 1p slice 9d moves the exchange to `10.81.0.0/16`, the peering and the routes move with it;
`10.82.0.0/16` overlaps neither range. Peering adds no hourly charge; the data crossing regions is
already in the cost table.

### 10.2 IAM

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
no KMS. The host is administered by SSH, as 1n's module builds it; if it moves to Session Manager,
the `ssm:*` deny must narrow to parameter reads and `ssm:SendCommand`. The writer role gains
`cloudwatch:PutMetricData` limited to `FBX/VerifierHeld`. IAM Access Analyzer validates both before
apply (`001n:290`).

1n section 4's 10-second replication-status poll would need `s3:GetObject` on the primary. It has
no code, and this plan replaces it with the prefix-age alarm below, which pages on the same
condition: a copy pending for over 60 seconds while there is something to copy.

### 10.3 Alarms

All in us-east-1, to `fbx-pilot-alerts`, `treat_missing_data = breaching`, and built with `count` on
`verifier_host` so they do not fire while there is no host:

| Alarm | Metric | Fires |
| --- | --- | --- |
| `fbx-pilot-verifier-heartbeat` | `FBX/Verifier Heartbeat`, Sum, 60 s | below 1 for 2 periods: about 3 minutes before the gates close |
| `fbx-pilot-verifier-integrity` | `FBX/Verifier IntegrityBreach`, Maximum, 60 s | 1 or more for 1 period |
| `fbx-pilot-verifier-prefix-age` | `FBX/Verifier PrefixAgeSeconds`, Maximum, 60 s | above 60 for 2 periods |
| `fbx-pilot-verifier-audit` | `FBX/Verifier AuditIncomplete`, Maximum, 3,600 s | 1 for 2 periods |
| `fbx-pilot-verifier-held-note-age` | `FBX/VerifierHeld HeldNoteAgeSeconds`, Maximum, 60 s | above 60 for 2 periods |
| `fbx-pilot-verifier-two-keys` | `FBX/VerifierHeld PinnedNoteKeys`, Minimum, 1 day | 2 for 7 periods |

The two `FBX/VerifierHeld` metrics come from a timer on the exchange host, like the database-backup
freshness timer (`001zp` section 3.2). It reads the held note's age (86,400 on a 503) and the
number of pinned keys. The two namespaces differ so neither host can write the other's metrics.
S5 confirms that CloudWatch accepts seven one-day periods; if not, the runbook's weekly check
replaces the last alarm. The replication alarms stay (`main.tf:664-703`).

### 10.4 Keys: making, rotating and revoking

**Making.** The owner runs `fbx-operator note-key <deployment>-<n>` (new in S1) on the offline
device. It prints the vkey and writes the private file. Ansible copies the file once, with
`no_log`, from an operator-local path to `/opt/fbx/state/verifier/note.key` (0600, `fbx`). It is
never in git, Terraform state or Ansible variables (`001p` section 5).

**Rotating** (planned, old key trusted):

1. Make key `-2`. Pin it as slot B on the exchange, custody and R2's settings. Deploy.
2. Switch the verifier's key file. Notes are now signed by slot B.
3. **Ratchet.** Once the holder or custody accepts a slot-B note, it refuses slot-A notes
   (`note_retired_key`). The ratchet is in memory; after a restart it re-arms on the first slot-B
   note, which comes within one pass.
4. Wait until a slot-B note is archived under `verifier-notes/` and
   `aws s3api get-object-retention` on it shows `COMPLIANCE` with the segments' date.
5. Remove slot A everywhere and deploy. The two-keys alarm pages if step 5 waits 7 days.

**Emergency revocation** (key stolen or suspected, so old signatures cannot be trusted):

1. Remove that key's pin at once from the exchange, custody and R2. There is no overlap. All gates
   close.
2. R2 ignores every note signed by the revoked key, archived ones included. It walks from genesis
   within its bound, or a clean `restore audit` stands for it (section 9.3).
3. Build a new verifier host with a new key. Its old checkpoint file is not trusted, so it walks
   from launch; the gates stay closed for the time that walk takes.

## 11. Threat model

"Before" is specs 1n and 1o as written: an unsigned five-field position and unsigned R2
checkpoints. "After" is this plan. **The verifier is a trusted signer:** a valid signature proves
who signed, not that the signer read the bucket.

| Who | Before: can make the system believe | After: can make the system believe |
| --- | --- | --- |
| **Compromised exchange host** (writer role, journal, its own TLS keys) | Any fresh position, by setting its in-memory holder; custody then signs and broadcasts records the backup lacks. A different record at a sequence custody acts on. A forged `audit-checkpoints/` object, so R2 skips the prefix. | Nothing fresh: it holds no note key. It can withhold notes (gates close: safe) or replay an older valid one (stale at use, or a shorter prefix). A fake record line fails custody's hash proof. R2 skips only a prefix a signed note covers. It still defeats its own address gate and anything not gated, as any exchange compromise does. |
| **Compromised verifier host alone** (note key, read-only S3, verifier TLS leaf) | Any position whose record the exchange has. | It can sign a prefix the backup does not fully hold, with any past time: rule 8 stops only a missing or different *last* segment, so a gap earlier in the prefix passes. An honest exchange still refuses a note whose head or custody lines disagree with its journal (rules 4 and 7), so custody acts only on journaled records. It can make R2 skip a prefix (the genesis audit before money, 1zp section 13, still walks it). It can sign `fbx-primary` falsely. |
| **Both hosts compromised** | Everything above. | **Custody can be made to act on a made-up record:** the verifier signs a custody line, and the exchange skips rules 4, 7 and 8 and serves the note with a matching made-up line. The note's signature then means nothing. Custody's other checks still apply (the lease, its own terms, 1zs's owner inventory and the hardware wallet under Variant M). |
| **Lying storage provider** | That a missing or changed copy is present. | It can hide or delay objects: the note stays behind (safe). Wrong bytes fail the hash walk: no note. It can claim a lock or a copy it does not keep. The verifier cannot see that; only restore drills from the backup (`001n` section 4) test it. Residual. |
| **AWS account administrator** (shared account, D10) | Everything. | Still everything. They can snapshot the verifier's volume and read the key, change the roles, the alarms and the pins, stop either host, and turn off CloudTrail. Compliance mode stops them shortening a lock or deleting a locked version, even as root. Accepted for the pilot. |

**Production items, not pilot:**
- **A second witness:** an independent verifier with its own key, host and account, whose
  signature custody and R2 also require. C2SP notes carry several signatures, so the format holds.
- **A separate account for the verifier.** Plan 1zze (`specs/001zze-production-records.md`, branch
  `q/27`) puts production in its own account, away from the pilot, with the exchange and the
  verifier in that one account; a verifier account apart from the exchange's is a further item on
  top of 1zze.

## 12. Failure modes

"Closed" means the gate refuses; "prefix" means records up to the note's sequence pass and later
ones wait. Custody's gates (deposit cursor, signing authorization, first broadcast) follow one
rule, so they share a column. Trading is never gated.

| Event | Verifier | Exchange address gate | Custody gates | Alarm |
| --- | --- | --- | --- | --- |
| Verifier down | No notes. | Held note ages; closed 5 minutes after `verified_at`. | Same, on custody's clock. | Heartbeat, held-note age |
| Bucket lag (replication pending) | Signs the prefix each pass. | Prefix. | Prefix, by exact record. | Prefix age, if over 60 s |
| Gap (a copy failed) | Signs the prefix, still fresh. | Prefix; later records wait for Batch Replication. | Same. | Replication failure, prefix age |
| Mismatch, second version, delete marker or weak lock in the backup (walk or audit) | Signs nothing; latched if from the audit. | Closed at 5 minutes, inside the old prefix too. | Same. | Integrity, then heartbeat |
| Primary bucket outage | Unaffected (D1); the audit fails. | Prefix. | Prefix. | Audit incomplete |
| A pass verifies more than 512 gated records, or custody returns after a backlog | Unaffected. | Unaffected. | Older records proven by hash chain (section 6.3). | `custody_record_unproven` after 30 passes |
| Exchange unreachable from the verifier | No definitions, no new note; posts fail. | If up, its held note ages and closes at 5 minutes. | Same. | Heartbeat, held-note age |
| Exchange restarts | Next pass's note is taken (10 s). | Closed until then. | Same. | None |
| Recovery (new generation) | Walks again from launch (Q6). | Closed until a note of the new generation. | Same; custody re-learns positions. | Heartbeat during the walk |
| Clock fault on the verifier, or clock behind its floor | Signs nothing. | Closed at 5 minutes. | Same. | Heartbeat; integrity if the floor is over 5 minutes ahead |
| Clock fault on the exchange | Notes refused (`note_clock`). | Closed: no trusted time. | `GET verified_run` answers 503. | Held-note age |
| Clock fault on custody | Unaffected. | Unaffected. | Closed: custody has no trusted time. | Custody's own clock page |

## 13. Format gate (spec 001a)

This plan changes **no journal record, no replay acceptance rule and no snapshot encoding.**

- The note is not a record. It is held in the exchange's memory, served by a route, and stored as
  an object under `verifier-notes/`. Replay and snapshot restore never read it; recovery's segment
  reads skip non-generation prefixes (section 9.4).
- The verifier's checkpoint file is the verifier's own file (`001n:153-156`); it gains fields.
- R2's starting point changes. R2 is a check before reopening, not replay; a valid journal walks
  the same with or without a note, only further.
- The records route reads existing canonical lines and writes nothing.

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
| Backup version checks | One LIST per new object, $0.005/1,000 × 432,720 (1n had two) | $2.16 |
| Hourly listings | Both buckets (1n, first month; grows with retained objects) | $1.56 |
| Lock reads | Two GET-class per new primary object, $0.004/10,000 × 865,440 | $0.35 |
| Holder's rule 8 | Two LISTs per note, at most 8,640 notes a day: 518,400 × $0.005/1,000 | $2.59 |
| Custom metrics and alarms | Seven metrics × $0.30; six alarms × $0.10 | $2.70 |
| Metric calls | Two hosts, once a minute: 86,400 × $0.01/1,000 (rate to confirm) | $0.86 |
| Notes across regions | Worst case 49 KB × 8,640 a day × 30 at $0.02/GB | $0.25 |
| **Total** | `python3 -c 'print(round(12.10+5.20+0.69+2.16+1.56+0.35+2.59+2.70+0.86+0.25,2))'` | **~$28.46** |

1n's verifier rows came to $23.88. The hourly listing still grows to about $261.72 a month by year
seven (`001n:268`). S6 measures the real request count per segment on S3 and prices it at four
segments a second; MinIO cannot show that.

## 15. Slices

Order: S1, S2, S3, then custody C1, then S4, S5, S6. Each slice commits failing tests first, then
code; every test it touches must fail without its code. "Offline" means PostgreSQL and two MinIO
servers on the box or CI, standing in for the two regions.

**S2's first step is a spike:** two MinIO servers, versioned, Object Lock in compliance mode, with
`mc replicate add` between them. Pin whether MinIO replicates the lock and the hold, and how late.
If it cannot, the harness copies each object with its retention (`tests/support/mod.rs:142`,
`copy_to_backup`) on a seeded delay, and the slice states that replication timing is simulated.

### S1. The signed note (class A)

- **Files.** New `crates/fbx-note` (format, sign, verify, refusal codes, the section 5.6 time rule
  and the section 6.3 chain proof; it depends on nothing in the workspace, so custody can use it);
  vectors under `crates/fbx-note/tests/vectors/`; `fbx-budget` constants; `fbx-operator note-key`;
  `check/fbx_note.py` and its selftest, an independent Python check of the vectors using
  `check/ed25519_rfc8032.py`.
- **Spike first.** The `signed_note` crate and Go's `sumdb/note` against the vectors (section 4).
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
  refuse an unknown kind; check a chain proof's `prev` against the wrong neighbour.
- **Offline:** all.

### S2. The binary, the loop and the prefix fix (class A)

- **Files.** `crates/fbx-verifier/src/verifier.rs` (prefix on `Stop::Missing`; backup-only position
  path; the custody list), `checkpoint.rs` (new fields), `audit.rs` (lock comparison,
  `MissingInPrimary`, `fbx-primary`, the latch), a new `src/run.rs` (loop, signing, posting,
  clock floor, metrics), `crates/fbx-api/src/main.rs` (`verifier`, `clear-latch`,
  `reset-clock-floor`), the crate README.
- **Approved test edits** (only the expectation this plan changes): the gap test
  (`tests/pass.rs:41`) now expects the prefix run at 10 with a `verified_at`;
  `a_changed_primary_legal_hold_stops_an_idle_pass` (`:190`) and
  `a_second_version_in_the_primary_stops_the_pass` (`:377`) become audit findings that leave the
  run. Each is renamed for its new outcome.
- **Tests.** `a_gap_signs_the_verified_prefix_and_then_the_head_once_filled`;
  `under_steady_load_with_replication_lag_every_pass_signs_a_note` (a writer cuts a segment every
  250 ms for 120 s with replication 2 to 5 s behind, seeded; every pass signs and the held note is
  never older than two passes);
  `a_stopped_primary_does_not_stop_the_note`;
  `a_backup_mismatch_second_version_delete_marker_or_weak_lock_signs_nothing`;
  `an_audit_finding_in_the_backup_latches_until_cleared`;
  `a_primary_second_version_is_an_audit_finding_not_a_stopped_note`;
  `a_changed_primary_legal_hold_is_an_audit_finding`;
  `a_segment_missing_from_the_primary_resets_fbx_primary_and_pages`;
  `a_clean_audit_raises_fbx_primary_to_the_sequence_fixed_at_its_start`;
  `a_clock_fault_or_a_clock_behind_the_floor_signs_nothing`;
  `the_clock_floor_is_saved_only_after_the_exchange_answers_200`;
  `a_floor_more_than_five_minutes_ahead_pages_and_reset_clears_it`;
  `the_note_lists_every_gated_record_through_its_sequence_and_raises_the_floor_past_512`;
  `one_pass_over_more_than_512_gated_records_lists_the_newest_and_sets_the_floor`;
  `a_restart_keeps_the_custody_list_from_the_checkpoint_file`;
  `a_checkpoint_without_the_new_fields_walks_again_from_launch`;
  `production_refuses_a_custom_storage_endpoint`;
  `a_refused_or_timed_out_post_is_signed_again_next_pass`;
  `every_minute_puts_the_five_metrics`, against a local listener that speaks the CloudWatch query
  protocol.
- **Wrong builds to plant.** Sign the pinned head instead of the prefix; sign a prefix after a
  mismatch; refresh `verified_at` after a failed read; keep a primary read on the position path;
  save the clock floor before the 200; raise `fbx-primary` after an audit with a finding.
- **Offline:** all but real CloudWatch, which S6 shows.

### S3. The consumers (class A)

- **Files.** `crates/fbx-api/src/verified_run.rs` (holds the note; rules 1 to 8; the time rule in
  "inside"; the ratchet), `internal_protocol.rs` (submission `{note}`; custody answer adds `note`),
  `service.rs`, `http.rs` (signature before lookups; custody-line lookups; rule 8's listings;
  `check_backup_position` gains the key checks), `internal.rs` (records route), `main.rs`
  (`FBX_VERIFIER_NOTE_KEYS`, `FBX_VERIFIER_DEPLOYMENT`), the exchange-host timer.
- **Approved test edits** (each moves from a five-field submission to a signed note made with a
  test key; the outcome each asserts stays): in `crates/fbx-api/tests/http.rs`,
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
  `a_backup_position_not_yet_known_carries_retry_after_and_its_outcome`; and the holder tests in
  `tests/verified_run.rs` and the submission cases in `tests/internal_protocol.rs`. S3 lists the
  final set from `grep -n 'verified_run\|VerifiedRunSubmission\|backup-position' crates/fbx-api/tests/*.rs`.
- **Tests.** `the_holder_takes_only_a_note_signed_by_a_pinned_key`;
  `the_signature_is_checked_before_any_journal_or_bucket_lookup`;
  `a_replayed_older_note_moves_neither_the_held_position_nor_its_time`;
  `a_note_for_another_launch_generation_or_bucket_is_refused`;
  `a_note_whose_custody_line_disagrees_with_the_journal_is_refused`;
  `a_note_whose_last_segment_is_missing_from_the_backup_is_refused`;
  `after_a_slot_b_note_a_slot_a_note_is_refused`;
  `the_custody_listener_returns_the_held_note_byte_for_byte`;
  `the_public_route_keeps_five_fields_and_never_shows_the_note`;
  `a_fresh_behind_note_shows_an_address_inside_it_and_hides_one_after_it`;
  `five_minutes_after_verified_at_less_both_errors_the_address_is_hidden`;
  `a_mainnet_start_without_a_note_key_or_with_another_deployments_key_is_refused`;
  `the_records_route_answers_a_bounded_range_of_canonical_lines`;
  `the_verifier_listener_still_serves_only_its_two_calls`;
  `the_host_timer_puts_the_held_note_age_and_the_pinned_key_count`.
- **Wrong builds to plant.** Check age at acceptance only; skip the signature when the bucket
  matches; accept an equal `seq` with an older time; re-serialise the note; serve the note on the
  public route; skip rule 8.
- **Offline:** all, with the S2 binary as the real verifier.

### C1. Custody (fbx-custody repo, class A)

- **Files.** `crates/fbx-custody-service/src/lib.rs` (`VerifiedRunBody`, `Gate::check_all`, the
  records call, the chain proof), `src/pass.rs` (the cursor and broadcast gates), settings for two
  pinned vkeys, the deployment and the backup bucket. The signing gate follows with the 1zs adapter.
- **Tests.** `custody_advances_the_cursor_only_when_every_disposition_is_listed`;
  `custody_moves_the_cursor_over_an_empty_batch_on_a_fresh_valid_note`;
  `custody_broadcasts_only_when_its_exact_preparation_is_in_a_fresh_signed_note`;
  `custody_refuses_a_note_the_exchange_holds_but_custody_finds_stale_on_its_own_clock`;
  `custody_refuses_a_record_line_whose_hash_is_not_listed_or_proven`;
  `custody_refuses_an_unsigned_or_unknown_key_note`;
  `custody_on_a_mainnet_journal_refuses_an_answer_without_a_note`;
  `after_a_600_output_deposit_custody_proves_the_oldest_dispositions_by_chain`;
  `after_a_backlog_of_513_gated_records_custody_proves_its_pending_record`;
  `an_unproven_record_pages_after_30_passes`;
  `the_age_test_runs_after_the_records_call`.
- **Wrong builds to plant.** Trust the exchange's five fields; check age once per pass, not per act;
  hash the parsed record instead of the line's bytes; read "mainnet" from the exchange's answer.
- **Offline:** regtest and the S3 exchange, as custody's suites run today.

### S4. R2 trusts only signed notes (class A)

- **Files.** `crates/fbx-io/src/restore.rs` (section 9.2), `store.rs` (`verifier-notes/` put, skip
  and read; remove the audit-checkpoint pair), `crates/fbx-api/src/http.rs` (stop publishing;
  archive the held note hourly), `main.rs` (`restore verify` reads the keys; `new-generation`'s cut
  rule), `check/recovery/rehearsal.py` (wait for a signed note), the rig verifier with a rig key
  (`FBX_VERIFIER_DEPLOYMENT=rig`), and the 1zp runbook text.
- **Approved test edits.**
  `recovery_refuses_the_prefix_breach_when_the_archive_checkpoint_hash_is_forged`
  (`crates/fbx-io/tests/bounded_start.rs:1475`) plants a note that is validly signed but carries a
  hash that disagrees with the archive, and now expects the `r2_note_fork` refusal;
  `recovery_verifies_only_the_bounded_suffix_and_latches_a_breach` (`:1511`) plants a signed note at
  `key(5)` in place of its unsigned checkpoint;
  `recovery_rail_gate_refuses_a_forged_head_checkpoint_until_genesis_is_audited`
  (`crates/fbx-server/tests/writer.rs:12208`) plants an unsigned checkpoint beside no note, and its
  refusal stays.
- **Tests.** `r2_from_the_backup_trusts_a_signed_note_and_walks_only_the_suffix`;
  `r2_from_the_primary_skips_only_through_fbx_primary`;
  `r2_from_the_primary_with_fbx_primary_zero_walks_from_genesis`;
  `a_primary_segment_missing_below_the_note_is_not_skipped`;
  `a_forged_unsigned_audit_checkpoint_no_longer_shortens_r2`;
  `a_note_by_an_unpinned_or_revoked_key_is_ignored`;
  `a_note_for_another_bucket_is_ignored`;
  `a_note_ahead_of_the_archived_head_refuses_and_pages`;
  `r2_tries_at_most_16_note_objects`;
  `the_exchange_archives_its_held_note_hourly_and_skips_an_unchanged_sequence`;
  `existing_audit_checkpoints_stay_and_are_never_read`;
  `over_its_bound_r2_refuses_then_a_clean_restore_audit_reopens_the_same_head` (the whole
  sequence: refusal, `restore audit`, reopening);
  `the_rehearsal_reaches_reopening_on_a_rig_verifiers_note`.
- **Wrong builds to plant.** Take the newest object without a signature; skip through `seq` when
  reading the primary; take a note of another generation; take a note beyond the head; read more
  than 16 objects.
- **Offline:** all.

### S5. Deploy (class A for IAM; class B for the rest)

- **Files.** `deploy/aws/terraform/pilot/main.tf` (the verifier VPC, subnet, gateway, S3 endpoint,
  peering and accepter, routes, groups; section 10.2's policies; the six alarms with `count`; a
  `verifier_proof` switch for S6's buckets), `tests/records.tftest.hcl`,
  `deploy/aws/ansible/verifier.yml` (key file with `no_log`, unit, image by digest, chrony),
  `deploy/aws/compose.pilot-verifier.yaml`, `pilot-phase.yml`, the exchange-host timer, the runbook.
- **Approved test edits.** `the_verifier_reads_both_buckets` (`records.tftest.hcl:226`) becomes
  `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary`;
  `the_verifier_host_is_off_by_default` and `the_verifier_host_switch_builds_it` (`:623`, `:645`)
  gain the VPC, peering and alarms in their counts.
- **Tests.** `the_verifier_cannot_write_or_delete` (kept);
  `the_verifier_role_denies_ssm_secrets_and_the_database_backup_bucket`;
  `the_verifier_vpc_does_not_overlap_the_exchange_vpc_and_both_route_to_the_peering`;
  `only_the_verifier_private_address_reaches_port_9445`;
  `the_verifier_refuses_a_server_certificate_that_does_not_name_the_exchange`;
  `the_six_verifier_alarms_are_in_us_east_1_breach_on_missing_data_and_follow_verifier_host`;
  `the_verifier_key_file_is_0600_owned_by_the_service_user_and_never_logged`.
- **Checks.** `terraform test`, `ansible-playbook --check`, `check/pilot_rollout_selftest.py` via
  `run-ci`, IAM Access Analyzer. The IAM diff gets its own class A review.
- **Offline:** everything but AWS's enforcement.

### S6. Prove it on AWS (owner-authorised apply)

S6 never uses the pilot's production records buckets, whose objects lock for seven years. It uses
a proof pair, `fbx-pilot-verifier-proof-{primary,backup}-688090942172-<region>-an`, built by
`verifier_proof`: versioned, compliance lock with the shortest retention (1 day), replication with
RTC. The journal is a certification-profile journal on testnet rails, run only for S6. The pair is
removed once its locks expire.

1. The owner approves the apply and the cost. Apply with `verifier_host` and `verifier_proof`;
   install a key with deployment `proof`. Configure custody to require a note.
2. Show a real segment in the backup: one version, compliance lock, replicated from the primary.
3. Show a held note: custody's `GET verified_run` returns it, and `fbx-note` verifies it on the
   operator's machine with the pinned vkey.
4. Make a candidate record for each gate on a testnet rail: an address, a deposit disposition, a
   preparation, and (once the 1zs adapter exists) an authorization.
5. Stop the verifier before they are inside. Show all the gates refuse the candidate, and keep
   refusing 5 minutes after the last `verified_at`. The heartbeat and held-note-age alarms fire.
6. Start the verifier. Show the next note lists that exact record (sequence and hash), and each
   gate then passes it.
7. Count S3 requests per segment from the verifier's and exchange's request logs, as `fbx-io`
   counts each call (`store.rs`, `self.log(Op::…)`), and price them at four segments a second.
8. Keep the commands, outputs and alarm history as the slice's evidence.

## 16. Amendments to other specs

Edited in draft 1 (`244b6325`) or in this draft, where a sentence would otherwise contradict this
plan:

| Spec | Line | Edit |
| --- | --- | --- |
| 1n | 143-144 | Per-key version checks before an advance read the backup bucket; the primary is read by the hourly audit (D1). |
| 1n | 164 | The idle re-read is in the backup bucket. |
| 1n | 181 | The submission is `{note}`, a signed note. |
| 1n | 188-189 | The holder applies 1o section 1's rules as section 8.1 extends them. |
| 1n | 192-193 | Draft 1 added the note to the public route; this draft takes it out again (D13). |
| 1n | 205 | The replication-status poll is replaced by the prefix-age alarm (section 10.2). |
| 1o | 32-34 (new) | A pointer: the holder verifies the signature and applies rules 5, 7 and 8. |
| 1p | 107 | Draft 1's interim public path is taken out; the row keeps "peered with the primary VPC" and names the default VPC until slice 9d. |
| 1p | 121 | Restored to draft 1's original text. |
| 1zp | 561-564 | A clean `restore audit` stands for R2 at that head (section 9.3). |

Listed, not edited (no sentence contradicts; the owning slice edits them):
- **1n.** Section 4 gains section 10.3's alarms. Section 5's cost rows change as section 14 shows.
  Section 6's `verifier_host` gains the VPC and peering. Section 4's cut rule gains "never below the
  newest valid archived note". Done-when row 3 adds the prefix rule; row 11 the denies.
- **1o.** `GET verified_run` adds `note`; the custody listener adds `GET records`; done-when row 24
  adds `note_*` refusals.
- **1zp.** Section 15 is closed by S4. Section 3.10 adds "and its key pinned on the exchange,
  custody and R2". The R2-bounded text (`001zp:544-548`) names signed notes and `fbx-primary`.
  The rehearsal waits for a signed note.
- **1p.** Section 5's leaf-key row gains the note key: made offline, held only on the verifier
  host, 0600; lost means re-key and re-pin; stolen means section 10.4's revocation.
- **1zs.** Item 3 (`001zs:96-98`) holds; the adapter applies section 6.4 when it is built.
- **1zze** (branch `q/27`). Its section 5 already defers the verifier to this plan; the separate
  verifier account is a production item on top of it (section 11).

## 17. Open questions for the overseer

1. **Q1. Peering target.** Peer the new verifier VPC with the exchange's default VPC now, and move
   the peering when 1p slice 9d builds `10.81.0.0/16`? *Recommended: yes.*
2. **Q2. Signed-only R2 everywhere.** R2 trusts only signed notes on certification and rig journals
   too, with a rig verifier and rig key in S4. *Recommended: yes*, now that S4 owns the rehearsal
   change and keys are scoped by deployment.
3. **Q3. How custody gets `fbx-note`.** *Recommended: a git dependency on fbx-exchange at a pinned
   commit, with the vector test in custody's CI.* It needs custody CI to read this repo.
4. **Q4. The records route shows custody every line in a range**, not only gated ones, because a
   chain proof needs them. *Recommended: accept*; the custody listener is mutual-TLS and already
   reads withdrawals and deposits.
5. **Q5. Prefix-age threshold.** 60 seconds, keeping 1n's "pending over 60 seconds" page, rather
   than the reviewer's 15 minutes (the RTC threshold)? *Recommended: 60 seconds*; it counts only
   while there is something to copy, so a quiet exchange does not page.
6. **Q6. A new generation makes the verifier walk from launch**, which takes long at scale and keeps
   the gates closed meanwhile. Should S2 let it resume when its saved last segment is an inherited
   segment of the new active chain (the definitions name it with its original generation)?
   *Recommended: yes, as an S2 addition with its own test*; draft 2 does not include it.
7. **Q7. KMS and the production key.** A spike before the production spec must measure: whether
   KMS offers an Ed25519 key that signs in RFC 8032's pure form; the largest raw message it signs;
   and whether `fbx-note` verifies its signature over a real note body. The reviewer understands,
   unverified, that KMS signs pure Ed25519 only over messages up to 4,096 bytes; a body of up to
   49 KB would not fit. This plan asserts neither. *Fallbacks:* keep the 0600 file on a hardened
   host in the verifier's own account, or cap the signed body under the limit by moving the custody
   lines into a companion object whose SHA-256 the body carries.

## 18. Review round 1: findings and answers

Codex (C) and the Opus reviewer (O). "Fixed" names where.

| Finding | Answer |
| --- | --- |
| C1 (P1) A backup note lets R2 skip an unchecked primary breach | Fixed: section 9.2 (the note covers only the bucket it names; the primary needs `fbx-primary`, section 7.2) and `MissingInPrimary`. |
| C2 (P1) The compromised-verifier claim relied on the exchange | Fixed: section 11 rewritten; the verifier is a trusted signer; both hosts compromised let custody act on a made-up record; rule 8 added with what it does and does not add; second witness and separate account are production items. |
| C3 Over-bound R2 had no remedy | Fixed: section 9.3; the full sequence is an S4 test. |
| C4 Rotation can strand R2 | Fixed: section 10.4 (archived, locked slot-B note before removal; ratchet; two-keys alarm; emergency revocation). |
| C5 The 512 window strands records | Fixed: section 6.3 chain proof; D11 corrected; backlog and over-512 tests in S2 and C1. |
| C6 Clock error ignored | Fixed: section 5.6; S1 and S3 tests at opposing limits; age test last. |
| C, closing note: audit findings must keep coverage | Fixed: section 7.2 (lock comparison, `MissingInPrimary`, latch). |
| O P2-1 Wrong kind for the cursor gate | Fixed: section 5.1 gated kinds; zero-record act in 6.4; C1 test added. |
| O P2-2 Window trap | Fixed: section 6.3, pages in steps 4 and 5. |
| O P2-3 Over-bound reopen and the rehearsal | Fixed: section 9.3; S4 files and approved edits (`:1511` included). |
| O P2-4 Clock floor saved too early | Fixed: section 7.3; exchange reset in 8.1. |
| O P3 Backup audit findings do not stop signing | Fixed: section 7.2 item 4. |
| O P3 No prefix alarm | Fixed: section 10.3, prefix-age (threshold in Q5). |
| O P3 Primary lock check not buildable | Fixed: section 7.2 item 1 (compare with the backup copy; high-water marks). |
| O P3 R2 note handling | Fixed: section 9.2 (bucket check, key rule, 16 tries, no age on purpose, ahead and fork refuse and page) and 9.4 (never a cut source). |
| O P3 Hourly archive collides on an unchanged sequence | Fixed: section 9.1. |
| O P3 Bucket replacement | Fixed: `published_bound` (7.3); a replacement needs its own note (9.2) and a custody redeploy with the new bucket name; the replacement manifest carries `verifier-notes/` objects so the audit does not flood (S4 runbook). |
| O P3 Age-check order and clock error | Fixed: section 5.6 and 6.4 step 7. |
| O P3 Rotation ratchet | Fixed: section 10.4. |
| O P3 Key names and the example key | Fixed: section 5.2 (deployment pinned; `example` refused everywhere). |
| O P3 No independent detection | Fixed: rule 8. |
| O P3 Evaluation order | Fixed: section 5.4 and 8.1. |
| O P3 Closed kind list | Fixed: section 5.1. |
| O P3 Public route shows the note | Fixed: D13. |
| O P3 Signing gate owner | Fixed: section 6.4, "Owners". |
| O P3 Unlisted S3 test edits | Fixed: S3's approved edits. |
| O P3 S4 first edit needs a stated plant | Fixed: S4 (signed, wrong hash, `r2_note_fork`). |
| O P3 1n replication poll versus IAM | Fixed: section 10.2; 1n line 205 edited. |
| O P3 Alarms' region, `count`, split metrics | Fixed: section 10.3, 7.5 (`AuditIncomplete`). |
| O P3 D14 premise wrong | Fixed: D14, section 10.1. The reviewer is right. |
| O P3 Custody's "mainnet" test | Fixed: section 6.4 step 1. |
| O P3 S6 buckets, custody setting, cost | Fixed: S6. |
| O P3 Walk from launch after a new generation | Open: Q6. |
| O P3 "Held at `verified_at`" wording | Fixed: section 5.3. |
| O P3 Container access to chrony | Fixed: section 7.4. |
| O P3 "Extra setting" undefined | Fixed: section 7.4 (each setting required). |
| O P3 Ansible `no_log` | Fixed: section 10.4. |
| O P3 Cross-repo order | Fixed: section 8.3. |
| O Q7 KMS 4,096-byte limit | Recorded, not asserted: Q7. |

Rebutted: none. One choice differs from the overseer's example for R1: R2 does not list both
buckets itself, because at a year of pilot history that takes longer than R2's 20 minutes
(section 9.2, with the arithmetic); the hourly audit's signed `fbx-primary` binds the primary
instead. It meets R1's rule: the skipped prefix is covered by signed evidence about that archive.

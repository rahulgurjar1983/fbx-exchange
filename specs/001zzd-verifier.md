# Plan 1zzd: the remote verifier that gates real money

Status: plan, draft 5, 2026-12-23 (drafts `244b6325`, `8bf1446d`, `2d337fc6`, `92f46701`; Codex and Opus
reviews rounds 1 to 4, answered in section 18). Class A (journal backup, custody gates, keys, IAM).
Read at fbx-exchange `1e088cd3` (origin/main) and fbx-custody `main` (read through `gh api` on
2026-12-23); line numbers are there. Amends specs 1n, 1o, 1zp, 1p and 1zs (section 16). No product
code changes before this plan is approved. Nothing here is applied to AWS without the owner's word
(slice S6).

**Summary for the owner.**
- **The hazard.** Real money waits on one number: how far the backup region holds the journal,
  complete, linked and locked. Today nothing produces it. `crates/fbx-verifier` is a library with
  no binary, the Ansible play only makes a directory, and the number the exchange would accept is
  unsigned. Worse, the library gives no number at all while replication lags, which under steady
  trading is always, so every money gate would close after 5 minutes.
- **The fix.** A verifier host in the backup region reads only the backup bucket. It signs the
  longest verified prefix, "fresh but behind", as a standard signed note, and posts it to the
  exchange over a VPC peering. The exchange and custody each check the signature, and the age on
  their own clocks, at the moment they act. Custody proves the exact record it acts on.
- **One claim only.** A note says: the backup bucket holds this journal's records 1 to S, linked
  and locked. Recovery step R2 may use it only when it reads that backup bucket. Nothing vouches
  for the primary archive; the exchange's own genesis audit covers it, as today.
- **What it does not do.** The verifier is a trusted signer: if its host and the exchange host are
  both compromised, custody can be made to act on a made-up record. It does not cover an AWS
  administrator. A second witness and a separate account are production items (section 11).
- **The cost.** About US$39 a month in the first month, US$45 at one year and US$79 at seven years,
  plus about US$9 once for the AWS proof (estimates at the measured pilot rate, section 14). No
  journal record, replay rule or snapshot encoding changes (section 13).
- **Your decision.** One open question: the KMS spike (section 17).

## 1. Today's code

These references describe the code at `1e088cd3`, not the plan.

| Behaviour today | Code |
| --- | --- |
| A pass returns a run only when it reaches the source's head; a missing segment returns no run and no `verified_at`. | `crates/fbx-verifier/src/verifier.rs:131-159`, `:303-324`, `:364-370`, `:914-921` |
| The position path reads the primary too: versions, retention and hold of each key in both buckets. Each pass re-reads launch and the last key. | `verifier.rs:403-465`, `:567-611` |
| The required retention is `last record time + config.retention`, default 2,555 days. | `verifier.rs:76-85`, `:613-677` |
| The checkpoint file holds bucket, launch, generation, rails, snapshot and last segment; without rails, or on a generation change, the walk starts again from launch. | `crates/fbx-verifier/src/checkpoint.rs:27-41`, `:117-132`; `verifier.rs:378-383` |
| The hourly audit lists both whole buckets and compares the latest version's size and ETag for keys older than 15 minutes; it reads no locks. | `crates/fbx-verifier/src/audit.rs:56-61`, `:279-293`, `:457-541`; `fbx-budget/src/lib.rs:338` |
| Segments are single-part, create-only puts with a SHA-256 checksum and no encryption header; a different second put at a key is a breach. | `crates/fbx-io/src/store.rs:589-645` |
| The journal keeps each record's exact line; a segment's bytes can be rebuilt from its rows on a read-only client. | `crates/fbx-io/migrations/V1__journal.sql:10-25`; `crates/fbx-io/src/db.rs:1987` (`segment_at`); `src/reader.rs:105-108` |
| The verifier reads segment definitions from the exchange; definitions carry no time. | `crates/fbx-verifier/src/source.rs:19-43`, `:69-79` |
| Tests pin no run on a gap, and a primary problem stopping the pass. | `crates/fbx-verifier/tests/pass.rs:41-78`, `:190-217`, `:377-407` |
| The holder accepts an unsigned five-field position under five rules; an equal `seq` with an older time is accepted. "Inside" checks age at use and ignores clock error. | `crates/fbx-api/src/verified_run.rs:29-75`; `fbx-budget/src/lib.rs:539` |
| A trusted clock reports an error bound; above 1 ms it is a fault. Pilot hosts' chrony uses the Amazon Time Sync endpoint alone. | `crates/fbx-api/src/clock.rs:7-25`; `fbx-budget/src/lib.rs:27-28`; `deploy/aws/ansible/pilot-common.yml:25-46` |
| The verifier listener's two calls, custody's `GET verified_run`, the five-field submission and answer, the hash lookup before the holder, the address gate, the public route. | `crates/fbx-api/src/internal.rs:162`, `:195-199`, `:1062-1093`; `internal_protocol.rs:1727-1752`, `:2295-2320`; `http.rs:280-311`, `:2597`, `:4565-4583`, `:5893-5919`; `service.rs:1872-1968` |
| A mainnet start needs `FBX_BACKUP_POSITION=verifier`; the exchange reads `FBX_RETENTION_DAYS` with the environment. | `http.rs:1799-1808`; `main.rs:539-541`, `:578-583`, `:1730-1736`; `crates/fbx-api/src/retention.rs:63-84` |
| The writer's start reconciles with its archive bucket, so the exchange does not start while the primary is unreachable. | `crates/fbx-server/src/writer.rs:606`; `crates/fbx-io/src/archive.rs:66-140` |
| R2 (`restore verify`) reads one bucket, `FBX_BUCKET`: it needs the journal level with that bucket's head, starts at its newest unsigned `audit-checkpoints/` object and walks the rest. It writes nothing to the bucket. | `main.rs:1128-1175`; `crates/fbx-io/src/restore.rs:47-57`, `:79-128`; `store.rs:472-560` |
| The background audit and `restore audit` publish that object; the runbook's over-bound remedy is `restore audit`, then R2. Trading reopens after R2; rails stay paused until a two-key resume, which the writer refuses until its own genesis audit is clean. | `http.rs:2996-3010`; `restore.rs:65-75`; `001zp` sections 13.2, 14, 17; `001zp:561-564` |
| The rehearsal and three rig tests use unsigned checkpoints; about 24 HTTP tests submit five-field positions. | `check/recovery/rehearsal.py:645-661`; `crates/fbx-io/tests/bounded_start.rs:1475`, `:1511`; `crates/fbx-server/tests/writer.rs:12208`; `crates/fbx-api/tests/http.rs:6642-7551`, `:9896-10628` |
| The writer role puts and reads the primary and lists the backup; it cannot read backup objects. Bucket policies deny deletes and require create-only compliance-locked puts; none refuses SSE-C, SSE-KMS or a storage class. Replication uses `s3:ReplicateObject`. | `deploy/aws/terraform/pilot/main.tf:84-131`, `:190-230`, `:263-280` |
| The verifier role reads both buckets; its host sits in the backup's default VPC with SSH and an Elastic IP; both default VPCs are `172.31.0.0/16`. No custody instance exists in Terraform. | `main.tf:11-20`, `:133-149`, `:749-856`; `aws --profile fbx-pilot ec2 describe-vpcs --filters Name=is-default,Values=true --query 'Vpcs[].CidrBlock'` |
| Nothing sets `FBX_VERIFIER_LISTEN`; 1n's replication-status poll has no code. | `rtk proxy grep -rn FBX_VERIFIER deploy`; `rtk proxy grep -rln ReplicationStatus crates deploy check` |
| Custody's gate reads only `generation` and `seq`. It moves a deposit cursor only when every disposition of the batch is inside, and broadcasts only when its `prepared` record is inside. The signing gate belongs to the unbuilt 1zs adapter. | fbx-custody `src/lib.rs:623-636`, `:2599-2622`; `src/pass.rs:1023-1056`, `:2347-2356`; `specs/003a-3-custody-service.md:913-914` |
| The five deposit dispositions; a testnet4 custody stack with a pruned node already runs in staging. | `crates/fbx-server/src/book.rs:282-368`; `deploy/staging/compose.staging.yaml:29-82` |

## 2. The defect, with evidence

When the next segment is not in the backup yet, `verify_segment` returns `Stop::Missing`
(`verifier.rs:487`, `:493`), and the pass ends with no run and no `verified_at`
(`verifier.rs:364-366`, `:914-921`). Only reaching the source's head gives a run
(`verifier.rs:309-324`); `tests/pass.rs:56-57` pins `first.run.is_none()`. A segment is cut every
250 ms under load and replication takes seconds, so under trading no position would be published.
Spec 1n asks for the opposite: "a fresh but behind position" (`001n:166`, `:200`).

A second problem is trust. The holder takes any five fields that name a real record
(`verified_run.rs:29-52`), and custody believes whatever the exchange answers.

## 3. Decisions

Taken by the overseer (rounds 0 to 3) unless marked as this plan's.

1. **A note makes one claim:** the backup bucket it names holds records 1 to S of this journal's
   active chain, linked, single-version and compliance-locked, verified at the time it carries.
   Nothing in a note vouches for the primary.
2. **The verifier's position path reads the backup only.** A primary outage while the exchange
   runs does not close the gates. (The exchange cannot start during a primary outage, because its
   start reconciles with the primary, `writer.rs:606`.)
3. **A gap or lag publishes the verified prefix.** A mismatch, second version, delete marker or
   weak lock in the backup signs nothing, also when the audit finds it.
4. **The format is a C2SP signed note with a tlog-checkpoint layout, Ed25519.** The hash is a chain
   hash, not a Merkle root; tlog proofs do not apply.
5. **The key is made offline and held only on the verifier host** (0600 file, pilot). Consumers pin
   two slots. KMS is an open spike.
6. **Spec 1n's push is kept:** the verifier posts to the exchange; there is no second path.
7. **Age is checked at use, with both clocks' errors counted against the note;** no bound widens.
8. **Custody proves the exact record it acts on**: a signed list of gated records, and a hash-chain
   proof for anything not listed. Unknown kinds are ignored.
9. **R2 uses a note only when it reads the backup bucket** the note names (section 9). Otherwise it
   checks the primary in full; a clean `restore audit` stands for R2.
10. **The primary is monitored, never vouched for.** The verifier's audit pages on primary findings
    and signs nothing about them. The exchange's own genesis audit after a recovery covers it, and
    money waits for that audit (1zp sections 13.2 and 14).
11. **The verifier is a trusted signer** (section 11). The holder adds one independent check of the
    backup (rule 8).
12. **The verifier has its own VPC, `10.82.0.0/16`, peered across regions with the exchange's VPC**;
    egress is complete and destination-specific (section 10.1).
13. **One AWS account for the pilot**, recorded as a risk.
14. *(This plan's)* **The custody list is the newest 512 gated records with a `floor`**, because a
    range-only list is lost when custody misses a note or the exchange restarts.
15. *(This plan's)* **Only the custody listener serves the note;** the public route keeps its five
    fields, since the note would reveal how often money moves.
16. *(This plan's)* **The exchange archives held notes, for R2,** because the verifier's role cannot
    write. The note is signed, so the writer role can carry it.

## 4. Build or buy (searched 2026-12-23)

| Candidate | What it gives | Used here |
| --- | --- | --- |
| C2SP [signed-note](https://c2sp.org/signed-note) | Body, blank line, signature lines; Ed25519 key IDs; vkeys; unknown-key rules; several signatures. | **Adopted.** Several signatures allow a second witness later. |
| C2SP [tlog-checkpoint](https://c2sp.org/tlog-checkpoint) | Origin, size, base64 hash, extension lines. | **Layout adopted**, not conformance: the hash is not an RFC 6962 root. Extension lines are "NOT RECOMMENDED" for log monitors; we have none, and Ed25519 signs them. |
| Rust [`signed_note`](https://docs.rs/signed_note) 0.2.0 (Cloudflare azul) | A C2SP signed-note implementation. | **S1 spikes it** against our vectors and Go's `golang.org/x/mod/sumdb/note`; else hand-roll on `ed25519-dalek` and `sha2`, already in `Cargo.lock`. |
| Rekor, C2SP witnesses, Tessera | Transparency logs and cosigning. | **Deferred:** they need a Merkle log. |
| S3 Replication Time Control and metrics | That copies arrive, and how late. | **Alarms only** (kept). |
| S3 Object Lock and legal hold | Immutability per version. | **Checked by the verifier**, not a substitute. |
| S3 Inventory | A listing file. | **Later replacement** for the weekly sweep (section 14). |
| VPC interface endpoints | Private paths to ECR, CloudWatch, STS. | **Not used:** hourly cost per service and zone; 443 out through the gateway is correct. |

## 5. The signed note

### 5.1 Grammar

UTF-8 text: the body, one empty line, then signature lines. `LF` is U+000A.

```
note-body   = origin LF seq LF hash LF bucket LF verified LF clock LF floor LF *(custody LF)
origin      = "fbx/" 64(lowhex) "/" 32(lowhex)      ; launch record hash / active generation
seq         = decimal                               ; last record of the verified run
hash        = b64-32                                ; SHA-256 of the record line at seq
bucket      = "fbx-bucket " bucket-name             ; the backup bucket read
verified    = "fbx-verified-at " decimal            ; trusted UTC at the pass's start, microseconds
clock       = "fbx-clock-error " decimal            ; the verifier clock's error bound, microseconds
floor       = "fbx-floor " decimal                  ; every gated record in [floor, seq] is listed
custody     = "fbx-custody " decimal SP kind SP b64-32
kind        = 1*64(%x61-7A / "_")
decimal     = "0" / (%x31-39 *DIGIT)                ; no leading zero; fits u64
b64-32      = 44 characters: canonical RFC 4648 base64 of 32 bytes, with "="
bucket-name = 3*63(%x61-7A / DIGIT / "." / "-")
signature   = %xE2.80.94 SP key-name SP b64-sig LF  ; em dash
```

- `seq` ≥ 1; `floor` in 1..`seq`; `clock` ≤ 1,000 (above 1 ms the clock is in a fault).
- Custody lines rise strictly, each in `[floor, seq]`, at most 512 (`VERIFIER_NOTE_CUSTODY_MAX`).
- **Gated kinds:** `deposit_credited`, `deposit_suspense`, `house_funded`, `deposit_quarantined`,
  `foreign_received`, `attempt_authorized`, `withdrawal_prepared`. A consumer ignores a kind it does
  not know.
- A note is at most 65,536 bytes (`VERIFIER_NOTE_MAX_BYTES`); 512 lines of about 95 bytes are under
  49 KB. A consumer reads at most 16 signature lines.

### 5.2 Keys and signature input

- **Key name** `fbatchex.com/verifier/<deployment>-<n>`. Every consumer has `FBX_VERIFIER_DEPLOYMENT`
  and refuses a pinned key of another deployment, so a rig key is never pinned in production. The
  deployment `example` is refused everywhere.
- **Key ID:** first 4 bytes of SHA-256(name ‖ `0x0A` ‖ `0x01` ‖ 32-byte public key).
- **vkey:** `<name>+<8 hex key ID>+<base64(0x01 ‖ public key)>`.
- **Signature input:** the body bytes through the last body line's `LF`; the blank line is not
  signed. Ed25519 is RFC 8032's pure form; the signature line carries base64(key ID ‖ signature).
- **Private key file:** Go `sumdb/note`'s `PRIVATE+KEY+<name>+<hex ID>+<base64(0x01 ‖ seed)>`,
  pinned against Go in S1's spike.

### 5.3 Worked example

A test key whose seed is SHA-256 of `fbx-note worked example, never a real key`; other values are
made up; the signature is real (made with `check/ed25519_rfc8032.py`; S1 checks it in).

vkey: `fbatchex.com/verifier/example-1+f9023bb8+Aau7UoQbqw9mJM3dNb/S9feY7v33iq27P3683+SVdBuF`

```
fbx/7b1a23d3e35159072a5ac64b12ac4d02843be63729959da84a6a795e2427b2c5/7c2f4e9a1b3d5f60718293a4b5c6d7e8
184467
hdZg/UBNbpXPbQSqEvumFN63y/6HHPk/kiVCuIlCjJ8=
fbx-bucket fbx-pilot-records-backup-688090942172-us-west-2-an
fbx-verified-at 1798027200123456
fbx-clock-error 250
fbx-floor 1
fbx-custody 183902 deposit_credited R8boNsfY6irJvSW1I+ly2oWC5E8ajWi4PI/zfKG38FI=
fbx-custody 184311 attempt_authorized I1+uwRjXmUkvcKA0WsI60E405QZCz5t/stQJivsb7eg=
fbx-custody 184460 withdrawal_prepared fLZehkhnZ583pX72oNmnLLn2ZRoJLRH5tf+6i0EuRs4=

— fbatchex.com/verifier/example-1 +QI7uAPb3XLKaWeEoWbGpDGuDEb3b/HH3kVS5r4JmP1jgLVfRCR+438BM6Mw/mdOfqOj01T5EYeqB9Ct0Ixu3AxXtwg=
```

It reads: a pass that began at 2026-12-23T12:00:00.123456Z (±250 µs) verified that this backup
bucket holds every record from 1 to 184,467 of that journal and generation, linked and locked; the
record at 184,467 hashes to line 3; three gated records are listed. Body SHA-256
`03da16b35f55133161a86aebb69dc0a87b721f51594089537f1c9101aef25286`. Its deployment is `example`, so
every consumer refuses it.

### 5.4 Verification, in order (`fbx-note`, before any lookup)

1. At most 65,536 bytes, valid UTF-8, no control character but `LF`, ends with `LF`.
2. Split at the last empty line: body (with its final `LF`), then 1 to 16 signature lines.
3. Each signature line: em dash, space, name, space, canonical base64.
4. A signature counts only if its name and key ID both match a pinned key. Each counting signature
   must decode to 68 bytes and verify over the body; one failure refuses the whole note
   (`note_bad_signature`). None counting: `note_unknown_key`. Unknown keys are ignored.
5. The body matches section 5.1 exactly.

Failures of steps 1, 2, 3 and 5 are `note_malformed`.

### 5.5 Refusal codes

| Code | Raised by | Meaning |
| --- | --- | --- |
| `note_malformed`, `note_unknown_key`, `note_bad_signature` | `fbx-note` | Section 5.4. |
| `note_retired_key` | holder, custody | Slot A after a slot-B note was accepted (section 10.4). |
| `note_origin` | holder, custody, R2 | Not this journal's launch or active generation. |
| `note_bucket` | holder, custody, R2 | Not the configured backup bucket. |
| `note_record` | holder | The journal's record at `seq` has another hash. |
| `note_custody` | holder | A listed record's hash or kind disagrees with the journal. |
| `note_rebuild_failed` | holder | Rule 8 found no definition ending at `seq`, or could not rebuild its bytes. |
| `note_not_in_backup` | holder | Rule 8: the backup lacks the segment, or its size or ETag differ from the rebuilt bytes. |
| `note_behind` | holder | Lower `seq`; equal `seq` with another hash; older `verified_at`. |
| `note_future` | holder, custody | Certainly in the future (section 5.6). |
| `note_clock` | holder, custody | No trusted time. |
| `note_stale` | every gate, at use | Possibly older than 5 minutes. |

A refused submission answers 409 `{"code":"refused","reason":"<code>"}` (`internal_protocol.rs:2356`).

### 5.6 Time, with both clocks' errors

`v` = `fbx-verified-at`, `ev` = `fbx-clock-error`; the consumer reads `now` with error `ec`
(`ClockHealth.error_ns`, rounded up to microseconds; a fault is `note_clock`).

| Test | Refuse when | Why |
| --- | --- | --- |
| Certainly future | `v − ev > now + ec` → `note_future` | Signed after the latest possible real now. |
| Possibly stale | `(now + ec) − (v − ev) > 5 minutes` → `note_stale` | Real signing time ≥ `v − ev`, real now ≤ `now + ec`, so a passing note is at most 5 real minutes old. |

The window shrinks by at most `ev + ec` (under 2 ms) and never widens. The age test is the last step
before every act: after the archive wait at the exchange (`001o:44-47`), after every network call at
custody.

## 6. What custody checks

### 6.1 The list and the records route

The verifier keeps (sequence, kind, SHA-256 of the line) for the newest 512 verified gated records;
dropping one sets `floor` to its sequence plus one. The custody listener gains
`GET /internal/v1/records?from=&through=`:

- 200 `{"generation", "records": [{"seq", "line"}…], "next"}` with each record's **stored**
  `journal.line` (`V1__journal.sql:13`), never a re-serialisation, in order on the active chain.
- At most 10,000 records and 8 MiB (`VERIFIER_PROOF_MAX`, `VERIFIER_PROOF_BYTES`); `next` names the
  first record not sent when the byte cap ends the answer. Off-chain ranges are 400 `malformed`.
- A read: no lease, nothing written. Custody makes at most 4 calls per pass. It shows custody every
  record in the range, which the overseer accepted (Q4, round 2).

### 6.2 Membership proof of the record at sequence `s` (`s ≤ seq`)

1. **Listed:** read line `s`; its SHA-256 equals the listed hash; its `seq` and `kind` match.
2. **Not listed:** the anchor is the lowest custody line above `s`, else the head (`seq`, `hash`).
   Read lines downward from the anchor; each line's SHA-256 must equal the `prev` of the line above,
   and the anchor line must hash to the signed value, until line `s`.
3. Custody keeps a proven (sequence, hash) for each pending record and the lowest proven point, per
   generation, across passes. A proven hash stays true for that generation.
4. A gated record in `[floor, seq]` that is not listed pages `custody_list_incomplete`.
5. A record unproven for 30 passes pages `custody_record_unproven`; custody keeps trying.

### 6.3 The check before each act (custody C1, and the 1zs adapter)

1. Read `GET /internal/v1/verified_run` and take `note`. Refuse an answer without one on a mainnet
   journal (decided from custody's own rail settings) or when `FBX_CUSTODY_REQUIRE_NOTE` is true.
2. Section 5.4 against custody's own pins; slot A refused after a slot-B note.
3. `origin` names custody's pinned launch (`001o:287`) and noted generation; a new generation follows
   today's `NewGeneration` path.
4. `fbx-bucket` is custody's configured backup bucket.
5. Each record the act waits on: `s ≤ seq`, proven by section 6.2.
6. The line says exactly what custody will do (deposit identity and kind; transaction bytes and
   txid; withdrawal id, attempt, kind, destination, amount, inputs or nonce, fence).
7. **Last:** section 5.6 on custody's own clock.

An act on no record (a cursor over an empty batch, `003a-3:913-914`) needs steps 1–4 and 7. One
check serves one act. fbx-custody-service owns the cursor gate (`pass.rs:1046-1056`) and the
first-broadcast gate (`pass.rs:2347-2356`); the signing gate belongs to the 1zs adapter (custody
slice 18 onward, not built), which applies this section when built.

## 7. The verifier

### 7.1 One pass (every `VERIFIER_EVERY`, 10 s)

1. Read the trusted clock. A fault, or a time at or before the clock floor (section 7.4): stop.
2. If any backup finding is open (section 7.3): stop, sign nothing.
3. Ask the source for definitions from the checkpoint, as today.
4. Read versions **by page**: one `ListObjectVersions` from the last verified key, covering it and
   up to 1,000 keys after it, plus one for the launch key; during a catch-up the walk fetches the next
   page when it passes the end of the current one. Each key read must have exactly one version and
   no delete marker; a key absent from the page is Missing until the next pass.
5. Read up to 16 segment bodies ahead concurrently (GET, then HEAD for lock and hold), then process
   the results **strictly in sequence order**:

| Result for the next segment `i` | Action |
| --- | --- |
| Verified, and links to `i − 1` | Extend the prefix to `i`; go on to `i + 1`. |
| Missing (not yet in the backup) | Stop. Sign the prefix through `i − 1`. Discard every later result, whatever it shows; those segments are read again when the gap fills. |
| Mismatch, second version, delete marker, weak lock | Stop. Sign nothing. Report an integrity breach. |
| Head behind or changed, or a read failure | Stop. Sign nothing. |
| Reached the pinned head | Sign the head. |

6. Before the launch segment verifies there is no note. When nothing lies beyond the checkpoint,
   the re-read of step 4 and of the last body comes before a fresh time is signed.
7. Build the body with step 1's time and error, sign, and post `{"note": "<text>"}`. Refusals and
   timeouts are counted; the next pass signs again.

`Verifier::pass` returns `run: Some(prefix)` and `verified_at: Some(now)` on `Stop::Missing`, with the
stop kept as the reason; other stops keep `Pass::nobody`.

**After a new generation**, the verifier resumes from its checkpoint when the saved last segment's
key and end hash appear in the new chain's definitions with their original generation, the launch is
the same, and the backup copy of that segment is re-read as `bind_saved` does
(`verifier.rs:377-477`). The custody list carries across. Otherwise it walks from launch.

**Walk from launch** (lost or untrusted checkpoint), at 48 ms a segment (`001zp:551`), 16 in flight,
7,250 segments an hour: about 4.4 hours at one month, 2.2 days at one year, 15 days at seven years
(`python3 -c 'print(5.22e6*.048/16/3600, 63.5e6*.048/16/86400, 444.5e6*.048/16/86400)'`). The gates
stay closed meanwhile. S6 measures the real rate.

### 7.2 The audit (monitoring)

The audit signs nothing about the primary and gates nothing on it. Backup findings stop signing.

| Pass | When | Procedure |
| --- | --- | --- |
| **Incremental** | hourly | (1) For the active generation's prefix, list both buckets' versions from the saved mark. (2) In key order, a key present in both buckets with a primary copy over 15 minutes old is compared (one version each, no delete marker, equal size and ETag), its primary retention and hold are read and compared with the backup copy's, and the mark advances past it. (3) The first key that is younger, or missing from either bucket, stops the mark; later keys are still checked for versions and delete markers. (4) A new active generation starts a new mark at its prefix. (5) The other prefixes (`snapshots/`, `recoveries/`, `verifier-notes/`) are listed whole and compared once per key, tracked in a seen-set. (6) Every open finding's key is re-listed. |
| **Weekly sweep** | weekly | Both whole buckets, in 8 parallel key ranges: versions, delete markers, size and ETag, and backup keys missing from the primary. Locks are not re-read. |

### 7.3 Findings

A finding is stored in the checkpoint file and stays open until a re-list of its key comes back clean.

| Finding | On | Effect while open | Cleared by |
| --- | --- | --- | --- |
| Content or hash mismatch (bytes, records or chain binding), second version, delete marker, weak lock, hold differs | the backup copy | **Sign nothing**; `IntegrityBreach` pages | `fbx-exchange verifier clear-latch <key>`: re-lists the key and re-reads its bytes, chain binding to its neighbours, versions and lock, and clears only if all are clean. A second version or delete marker can never re-list clean (deletes are denied to everyone); the remedy is 1n's backup-bucket replacement |
| Second version, delete marker, missing in backup or in primary, size or ETag differs, lock or hold differs | a primary key of the active chain (a key of the exchange's current definitions) | `PrimaryFinding` pages; signing continues | a clean re-list only (each hourly run re-lists it); **never by acknowledgement** |
| Any of the above | a primary key outside the active chain (orphans after a cut, `snapshots/`, `recoveries/`, `verifier-notes/`, `audit-checkpoints/`) | `PrimaryFinding` pages | a clean re-list, or `ack-finding <key> <reason>`, run by an operator with SSH to the verifier host; it pages `verifier_finding_acknowledged`, is recorded with operator, reason and time, and expires after 30 days |

The exchange host has no path to the verifier host (section 10.1), so it cannot clear or acknowledge
anything.

### 7.4 The checkpoint file

It gains: the custody list and `floor`; the incremental marks and seen-sets; open findings and
acknowledgements; `published_bound` (1n's replacement rule); and `clock_floor`.

- `clock_floor` is the `verified_at` of the last note the exchange answered 200, saved only after the
  200. If it is more than 5 minutes ahead of now the verifier pages `verifier_clock_floor_ahead`;
  `fbx-exchange verifier reset-clock-floor` clears it with the service stopped.
- A file without the new fields walks again from launch, as a file without `rails` does today.

### 7.5 Settings and metrics

The verifier is `fbx-exchange verifier`, beside `restore` (`main.rs:245`): the role already pulls the
image, and it reuses `SystemClock` (`clock.rs:190-344`), which reads host chrony as the exchange does.

| Setting | Meaning |
| --- | --- |
| `FBX_ENVIRONMENT`, `FBX_RETENTION_DAYS` | As the exchange reads them (`main.rs:539-541`); production refuses custom S3 endpoints (`001n:120-124`). |
| `FBX_VERIFIER_DEPLOYMENT` | Must equal the key's deployment part. |
| `FBX_BACKUP_BUCKET`, `FBX_BACKUP_REGION`, `FBX_PRIMARY_BUCKET`, `FBX_PRIMARY_REGION` | The primary is read by the audit only. |
| `FBX_METRICS_REGION` | `us-east-1`. |
| `FBX_VERIFIER_EXCHANGE_URL`, `FBX_VERIFIER_SERVER_CA`, `FBX_VERIFIER_CLIENT_CERT`, `FBX_VERIFIER_CLIENT_KEY` | Mutual TLS to the exchange's private address over the peering. |
| `FBX_VERIFIER_NOTE_KEY`, `FBX_VERIFIER_STATE` | Key file (0600) and state directory (0700). |

Each is required. Every minute it puts, in `FBX/Verifier`, zero included: `Heartbeat` (notes
accepted), `IntegrityBreach`, `AuditIncomplete`, `PrimaryFinding` and `OldestUnverifiedAgeSeconds`.

**`OldestUnverifiedAgeSeconds`** = now − the time of the oldest record not yet verified, which is the
first record of the first unverified definition. The definitions answer gains that record's `time`
(read from its stored line by the exchange), so the value is exact, needs no state and survives a
restart. It is 0 when nothing is pending, and grows under a backlog even while the prefix advances.
When the verifier cannot read definitions, it keeps growing from the last time it read, which the
checkpoint file keeps.

## 8. The consumers

### 8.1 The exchange's holder

It takes a note only when all hold, in this order, and otherwise keeps what it held:

1. Section 5.4 under `FBX_VERIFIER_NOTE_KEYS`; not slot A after a slot-B note.
2. `origin` is the journal's launch hash and active generation.
3. `fbx-bucket` is `FBX_BACKUP_BUCKET`.
4. The journal's record at `seq` has exactly `hash`.
5. Not behind: higher or equal `seq` (equal with the same hash), and `verified_at` not older.
6. A trusted time, and not certainly future.
7. Custody lines above the held `seq` match journal records' kind and hash.
8. **Independent check**, when `seq` differs from the last sequence that **passed** rule 8: on the
   read-only journal client, find the segment with `last = seq` (no generation filter, so an
   inherited segment is found) and rebuild its bytes with `segment_at` (`db.rs:1987`, as
   `ArchiveReader::segment` does, `reader.rs:105-108`). List the backup for that key with one
   `ListObjectsV2`. Its size must equal the bytes' length and its ETag the bytes' MD5. No definition
   or a failed rebuild is `note_rebuild_failed`; a missing or different object is
   `note_not_in_backup`. Both keep the previous note and page. The rebuild runs within the existing
   `STATEMENT_BOUND` (`fbx-budget/src/lib.rs:183`).

The signature is checked before any lookup; S3 moves today's hash lookup (`http.rs:284-297`) after
step 1. Rule 8 makes no primary call. It shows that a compromised verifier alone cannot sign ahead of
the backup's last segment; it checks nothing earlier in the prefix, and a compromised exchange skips
it. A multipart object's ETag never equals an MD5, so such an object would fail rule 8: liveness only.

"Inside" stays the address gate's test, with section 5.6, at use. `FBX_VERIFIER_NOTE_KEYS` holds one or
two vkeys; a mainnet start without one, or with another deployment's, stops beside
`check_backup_position`. A note held from a fast clock blocks later honest notes (rule 5); restarting
the exchange is the documented reset.

### 8.2 The routes

| Route | Change |
| --- | --- |
| `POST /internal/v1/verified_run` (verifier listener) | Body `{"note": "<text>"}` only. |
| `GET /internal/v1/verified_run` (custody listener) | Adds `note`, byte for byte; 503 unchanged; `"note": null` on `primary` (certification). |
| `GET /internal/v1/records` (custody listener) | New (section 6.1). |
| `GET /internal/v1/segment_definitions` (verifier listener) | Each definition adds `time`, its first record's time. |
| `GET /v1/backup-position` (public) | Unchanged five fields; never the note. |

**Order across repos.** Exchange S3 first: today's custody ignores `note` (`lib.rs:632-636`). Custody
C1 next; real money needs C1. If C1 shipped first, its gates would stay closed.

## 9. Recovery step R2

### 9.1 Archiving notes

The exchange puts its held note under `verifier-notes/<generation>/<20-digit u64::MAX − seq>-<8-hex key ID>`,
create-only with the segments' compliance retention, every 15 minutes (`VERIFIER_NOTE_ARCHIVE_EVERY`)
and at once when the signing key changes. It skips the put when that exact key exists
(`store.rs:627-645` would refuse a different second put). Two keys may each archive a note at one
sequence; both state the same claim, so R2 takes whichever is valid first in key order. Replication
copies notes to the backup, where R2 reads them.

### 9.2 What R2 does

R2 reads two buckets: its own archive, `FBX_BUCKET`, as today, and the backup through a second
storage client (`FBX_BACKUP_BUCKET`, `FBX_BACKUP_REGION`).

1. As today: the exchange is stopped and the journal caught up from its archive.
2. **Ahead listing.** List `verifier-notes/<head generation>/` keys that sort before the first key of
   sequence head + 1 (notes claiming a later sequence), at most 16. A valid note among them refuses and
   pages `r2_note_ahead`. More than 16 keys ahead pages `r2_note_junk` and takes the primary path
   (step 7) rather than refusing: junk is not evidence of truncation, refusing would let one
   compromise force full audits for seven years, and the primary path skips nothing (a journal
   behind its archive is still refused there, `archive.rs:66-140`).
3. **Candidates.** From `start-after` the last key of sequence head + 1, at most 16 objects. Take the
   first whose key matches its body, that passes section 5.4 under pinned unrevoked keys, names this
   launch and the head's generation, and whose `fbx-bucket` is the backup. None among 16: page
   `r2_note_none` and take the primary path. No age is checked: an archived note is evidence about a
   locked chain.
4. **Level.** With one `ListObjectVersions` of the backup (more pages if needed), check that every
   segment key from the note's segment through the head's segment is present with one version.
   Missing keys mean "not level yet": list again until the level deadline. `Archiver::reconcile` is
   not used for this; it checks only the last two segments (`archive.rs:86-118`).
5. **Bind to the signed hash.** The note's `seq` and signed `hash` must equal both the journal's hash
   at `seq` and the end hash of the backup segment ending there, rebuilt from its bytes. Any
   disagreement refuses the note, pages `r2_note_mismatch`, and takes the primary path.
6. **Walk.** From exactly that checkpoint, walk the journal against the backup's objects to the head.
   A missing, mismatched or under-locked backup object pages `r2_backup_fault` and takes the primary
   path. It **never latches an archive breach**: `db.latch_archive_breach` (`restore.rs:167`) stays for
   a breach in R2's own archive, `FBX_BUCKET`, as today (`archive.rs:72-77`, `:612-622`).
7. **Primary path.** R2 reads `FBX_BUCKET` with no skip: genesis within its bound of 350,000 records.
   Over the bound, or past its deadline, a clean `restore audit` stands for R2 (section 9.3).

**Deadlines.** Today one `RECOVERY_VERIFY_BOUND` (20 minutes) wraps the whole verification
(`main.rs:1159`). It becomes two: the level wait of step 4 has its own `R2_BACKUP_LEVEL_WAIT`
(15 minutes, the RTC threshold), runs outside the 20 minutes and keeps the lease (`keep_lease`,
`restore.rs:129`); then the verification, the backup walk or the primary path, has the 20 minutes. A
fallback to the primary path after a backup fault starts its own 20 minutes. A backup that never
levels costs 15 minutes, then the primary path with its full bound.

**What it reads and costs.** R2 runs on the exchange host in us-east-1 and reads the backup in
us-west-2. The writer role gains `s3:GetObject`, `s3:GetObjectVersion` and `s3:GetObjectRetention` on
backup objects (it already lists the backup). The suffix is at most about 15 minutes of segments plus
replication lag: at the 250 ms peak about 3,600 segments of about 100 KB, about 0.36 GB, under $0.01 of
cross-region transfer. At an assumed 120 ms a cross-region segment that is about 7 minutes, inside the
20-minute bound; S6 measures it.

**In a region loss** only the old backup exists. The runbook sets both `FBX_BUCKET` and
`FBX_BACKUP_BUCKET` to it.

**On the primary path** (step 7), R2 is the existing check with no skip. When it is over its bound the
cost is a full `restore audit` with the exchange stopped: about 40 minutes at one month and 121
minutes at three months (`001zp:800-801`); extended linearly, about 8 hours at one year and 57 hours
at seven years.

### 9.3 Reopening, and what stops

- A clean `restore audit` for the same head stands for R2; on success both end the same way
  (`main.rs:1128-1175`). The 1zp runbook says so.
- Trading reopens after R2. Deposits and withdrawals wait: rails stay paused until a two-key
  `rail_resumed`, which the writer refuses until its own genesis audit of the primary is clean
  (`001zp` sections 13.2, 14 and 17).
- The exchange stops writing `audit-checkpoints/`; R2 stops reading them; existing ones stay, locked
  and ignored. `audit_checkpoint` and `publish_audit_checkpoint` are removed.
- `verifier-notes/` is never a cut source; the cut stays 1n's backup first gap (`001n:216-221`), and
  `new-generation` refuses a cut below the newest valid archived note's `seq`.
- Recovery's segment reads skip non-generation prefixes (`store.rs:191-224`).
- After an emergency revocation, notes signed by the revoked key are ignored, so R2 takes the primary path (step 7).
- A replaced backup bucket has a new name: notes for the old one fail rule 3 and custody's step 4
  until the verifier has walked the new bucket through `published_bound` and custody is redeployed.
  The replacement manifest carries `verifier-notes/` objects.

## 10. Deployment

### 10.1 Host, network and egress

| Part | What |
| --- | --- |
| VPC | `fbx-pilot-verifier`, `10.82.0.0/16`, us-west-2; DNS support and hostnames on; public subnet `10.82.0.0/24`; internet gateway; S3 gateway endpoint (free). |
| Peering | Verifier VPC to the exchange's VPC in us-east-1 (its default VPC, `172.31.0.0/16`), with an accepter in us-east-1. |
| Routes | Verifier: the exchange's private /32 to the peering, `0.0.0.0/0` to the gateway. Exchange VPC: the verifier's private /32 to the peering. No /16 is routed. |
| Verifier egress | TCP 443 to `0.0.0.0/0` (ECR and its layer bucket, S3 in both regions, CloudWatch, STS); TCP 9445 to the exchange's private /32. Nothing else. |
| Verifier ingress | TCP 22 from the operator's /32. |
| Exchange ingress | TCP 9445 from the verifier's private /32 (cross-region peering cannot reference groups). |
| Listener | The verifier listener on port 9445 of the exchange's private address, by `deploy/aws/compose.pilot-verifier.yaml`, mutual TLS with `verifier_ca`, 1n's two calls only. Traffic to the Elastic IP on 9445 reaches the same address and is refused by the group. |
| Server name | The certificate carries the private address as an IP SAN, or the verifier pins the server key (S5 tests one). |
| Host | `t4g.small`, Ubuntu, 20 GB encrypted, IMDSv2, Elastic IP; all with `count` on `verifier_host`. |

443 to everywhere is used because ECR, CloudWatch and STS have no stable prefix list and interface
endpoints cost hourly; it adds no charge. chrony uses the link-local Time Sync endpoint and DNS the
VPC resolver; we understand security groups do not filter either, **to confirm in S6**; if they do,
egress adds UDP 123 to the endpoint. When 1p slice 9d moves the exchange to `10.81.0.0/16`, the
peering, routes and rule move with it.

### 10.2 IAM and bucket policy

| Role, statement | Effect | Actions | Resource |
| --- | --- | --- | --- |
| verifier `ReadBackup` | Allow | `s3:GetObject`, `s3:GetObjectVersion`, `s3:GetObjectRetention`, `s3:GetObjectLegalHold` | backup objects |
| verifier `ListBackup` | Allow | `s3:ListBucket`, `s3:ListBucketVersions`, bucket configuration reads | backup bucket |
| verifier `AuditPrimary` | Allow | `s3:ListBucket`, `s3:ListBucketVersions`, `s3:GetObjectRetention`, `s3:GetObjectLegalHold` | primary; no `s3:GetObject` |
| verifier `Metrics` | Allow | `cloudwatch:PutMetricData`, namespace `FBX/Verifier` | `*` |
| verifier `NeverSecrets` | Deny | `ssm:*`, `secretsmanager:*`, `kms:Decrypt` | `*` |
| verifier `NeverDatabaseBackup` | Deny | `s3:*` | the database-backup bucket (`recovery.tf:32`) |
| verifier `NeverWrite` | Deny | `s3:Put*`, `s3:Delete*`, `s3:BypassGovernanceRetention`, `s3:Replicate*` | `*` |
| writer `ReadBackupForRecovery` | Allow | `s3:GetObject`, `s3:GetObjectVersion`, `s3:GetObjectRetention` | backup objects (R2) |
| writer `HeldMetrics` | Allow | `cloudwatch:PutMetricData`, namespace `FBX/VerifierHeld` | `*` |

Both records buckets gain three **separate** Deny statements on `s3:PutObject` (each is an alternative):
an SSE-C header present (`Null` false on `s3:x-amz-server-side-encryption-customer-algorithm`); an
encryption header present and not `AES256` (`Null` false and `StringNotEquals` on
`s3:x-amz-server-side-encryption`); a storage-class header present and not `STANDARD` (`Null` false
and `StringNotEquals` on `s3:x-amz-storage-class`). They do **not** refuse multipart uploads (which
`s3:PutObject` also authorizes); rule 8 refuses a multipart segment instead. The exchange's real put
carries none of these headers (`store.rs:600-607`) and stays allowed; replication uses
`s3:ReplicateObject` and is unaffected. S5 tests both. IAM Access Analyzer validates all policies
before apply.

### 10.3 Alarms

In us-east-1, missing data breaching, `count` on `verifier_host`, to `fbx-pilot-alerts`:

| Alarm | Metric, period | Fires |
| --- | --- | --- |
| heartbeat | `Heartbeat` Sum, 60 s | below 1 for 2 periods |
| integrity | `IntegrityBreach` Max, 60 s | ≥ 1 for 1 period |
| lag | `OldestUnverifiedAgeSeconds` Max, 60 s | above 120 for 1 period |
| audit | `AuditIncomplete` Max, 3,600 s | 1 for 2 periods |
| primary finding | `PrimaryFinding` Max, 3,600 s | ≥ 1 for 1 period |
| held-note age | `FBX/VerifierHeld HeldNoteAgeSeconds` Max, 60 s | above 60 for 2 periods |
| two keys (exchange), two keys (custody) | `PinnedNoteKeys` Min, 1 day | 2 for 7 periods |

**What the lag page can promise.** The metric is a sample put once a minute; a 60-second alarm
evaluates after its period closes, plus CloudWatch's ingestion delay, plus delivery. So the page comes
at roughly 120 + 60 (sampling) + 60 (period) + delay seconds of age: it **may follow** the 5-minute
point. The gate closing is the fail-safe; the page is for speed. A high-resolution metric and 10-second
alarm would cut about 100 seconds for about $3 a month (high-resolution alarm $0.30 instead of $0.10,
and six times the metric calls); not adopted. S6 measures the real delay and the replication tail.

The `FBX/VerifierHeld` metrics come from an exchange-host timer (held-note age, 86,400 on a 503; the
number of keys in `FBX_VERIFIER_NOTE_KEYS`, which R2 uses too). Custody (C1) puts its own
`PinnedNoteKeys`. S5 confirms CloudWatch accepts seven one-day periods, else the runbook's weekly check
replaces those alarms. The replication alarms stay.

### 10.4 Keys

**Making.** `fbx-operator note-key <deployment>-<n>` (S1) on the offline device prints the vkey and
writes the private file; Ansible copies it once with `no_log` to `/opt/fbx/state/verifier/note.key`
(0600). Never in git, state or variables.

**Rotating:**
1. Make key `-2`; pin it as slot B on the exchange, custody and R2; deploy.
2. Switch the verifier's key file. The exchange archives a slot-B note at once (section 9.1).
3. Once a slot-B note is accepted, holder and custody refuse slot A (`note_retired_key`); after a
   restart this re-arms on the first slot-B note.
4. Check the slot-B note in both buckets: retention `COMPLIANCE` on the primary key, and the same key
   with the same ETag in the backup.
5. Remove slot A everywhere. The two-keys alarms page if this waits 7 days.

**Emergency revocation:** remove the key's pin at once everywhere (gates close); R2 ignores its notes
(section 9.3); build a new verifier host with a new key, which walks from launch (section 7.1).

## 11. Threat model

**The verifier is a trusted signer:** a signature proves who signed, not that the signer read the
bucket. "Before" is 1n and 1o as written.

| Who | Before | After |
| --- | --- | --- |
| **Compromised exchange host** | Any fresh position; custody acts on records the backup lacks; a different record at a sequence; a forged R2 checkpoint. | Nothing fresh. It can withhold notes (safe), replay an older note (stale at use, or a shorter prefix), or archive an older note (R2 skips less). A fake line fails custody's proof. It still defeats its own address gate. |
| **Compromised verifier host alone** | Any position whose record the exchange has. | A prefix the backup does not fully hold, with any past time; rule 8 stops only a missing or different last segment. An honest exchange refuses notes whose head or custody lines disagree with its journal, so custody acts only on journaled records. R2 can skip a backup prefix that is not intact; money still waits for the genesis audit. |
| **Both hosts** | Everything. | **Custody can act on a made-up record:** the verifier signs a line, and the exchange serves a matching made-up one. Custody's other checks remain (lease, its own terms, the owner inventory, the hardware wallet under Variant M). |
| **Lying storage provider** | That a copy is present. | It can hide or delay objects (the note stays behind) or claim a lock or copy it does not keep; only restore drills test that. |
| **AWS administrator** (shared account) | Everything. | Still everything, except shortening a compliance lock or deleting a locked version. Accepted for the pilot. |

**Limits.** No note covers administrator changes to policies, roles or replication. Legal holds stay
mutable (the operator role sets them) and the audit reads each key's locks once. ETag equality is an
MD5 match; the writer role creates objects, so it could create a colliding pair, which matters only
when both hosts are compromised. R2 may use an older valid note; that only shortens what it skips. A change to an old key (a second
version, delete marker, size or ETag) can go unseen for up to 7 days, until the weekly sweep, while
each note re-asserts the prefix: "verified at the time it carries" holds for the keys read in that
pass, and older keys were verified once.

**Production items:** a second, independent witness whose signature custody and R2 also require; a
verifier account apart from the exchange's. Plan 1zze (branch `q/27`) puts production in its own
account with the exchange and verifier together; a separate verifier account is a further item.

## 12. Failure modes

Trading is never gated. "Prefix": records up to the note's sequence pass. Custody's gates share a rule.

| Event | Verifier | Address gate and custody gates | Alarm |
| --- | --- | --- | --- |
| Verifier down | No notes. | Closed 5 minutes after the last `verified_at`. | Heartbeat, held-note age |
| Bucket lag, steady or growing | Signs the prefix. | Prefix. | Lag past 120 s |
| A copy failed | Signs the prefix. | Prefix; later records wait for Batch Replication. | Replication, lag |
| Backup mismatch, version, marker or weak lock | Signs nothing until cleared. | Closed at 5 minutes. | Integrity |
| Primary outage, exchange running | Unaffected; audit incomplete. | Prefix (rule 8 reads only the backup). | Audit |
| Primary finding | Signing continues. | Unaffected. | Primary finding |
| Over 512 gated records in a pass, or a custody backlog | Unaffected. | Older records proven by chain. | `custody_record_unproven` after 30 passes |
| Exchange unreachable from the verifier | No new note. | Closed at 5 minutes. | Heartbeat, held-note age |
| Exchange restarts | Next note taken within 10 s. | Closed until then. | None |
| Recovery | Resumes or walks from launch. | Closed until a new-generation note. | Heartbeat |
| Verifier clock fault or behind its floor | Signs nothing. | Closed at 5 minutes. | Heartbeat; integrity past 5 minutes |
| Exchange or custody clock fault | — | Closed at that consumer. | Held-note age, or custody's page |

## 13. Format gate (spec 001a)

No journal record, replay acceptance rule or snapshot encoding changes. The note is not a record: it
lives in the exchange's memory, a route and `verifier-notes/` objects, which replay never reads. The
checkpoint file is the verifier's own. R2 is a check before reopening, not replay. The records route,
rule 8 and the definitions' new `time` read stored rows and write nothing.
`git diff 1e088cd3 -- crates/fbx-journal check/journal_lines.py check/snapshot_encoding_*.py` must stay
empty through every slice.

## 14. Cost

USD a month, at 1zp's measured pilot rate of **7,250 segments an hour** (`001zp:551`; 5.22 million a
month, 12 times 1n's planning figure), with 1n's request prices (fetched 2026-11-16). Estimates to
recheck at apply; not a quote. Retained objects per bucket: about 2.6 million (first-month average),
63.5 million (one year), 444.7 million (seven years).

| Item | Calculation | First month | One year | Seven years |
| --- | --- | ---: | ---: | ---: |
| Host | `t4g.small` $12.10, 20 GB gp3 $1.60, IPv4 $3.60 | 17.30 | 17.30 | 17.30 |
| Segment reads | GET + HEAD per segment: 10.44 million × $0.0004/1,000 | 4.18 | 4.18 | 4.18 |
| Per-pass reads | 259,200 passes × (2 LISTs, the batched page and launch, at $0.005/1,000, + 3 GET-class) | 2.90 | 2.90 | 2.90 |
| Primary lock reads | 2 per new key × 5.22 million × $0.0004/1,000 | 4.18 | 4.18 | 4.18 |
| Incremental audit | about 13,000 LISTs | 0.07 | 0.07 | 0.07 |
| Backup lock re-reads | the audit's comparison reads the backup copy's retention and hold: 2 per new key | 4.18 | 4.18 | 4.18 |
| `verifier-notes/` listing | the incremental pass lists every note key hourly (96 notes a day), requests and transfer | 0.02 | 0.48 | 3.36 |
| Archived notes stored | up to 49 KB each, both buckets, $0.023/GB-month | <0.01 | 0.08 | 0.55 |
| Weekly sweep, requests | pages × 2 buckets × 4.3 weeks × $0.005/1,000 | 0.11 | 2.73 | 19.12 |
| Weekly sweep, transfer | primary pages listed from us-west-2, about 0.45 MB a page (estimate), $0.02/GB | 0.10 | 2.46 | 17.21 |
| Rule 8 | one LIST per new sequence, 259,200 × $0.005/1,000 | 1.30 | 1.30 | 1.30 |
| Across regions | notes (worst 49 KB) and definition pages (15 KB) every 10 s, $0.02/GB | 0.33 | 0.33 | 0.33 |
| Metrics and alarms | 8 metrics × $0.30, 8 alarms × $0.10 | 3.20 | 3.20 | 3.20 |
| Metric calls | three hosts once a minute, 129,600 × $0.01/1,000 (rate to confirm) | 1.30 | 1.30 | 1.30 |
| **Total** | | **~39.16** | **~44.68** | **~79.17** |

Totals: `python3 -c 'N=7250*24*30;f=lambda o:o/1000*2*4.3*0.005/1000+o/1000*4.3*0.45/1000*0.02;n=lambda k:k/1000*2*720*0.005/1000+k/1000*720*0.45/1000*0.02+k*2*49e3/1e9*0.023;b=17.30+3*2*N*4e-7+259200*(2*5e-6+3*4e-7)+0.07+259200*5e-6+0.33+3.20+1.30;print([round(b+f(o)+n(k),2) for o,k in ((N/2,1440),(N*12.17,35040),(N*85.19,245280))])'`.

- **Batching** the version reads (one page per pass, section 7.1 step 4) keeps per-segment listing
  out; one LIST per segment would add $26.10 a month.
- **S3 Inventory** in place of the weekly sweep's listing would cost about $9.56 a month at seven years
  (444.7 million objects × 2 buckets × 4.3 × $0.0025 per million) against $36.33, and would remove the
  cross-region transfer. Listing the primary from inside us-east-1 would remove only the transfer,
  $17.21.
- **One-off, S6:** a `t3.medium` proof host for a week, $0.0416/hour × 168, with 60 GB gp3 and an IPv4
  address: about $6.99 + $1.12 + $0.84 = **~$8.95**.
- **R2** reading the backup: under $0.01 a recovery (section 9.2).

## 15. Slices

Order: S1, S2, S3, custody C1, S4, S5, S6. Failing tests first, then code; every touched test fails
without its code. "Offline" means PostgreSQL and two MinIO servers.

**S2 starts with a spike:** two MinIO servers with compliance locks and `mc replicate add`; pin whether
locks and holds replicate and how late. If not, the harness copies with retention (`copy_to_backup`,
`tests/support/mod.rs:142`) on a seeded delay.

### S1. The signed note (class A)

- **Files.** New `crates/fbx-note` (format, sign, verify, codes, time rule, chain proof; no workspace
  dependency, so custody can use it); vectors; `fbx-budget` constants; `fbx-operator note-key`;
  `check/fbx_note.py` with selftest, checking the vectors with `check/ed25519_rfc8032.py`.
- **Tests.** `the_worked_example_verifies_byte_for_byte`;
  `a_note_signed_by_go_sumdb_note_with_the_same_key_verifies`;
  `a_note_signed_by_either_pinned_key_verifies`;
  `a_flipped_body_byte_is_refused_as_a_bad_signature`;
  `a_pinned_keys_failing_signature_refuses_the_note_beside_a_good_one`;
  `a_signature_by_an_unknown_key_alone_is_refused`;
  `non_canonical_base64_or_a_control_character_is_refused`;
  `custody_lines_out_of_order_or_outside_floor_and_seq_are_refused`;
  `an_unknown_kind_is_ignored_not_refused`;
  `more_than_512_custody_lines_or_a_note_over_64_kib_is_refused`;
  `the_example_deployment_is_refused_and_another_deployments_key_cannot_be_pinned`;
  `a_note_at_the_age_limit_is_refused_when_both_errors_point_against_it`;
  `a_note_ahead_within_both_errors_is_accepted_and_beyond_them_refused`;
  `a_chain_proof_reaches_an_unlisted_record_and_fails_on_one_changed_line`.
- **Wrong builds.** Sign the blank line too; key ID without `0x0A`; skip a failing signature beside a
  good one; ignore clock error; refuse an unknown kind.

### S2. Binary, loop, prefix and audit (class A)

- **Files.** `crates/fbx-verifier/src/verifier.rs` (prefix on `Stop::Missing`; backup-only; paged
  versions; read-ahead; resume across a generation; custody list), `checkpoint.rs`, `audit.rs`
  (section 7.2's two passes; section 7.3's findings), new `src/run.rs` (loop, posting, clock floor,
  metrics), `main.rs` (`verifier`, `clear-latch`, `ack-finding`, `reset-clock-floor`); the definitions'
  `time` in `fbx-io` and `internal_protocol.rs`.
- **Approved edits:** the gap test (`tests/pass.rs:41`) expects the prefix at 10 with a time; the tests
  at `:190` and `:377` become primary findings that leave the run (renamed).
- **Tests.** `a_gap_signs_the_verified_prefix_and_then_the_head_once_filled`;
  `under_steady_load_with_replication_lag_every_pass_signs_a_note` (a segment every 250 ms for 120 s,
  replication 2–5 s behind, seeded);
  `a_missing_segment_inside_the_window_signs_only_the_prefix_although_later_reads_finished`;
  `an_integrity_failure_beyond_the_first_gap_is_acted_on_only_when_the_gap_fills`;
  `the_oldest_unverified_age_counts_from_the_record_time_and_survives_a_restart`;
  `a_stopped_primary_does_not_stop_the_note`;
  `a_backup_mismatch_version_marker_or_weak_lock_signs_nothing`;
  `a_backup_finding_from_the_audit_holds_until_clear_latch_finds_the_key_clean`;
  `a_primary_finding_on_an_active_chain_segment_cannot_be_acknowledged`;
  `a_primary_finding_on_a_snapshot_key_can_be_acknowledged_pages_and_expires`;
  `a_weekly_sweep_finding_stays_open_until_its_key_is_rechecked`;
  `the_incremental_mark_does_not_pass_a_young_key_or_one_missing_from_either_bucket`;
  `a_new_generation_prefix_gets_its_own_mark`;
  `the_clock_floor_is_saved_only_after_a_200_and_resets`;
  `one_pass_over_more_than_512_gated_records_lists_the_newest_and_sets_the_floor`;
  `after_a_recovery_the_verifier_resumes_only_when_its_last_segment_is_inherited`;
  `the_required_retention_follows_fbx_retention_days`;
  `every_minute_puts_the_five_metrics`, against a local listener speaking the protocol the pinned SDK
  sends.
- **Wrong builds.** Sign the pinned head; act on a result beyond the first gap; refresh time after a
  failed read; read the primary on the position path; save the clock floor before the 200; advance the
  mark past a young key; clear a finding without a re-list.

### S3. Consumers (class A)

- **Files.** `crates/fbx-api/src/verified_run.rs` (rules 1–8, time rule, ratchet),
  `internal_protocol.rs`, `service.rs`, `http.rs` (signature first; rule 8 on the read-only client),
  `internal.rs` (records route), `main.rs` (keys, deployment), the exchange-host timer.
- **Approved edits:** the five-field tests and helpers in `crates/fbx-api/tests/http.rs` named by
  `grep -n 'verified_run\|VerifiedRunSubmission\|backup-position' crates/fbx-api/tests/*.rs`
  (about 24 at `:6642-7551`, `:9896-10628`, `:11925`, `:19394`, `:19598`), plus `tests/verified_run.rs`
  and `tests/internal_protocol.rs`: each moves to a signed note; each asserted outcome stays.
- **Tests.** `the_holder_takes_only_a_note_signed_by_a_pinned_key`;
  `the_signature_is_checked_before_any_lookup`;
  `a_replayed_older_note_moves_neither_position_nor_time`;
  `a_note_for_another_launch_generation_or_bucket_is_refused`;
  `a_note_whose_custody_line_disagrees_is_refused`;
  `rule_8_refuses_a_segment_missing_from_the_backup_or_differing_from_its_rebuild`;
  `rule_8_finds_an_inherited_segment_and_refuses_a_failed_rebuild_with_its_own_code`;
  `rule_8_runs_again_after_a_failure_at_the_same_sequence`;
  `rule_8_does_not_touch_the_writers_session`;
  `after_a_slot_b_note_a_slot_a_note_is_refused`;
  `the_custody_listener_returns_the_note_byte_for_byte_and_the_public_route_never_does`;
  `five_minutes_after_verified_at_less_both_errors_the_address_is_hidden`;
  `the_records_route_returns_stored_lines_within_its_caps`.
- **Wrong builds.** Age at acceptance only; re-serialise the note; list the primary in rule 8; use
  `JournalDb::segment`; mark a failed sequence as checked.

### C1. Custody (fbx-custody repo, class A)

- **Files.** `crates/fbx-custody-service/src/lib.rs` (`VerifiedRunBody`, `Gate::check_all`, records
  call, chain proof), `src/pass.rs` (cursor and broadcast gates), settings (two vkeys, deployment,
  bucket, `FBX_CUSTODY_REQUIRE_NOTE`), its `PinnedNoteKeys` metric. `fbx-note` as a git dependency at
  a pinned commit, with the vectors in custody's CI, which needs a read key for this repo (owner item).
- **Tests.** `custody_advances_the_cursor_only_when_every_disposition_is_listed`;
  `custody_moves_the_cursor_over_an_empty_batch_on_a_fresh_valid_note`;
  `custody_broadcasts_only_when_its_exact_preparation_is_in_a_fresh_signed_note`;
  `custody_refuses_a_note_stale_on_its_own_clock`;
  `custody_refuses_a_line_not_listed_or_proven`;
  `custody_with_require_note_refuses_an_answer_without_a_note`;
  `after_a_600_output_deposit_custody_proves_the_oldest_dispositions_by_chain`;
  `a_batch_proof_spanning_passes_keeps_each_pending_records_hash`;
  `the_age_test_runs_after_the_records_call`.
- **Wrong builds.** Trust the five fields; age once per pass; hash a parsed record; read "mainnet"
  from the exchange.

### S4. R2 (class A)

- **Files.** `crates/fbx-io/src/restore.rs` (section 9.2), `store.rs` (notes put, skip and read;
  remove the audit-checkpoint pair), `http.rs` (archive per 9.1), `main.rs` (`restore verify` reads
  keys, `FBX_BACKUP_BUCKET` and `FBX_BACKUP_REGION`, and opens a second storage client for the
  backup; the two deadlines; cut rule), `check/recovery/rehearsal.py`, a rig verifier with a rig key,
  the 1zp runbook.
- **Approved edits:** `bounded_start.rs:1475` plants a validly signed note with a disagreeing hash and
  expects `r2_note_fork`; `:1511` plants a signed note at `key(5)`; `writer.rs:12208` plants an
  unsigned checkpoint and no note, its R2 assertions change to `from == None` and the full count, and
  its rail refusal stays.
- **Tests.** `r2_levels_the_backup_then_walks_only_the_suffix_after_a_note`;
  `r2_refuses_a_note_whose_signed_hash_differs_from_a_journal_and_backup_that_agree`;
  `a_suffix_segment_missing_from_the_backup_falls_back_to_the_primary_and_latches_nothing`;
  `a_backup_that_never_levels_takes_the_primary_path_with_its_full_bound`;
  `more_than_16_junk_keys_ahead_take_the_primary_path_and_page`;
  `r2_with_an_unreachable_or_lagging_backup_checks_the_primary_in_full`;
  `a_forged_unsigned_audit_checkpoint_no_longer_shortens_r2`;
  `a_note_by_an_unpinned_or_revoked_key_or_for_another_bucket_is_ignored`;
  `a_valid_note_ahead_refuses_and_pages`;
  `sixteen_invalid_candidates_fall_back_to_the_full_path_and_page`;
  `two_keys_at_one_sequence_both_serve`;
  `the_exchange_archives_every_15_minutes_and_at_once_on_a_key_change`;
  `over_its_bound_r2_refuses_then_a_clean_restore_audit_reopens_the_same_head`;
  `the_rehearsal_reaches_reopening_on_a_rig_verifiers_note`.
- **Wrong builds.** Use a note against the primary; skip the ahead listing; count junk as tries; take a
  note beyond the head.

### S5. Deploy (class A for IAM and policies; B otherwise)

- **Files.** `deploy/aws/terraform/pilot/main.tf` (section 10's VPC, peering, routes, groups, roles,
  policies, alarms; `verifier_proof`), `tests/records.tftest.hcl`, `ansible/verifier.yml`,
  `compose.pilot-verifier.yaml`, `pilot-phase.yml`, the timer, the runbook.
- **`verifier_proof`** (default false) builds the proof pair
  `fbx-pilot-verifier-proof-{primary,backup}-688090942172-<region>-an` (compliance lock, 1-day
  retention, replication with RTC) with policies copied from the records pair except
  `RequireSevenYearLock` and `LockInTheRetentionBand`, whose proof versions allow 0–2 days; its own
  writer and replication roles; and one proof host, `fbx-pilot-proof-exchange` (`t3.medium`,
  us-east-1, 60 GB gp3), running the exchange, the custody container and a pruned testnet4 node as
  the staging stack does (`deploy/staging/compose.staging.yaml:29-82`), with its /32 route and 9445
  rule, and outbound TCP 48333 for testnet4 peers (to confirm in S6). The pilot registry has no
  `fbx-custody` or `fbx-bitcoind` repository (`main.tf:25`), so S5 adds both. The proof exchange reads
  real chrony, not staging's `check/fixtures/trusted-chronyc` (`compose.staging.yaml:17-19`).
- **Approved edits:** `the_verifier_reads_both_buckets` (`records.tftest.hcl:226`) becomes
  `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary`; `:623` and `:645` count the
  new resources.
- **Tests.** `the_verifier_cannot_write_or_delete`;
  `the_verifier_denies_ssm_secrets_and_the_database_backup_bucket`;
  `the_verifier_vpc_routes_only_32s_and_has_dns_on`;
  `the_verifier_egress_is_443_anywhere_and_9445_to_the_exchange_alone`;
  `only_the_verifier_reaches_port_9445`;
  `the_bucket_policies_deny_sse_c_non_aes256_and_non_standard_puts_as_separate_statements`;
  `the_exchanges_plain_put_and_replication_are_still_allowed`;
  `the_writer_can_read_backup_objects_for_r2`;
  `the_alarms_follow_verifier_host_in_us_east_1`;
  `the_proof_switch_builds_its_pair_roles_and_one_host_with_custody`;
  `the_key_file_is_0600_and_never_logged`.
- **Checks.** `terraform test`, `ansible-playbook --check`, `check/pilot_rollout_selftest.py` via
  `run-ci`, IAM Access Analyzer; a separate class A review of IAM and policies.

### S6. Prove it on AWS (owner-authorised)

Never the production buckets (7-year locks). The proof pair and proof host run a certification-profile
journal on testnet4 with `FBX_RETENTION_DAYS=1`; everything is removed once the locks expire.

1. Owner approves; apply `verifier_host` and `verifier_proof`; install a `proof` key; set
   `FBX_CUSTODY_REQUIRE_NOTE=true`; let the testnet4 node sync.
2. **Connectivity from the verifier:** ECR pull; backup read through the endpoint; primary list in
   us-east-1; a metric put; chrony synchronised (`chronyc tracking`); DNS; 9445 to the proof host's
   private address answers mutual TLS; 9445 to its Elastic IP and to other addresses does not.
3. A real segment in the backup: one version, compliance lock, replicated.
4. A held note from custody's `GET verified_run`, verified by `fbx-note` on the operator's machine.
5. A candidate address, deposit disposition and preparation on testnet4. The testnet4 coins for the
   deposit are an owner input.
6. Stop the verifier: every gate refuses the candidate and still refuses 5 minutes after the last
   `verified_at`; heartbeat and held-note-age alarms fire, with their real delay recorded.
7. Start it: the next note lists the exact record, and each gate passes it.
8. One hour of load: record `OldestUnverifiedAgeSeconds` percentiles and the request count per segment.
9. R2 on the proof host: level the proof backup and walk a suffix; record the time per segment.
10. Keep commands, outputs and alarm history.

## 16. Amendments to other specs

Edited in drafts 1 to 4:

| Spec | Line | Edit |
| --- | --- | --- |
| 1n | 143-146 | Per-key checks read the backup; the audit is hourly incremental with a weekly sweep (section 7.2). |
| 1n | 164 | The idle re-read is in the backup. |
| 1n | 181 | The submission is `{note}`. |
| 1n | 188-189 | The holder applies section 8.1. |
| 1n | 205 | A copy pending past 120 seconds pages by the verifier's lag alarm; no status poll. |
| 1o | 32-34 | The holder verifies the signature and rules 5, 7 and 8; rule 8 reads the backup only. |
| 1p | 107 | Peered with the primary VPC; the default VPC until slice 9d. |
| 1zp | 561-564 | A clean `restore audit` stands for R2. |

Listed for the owning slice: 1n sections 4–6 and done-when rows 3, 11, 12 (alarms, costs, peering, cut
rule, denies, audit); 1o `GET verified_run`, `GET records`, the definitions' `time`, row 24; 1zp
section 15 closed by S4, 3.10's pinned keys, the R2 text and rehearsal, the region-loss buckets; 1p
section 5's note key and slice 9d's peering move; 1zs item 3 applied by the adapter; 1zze's separate
verifier account.

## 17. Open question

**Q7. KMS for the production key.** A spike before the production spec measures whether KMS signs
pure RFC 8032 Ed25519, the largest raw message it signs, and whether `fbx-note` verifies the result
over a real note. The reviewer understands, unverified, that the limit is 4,096 bytes, below a 49 KB
body; this plan asserts neither. Fallbacks: the 0600 file on a hardened host in the verifier's own
account, or a body capped under the limit with the custody lines in a companion object whose SHA-256
the body carries. *Recommended: run the spike before the production spec.*

## 18. Review findings and answers

Codex (C), Opus (O). Rebutted: none in any round.

### Round 1

| Finding | Answer |
| --- | --- |
| C1 Backup note lets R2 skip a primary breach | Closed in round 3 by decision 9: notes bind only the backup. |
| C2 Compromised-verifier claim | Section 11. |
| C3 Over-bound R2 | Section 9.3. |
| C4 Rotation strands R2 | Section 10.4. |
| C5 512 window | Section 6.2. |
| C6 Clock error | Section 5.6. |
| O P2-1 Cursor gate kinds | Sections 5.1, 6.3. |
| O P2-2 Window trap | Section 6.2. |
| O P2-3 Over-bound reopen, rehearsal | Section 9.3; S4. |
| O P2-4 Clock floor | Section 7.4. |
| O P3s | Carried in the sections above. |

### Round 2

| Finding | Answer |
| --- | --- |
| C P1 Egress blocked | Section 10.1; S6 step 2. |
| C P2 Prefix age misses a backlog | Section 7.5 (record-time origin). |
| C P2 Rule 8 reads the primary | Section 8.1, rule 8. |
| C P2 Rotation on an idle sequence | Sections 9.1, 10.4. |
| O P2-A `fbx-primary` at scale | Removed with `fbx-primary` (round 3). |
| O P2-B S6 cannot run | Sections 7.5, S5, S6. |
| O P3-1 to P3-14 | Adopted; those about `fbx-primary` are moot. |

### Round 3

| Finding | Answer |
| --- | --- |
| C P1 Incremental audit signs over uncompared segments | Moot: nothing signs about the primary (decision 10). The mark no longer passes a young or one-sided key (7.2). |
| C P1 A reset loses to an older note | Moot: no reset or `fbx-primary`; the archive key is `<seq>-<key ID>` (9.1). |
| C P2 Changes behind the mark; lag bound unsupported | Monitoring only; the weekly sweep sees versions; lock re-reads are a stated limit (11). The 30-minute claim is gone. |
| C P2 R2's bounded listings | Section 9.2 steps 2–3 (ahead exhaustion changed in round 4); candidate exhaustion falls back and pages. |
| C P2 Lag page timing | Sections 7.5 (origin) and 10.3 (budget: the page may follow the gate; the gate is the fail-safe). |
| C P2 `HoldDiffers` acknowledgement | Section 7.3: never on an active-chain key; backup findings clear only by a clean re-read. |
| O P2-C Sweep finding forgotten | Section 7.3: findings persist until their key re-lists clean. |
| O P2-D No custody runtime in S6 | S5 `verifier_proof` proof host with custody and testnet4; cost in section 14. |
| O P3-1 Rule 8's rebuild | Section 8.1, rule 8. |
| O P3-2 Mark gaps | Section 7.2 procedure; lock reads are monitoring, off the critical path. |
| O P3-3, P3-4 30-minute claim, key order | Moot. |
| O P3-5 Blinded ahead listing | Section 9.2 step 4. |
| O P3-6 Bucket policy | Section 10.2. |
| O P3-7 Restart during a primary outage | Removed; decision 2 restated. |
| O P3-8 Lag page | Section 10.3. |
| O P3-9 `ack-finding` | Section 7.3 (pages, recorded, expires; active chain defined). |
| O P3-10 Read-ahead stops | Section 7.1 step 5; S2 tests. |
| O P3-11 Proof retention | S5. |
| O P3-12 MD5 sentence | Section 11. |
| O P3-13 CloudWatch stand-in | S2. |
| O Cost at the measured rate | Section 14. |

### Round 4

| Finding | Answer |
| --- | --- |
| C P1 R2 does not bind to the signed hash | Section 9.2 step 5 (`r2_note_mismatch`, primary path); the walk starts from that checkpoint; S4 test. |
| C P2 One timeout for the wait and the walk | Section 9.2, "Deadlines"; S4 test for a backup that never levels. |
| C P2 Backup content mismatch has no clearing path | Section 7.3, backup row; `clear-latch` re-reads bytes, chain binding, versions and lock. |
| O P2-E A lagging replica latches a permanent breach | Section 9.2 steps 4 and 6: level by listing, never `reconcile`; a backup fault falls back and never latches (`restore.rs:167`, `archive.rs:72-77`, `:86-118`, `:612-622`); S4 test. |
| O A backup version or marker never re-lists clean | Section 7.3: bucket replacement is the remedy. |
| O P3 notes | R2's second client and region (S4); junk ahead falls back (9.2 step 2); rule 8 within `STATEMENT_BOUND` (8.1); the lag metric without definitions (7.5); paging past 1,000 keys (7.1); the weekly-sweep window (11); registry, real chrony, coins, peer egress (S5, S6); three cost items (14). |

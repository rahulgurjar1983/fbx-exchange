# Plan 1zzd: the remote verifier that gates real money

Status: plan, draft 1, 2026-12-23. Class A (journal backup, custody gates, keys, IAM). Read at
fbx-exchange `1e088cd3` (origin/main) and fbx-custody `main` (read through `gh api` on
2026-12-23); line numbers are there. Amends specs 1n, 1o, 1zp, 1p and 1zs (section 16). No product
code changes before this plan is reviewed and approved. Nothing here is applied to AWS without the
owner's word (slice S6).

**Summary for the owner.**
- **The hazard.** Real money waits on one number: how far the backup region holds the journal,
  complete, linked and locked. Today nothing produces that number. `crates/fbx-verifier` is a
  library with no binary, the Ansible play only makes a directory, and the number the exchange
  would accept is unsigned. Worse, the library gives no number at all while replication lags.
  Under steady trading that is always, so every money gate would close after 5 minutes.
- **The fix.** A verifier host in the backup region reads only the backup bucket. It signs the
  longest verified prefix, "fresh but behind", as a standard signed note. It posts the note to the
  exchange. The exchange and custody each check the signature and the age at the moment they act.
  Recovery step R2 trusts only these signed notes.
- **The work.** Six slices: the note crate, the verifier binary, the consumers, R2, the deploy,
  and a proof on AWS that the owner authorises. Custody adds one slice in its own repo.
- **The cost.** About US$25 a month in the first month for the verifier host (an estimate,
  section 14). No journal record, replay rule or snapshot encoding changes (section 13).
- **Your decisions.** Eight open questions in section 17, each with a recommended default.

## 1. Today's code

These references describe the code at `1e088cd3`, not the plan.

| Behaviour today | Code |
| --- | --- |
| A pass returns a run only when it reaches the source's head. Every other ending, a missing segment included, returns no run and no `verified_at`. | `crates/fbx-verifier/src/verifier.rs:131-159`, `:303-324`, `:364-370`, `:914-921` |
| The position path reads the primary bucket too: versions of every key and its retention and legal hold, in both buckets. | `verifier.rs:567-591` (`versions_both`), `:593-611` (`retention_both`), `:404`, `:435`, `:465`, `:485`, `:550` |
| The checkpoint file holds bucket, launch, generation, rails, snapshot and last segment; a file without rails walks again from launch. | `crates/fbx-verifier/src/checkpoint.rs:27-41`, `:117-132`; `verifier.rs:381-383` |
| The hourly audit lists both buckets and compares size and ETag; it reads no retention. | `crates/fbx-verifier/src/audit.rs:61-90`, `:290`, `:464-499` |
| The verifier reads segment definitions from the exchange through `SegmentSource`. | `crates/fbx-verifier/src/source.rs:69-79` |
| The crate has no binary; tests stand a `Source` over PostgreSQL. One test asserts no run on a gap; two assert that a primary problem stops the pass. | `crates/fbx-verifier/Cargo.toml`; `tests/pass.rs:41-78`, `:190-217`, `:377-407` |
| The holder accepts an unsigned five-field position under five rules; equal `seq` with an older `verified_at` is accepted. | `crates/fbx-api/src/verified_run.rs:29-52` |
| "Inside" checks generation, `seq` and age at use, and refuses a future `verified_at`. | `verified_run.rs:61-75`; `fbx-budget/src/lib.rs:539` (`VERIFIED_RUN_MAX_AGE` 5 minutes) |
| The verifier listener serves two calls; custody reads `GET verified_run` on its own listener. | `crates/fbx-api/src/internal.rs:162`, `:195-199`, `:1062-1093` |
| The submission is JSON `{bucket, generation, seq, hash, verified_at}`; the answer has the same five fields. | `crates/fbx-api/src/internal_protocol.rs:1727-1752`, `:2295-2320` |
| The exchange looks up the hash at `seq` and hands the position to the holder. | `crates/fbx-api/src/http.rs:280-311`; `service.rs:1872-1892` |
| The address gate and the read of the position. | `service.rs:1894-1923`, `:1954-1968`; `http.rs:4565-4583` |
| The public route returns the five fields with `no-store`. | `http.rs:2597`, `:5893-5919` |
| A mainnet start needs `FBX_BACKUP_POSITION=verifier`; the verifier listener needs three settings. | `http.rs:1799-1808`; `crates/fbx-api/src/main.rs:578-583`, `:1730-1736` |
| R2 (`restore verify`) starts its walk at the newest `audit-checkpoints/` object, which is unsigned and written by the writer role. | `crates/fbx-io/src/restore.rs:47-57`, `:95-128`; `crates/fbx-io/src/store.rs:42-52`, `:472-509`, `:511-560` |
| The running exchange's background audit and `restore audit` both publish that object. | `http.rs:2996-3010`; `restore.rs:65-75` |
| The recovery commands. | `main.rs:245`, `:1128` (`verify_recovery`) |
| Two rig tests record that a forged unsigned checkpoint shortens R2. | `crates/fbx-io/tests/bounded_start.rs:1475`; `crates/fbx-server/tests/writer.rs:12208` |
| The verifier role reads objects, retention and holds in both buckets and pulls ECR images. | `deploy/aws/terraform/pilot/main.tf:133-149`, `:459-466`, `:493-498`, `:543-547` |
| The verifier host sits in the backup region's default VPC with SSH from the operator's /32 and an Elastic IP. Both default VPCs are `172.31.0.0/16`. | `main.tf:16-20`, `:749-773`, `:781-786`, `:820-856`; `aws --profile fbx-pilot ec2 describe-vpcs --filters Name=is-default,Values=true --query 'Vpcs[].CidrBlock'` in us-east-1 and us-west-2, both `172.31.0.0/16` |
| The host is off by default; replication alarms exist. | `deploy/aws/terraform/pilot/variables.tf:88-91`; `main.tf:664-703` |
| The Ansible play makes one directory; the production phase sets `backup_position: verifier`. Nothing sets `FBX_VERIFIER_LISTEN`. | `deploy/aws/ansible/verifier.yml:1-33`; `pilot-phase.yml:93`; `rtk proxy grep -rn FBX_VERIFIER deploy` finds nothing |
| Custody trusts the exchange's age check: its gate reads only `generation` and `seq`. | fbx-custody `crates/fbx-custody-service/src/lib.rs:623-636`, `:2599-2622` |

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
(`verified_run.rs:29-52`). The verifier listener's mutual TLS is the only thing between the
exchange host and a position it makes up. Custody believes whatever the exchange answers.

## 3. Decisions

The overseer took D1 to D10 before this plan. D11 to D15 are this plan's, where the code or AWS
forced a detail; each says why.

- **D1. The position path reads the backup bucket only.** The primary bucket's metadata is read
  only by the hourly audit. Reason: a primary-region outage must not close the money gates while
  the backup is intact. The verifier still reads segment definitions from the exchange (spec 1n
  section 3). That is safe: every definition is checked against the backup's own bytes, so a lying
  source can stop the verifier but cannot move a note.
- **D2. A gap or lag publishes the verified prefix.** The note names the last record of the
  contiguous verified run, with a fresh time. Only records inside it pass a gate. A mismatch, a
  second version, a delete marker or a weak lock signs nothing. Reason: lag is normal and
  truthful; tampering is not.
- **D3. The position is a C2SP signed note with a tlog-checkpoint layout, Ed25519.** The hash is
  a chain hash (the SHA-256 of the record at that sequence, which names its predecessor), not a
  Merkle root. Tlog consistency and inclusion proofs do not apply. Reason: a published format with
  test vectors and other implementations, rather than a home-made one.
- **D4. The key is made offline and held only on the verifier host** as a 0600 file for the pilot.
  The exchange and custody each pin the verifier's public note keys, in two slots so a rotation
  overlaps. Whether AWS KMS can sign Ed25519 for a production variant is an open item to check
  (section 17, Q7); this plan does not assume it.
- **D5. Publication keeps spec 1n's push.** The verifier posts the note to the exchange's verifier
  listener. The holder adds the signature check to its rules. Both read routes return the note
  verbatim. Custody checks the signature and the age itself, on its own trusted clock. There is no
  second publication path.
- **D6. Age is checked at use.** `verified_at` is inside the signed body. Every consumer checks
  that it is at most 5 minutes old and not in the future when it acts, not when it accepts the note.
  The verifier signs nothing on a clock fault. No time bound is widened.
- **D7. Custody matches the exact record.** Each note lists the sequence, kind and hash of the
  custody-gated records (section 6). Custody hashes the record line it acts on and finds it there.
- **D8. R2 trusts only signed notes.** The unsigned `audit-checkpoints/` objects are no longer
  read or written (section 9).
- **D9. Deployment.** A host in the backup region. IAM: read the backup bucket; list and read
  lock metadata of the primary for the audit only; `cloudwatch:PutMetricData` in one namespace;
  explicit denies on SSM, Secrets Manager and the database-backup bucket. A network path to the
  verifier listener. The verifier refuses a custom storage endpoint in production. Alarms:
  heartbeat (missing data breaching), the age of the exchange's held note, integrity breach. The
  replication alarms stay.
- **D10. One AWS account for the pilot.** The exchange and the verifier share 688090942172. This
  is accepted and recorded as a risk (section 11).
- **D11. The custody list is a trailing window, not only the newest range.** *Deviation from D7's
  "newly verified range".* A range-only list is lost when custody misses a note between two polls
  or the exchange restarts, and nothing would serve it again. So each note lists the newest 512
  gated records up to its sequence, which always includes the newly verified range. A `floor` line
  says from where the list is complete.
- **D12. Custody reads the record line through one new read route.** Custody's write answers give
  only a position (`001o:256-258`), and custody must hash the record's exact line. So the custody
  listener gains `GET /internal/v1/record?seq=` for gated kinds only (section 6). The line is
  untrusted; the signed hash decides.
- **D13. The read routes keep their JSON and add `note`.** "Verbatim" means the `note` field holds
  the note's exact text. The five fields stay, so `deploy/front/site/openapi.json` and existing
  readers keep working. Custody ignores the five fields and reads only `note`.
- **D14. The pilot's network path is the exchange's public address, not peering.** *Deviation from
  1p's "peered with the primary VPC" (`001p:107`, `:121`).* Both default VPCs are `172.31.0.0/16`
  (section 1), and AWS refuses to peer overlapping ranges. Until 1p slice 9d moves the hosts into
  `10.81.0.0/16` and `10.82.0.0/16`, the verifier reaches port 9445 on the exchange's Elastic IP.
  A security group admits only the verifier's Elastic IP, and mutual TLS with `verifier_ca` does the
  rest.
- **D15. The exchange archives its held note hourly, for R2.** The verifier's role cannot write.
  The note is signed, so the writer role can carry it safely; it can only withhold one or offer an
  older one, which makes R2 walk further. The objects live under `verifier-notes/` (section 9).

## 4. Build or buy (searched 2026-12-23)

| Candidate | What it gives | Used here |
| --- | --- | --- |
| C2SP [signed-note](https://c2sp.org/signed-note) | Text, a blank line, signature lines; Ed25519 key IDs; vkey strings; rules for unknown keys. | **Adopted** as the envelope. |
| C2SP [tlog-checkpoint](https://c2sp.org/tlog-checkpoint) | Origin, size, base64 hash, extension lines. | **Layout adopted.** The hash is not an RFC 6962 root, so this is not a conforming checkpoint and no tlog tool may treat it as one. The spec calls extension lines "NOT RECOMMENDED" because log monitors cannot audit them; we have no log monitors, and Ed25519 signs them. |
| Rust crate [`signed_note`](https://docs.rs/signed_note) 0.2.0 (Cloudflare azul) | A C2SP signed-note implementation. | **S1 spikes it** against this plan's vectors and Go's `golang.org/x/mod/sumdb/note`. Adopt it if it passes and its dependencies fit the lockfile; otherwise hand-roll on `ed25519-dalek` and `sha2`, which `Cargo.lock` already holds, and record why. |
| Rekor, C2SP witnesses, Tessera | Transparency logs and cosigning. | **Deferred.** They need a Merkle log of the journal. Ours is a hash chain. A Merkle tree over records is a later production option. |
| S3 Replication Time Control and replication metrics | That copies arrive, and how late. | **Alarms only** (kept). They prove a copy, not a complete, linked, locked chain. |
| S3 Object Lock and legal hold | Immutability of each version. | **Checked by the verifier**, not a substitute: a locked bucket can still miss a segment. |
| S3 Inventory | A daily or weekly listing file. | **Later replacement** for the hourly listing (`001n:388`); not needed at pilot volume. |

## 5. The signed note

### 5.1 Grammar

A note is UTF-8 text: the body, one empty line, then signature lines. `LF` is U+000A. The body is:

```
note-body   = origin LF seq LF hash LF bucket LF verified LF floor LF *(custody LF)
origin      = "fbx/" 64(lowhex) "/" 32(lowhex)      ; launch record hash / active generation
seq         = decimal                               ; last record of the verified run
hash        = b64-32                                ; SHA-256 of the record line at seq
bucket      = "fbx-bucket " bucket-name             ; the backup bucket read
verified    = "fbx-verified-at " decimal            ; trusted UTC, microseconds since 1970
floor       = "fbx-floor " decimal                  ; every gated record in [floor, seq] is listed
custody     = "fbx-custody " decimal SP kind SP b64-32
kind        = "custody_cursor" / "attempt_authorized" / "withdrawal_prepared"
decimal     = "0" / (%x31-39 *DIGIT)                ; no leading zero; fits u64
b64-32      = 44 characters: canonical RFC 4648 base64 of 32 bytes, with "="
bucket-name = 3*63(%x61-7A / DIGIT / "." / "-")
signature   = %xE2.80.94 SP key-name SP b64-sig LF  ; em dash
```

Rules beyond the grammar:
- `seq` is at least 1; `floor` is at least 1 and at most `seq`.
- Custody lines rise strictly by sequence; each sequence lies in `[floor, seq]`. There are at
  most 512 (`VERIFIER_NOTE_CUSTODY_MAX`, a new `fbx-budget` constant).
- The whole note is at most 65,536 bytes (`VERIFIER_NOTE_MAX_BYTES`). At 512 lines of about 93
  bytes the body is about 47.6 KB (`python3 -c 'print(512*93)'`).
- A consumer reads at most 16 signature lines, the floor C2SP sets.
- The sequence is the last record's number on the active chain. It is not a Merkle tree size.

### 5.2 Key, key ID and signature input

- Key name: `fbatchex.com/verifier/<deployment>-<n>`, for example `fbatchex.com/verifier/pilot-1`.
  C2SP forbids spaces and `+` in names.
- Key ID: the first 4 bytes of SHA-256 over the name's bytes, `0x0A`, the type byte `0x01`, and
  the 32-byte Ed25519 public key.
- Public key string (vkey), as pinned by consumers: `<name>+<8 lower-case hex key ID>+<base64(0x01 ‖ public key)>`.
- **Signature input:** the body bytes exactly, from the first byte of `origin` through the `LF`
  that ends the last body line. The empty separator line is not signed. Ed25519 is RFC 8032's pure
  form. The signature line carries base64 of the 4-byte key ID and the 64-byte signature.
- The private key file follows the encoding of Go's `golang.org/x/mod/sumdb/note`
  (`PRIVATE+KEY+<name>+<hex ID>+<base64(0x01 ‖ seed)>`). S1's spike pins this against Go before
  any code relies on it.

### 5.3 Worked example

The key below is a test key whose seed is SHA-256 of the ASCII text `fbx-note worked example, never a real key`.
Every other value is made up. The signature is real; S1 checks it in as a vector. The script that
made it uses only the repo's `check/ed25519_rfc8032.py`.

vkey: `fbatchex.com/verifier/example+05d55b91+Aau7UoQbqw9mJM3dNb/S9feY7v33iq27P3683+SVdBuF`

```
fbx/7b1a23d3e35159072a5ac64b12ac4d02843be63729959da84a6a795e2427b2c5/7c2f4e9a1b3d5f60718293a4b5c6d7e8
184467
hdZg/UBNbpXPbQSqEvumFN63y/6HHPk/kiVCuIlCjJ8=
fbx-bucket fbx-pilot-records-backup-688090942172-us-west-2-an
fbx-verified-at 1798027200123456
fbx-floor 1
fbx-custody 183902 custody_cursor R8boNsfY6irJvSW1I+ly2oWC5E8ajWi4PI/zfKG38FI=
fbx-custody 184311 attempt_authorized I1+uwRjXmUkvcKA0WsI60E405QZCz5t/stQJivsb7eg=
fbx-custody 184460 withdrawal_prepared fLZehkhnZ583pX72oNmnLLn2ZRoJLRH5tf+6i0EuRs4=

— fbatchex.com/verifier/example BdVbkUuMYJ6Ad4LSss6RX6jXCcMLyFYcbQA9eQaabRSC0SmUySjHGj77y9sYURW1Z9EvKW/AIhxLWAbZ+PuuuiFrrQw=
```

It reads: on the journal launched with that hash, in that generation, the backup bucket held
every record from 1 to 184,467, linked and locked, at 2026-12-23T12:00:00.123456Z. The record at
184,467 hashes to the third line. Every cursor, authorization and preparation from record 1 to
184,467 is listed; there are three. The body's SHA-256 is
`c6a1a0d48eecbb6bebd83cebeec61961f54fe7e339b27de81b9b6318c1f6fb6e`. Production refuses this
example key in either pin slot.

### 5.4 Verification, in order

`fbx-note` does steps 1 to 5 for every consumer. Steps 6 on are each consumer's (sections 8 and 9).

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
5. The body matches section 5.1 exactly, custody lines included. Else `note_malformed`.

### 5.5 Refusal codes

| Code | Raised by | Meaning |
| --- | --- | --- |
| `note_malformed` | `fbx-note` | Size, encoding, layout or grammar. |
| `note_unknown_key` | `fbx-note` | No signature by a pinned key. |
| `note_bad_signature` | `fbx-note` | A pinned key's signature fails. |
| `note_origin` | holder, custody, R2 | Launch hash or generation is not this journal's active chain. |
| `note_bucket` | holder, custody | Not the configured backup bucket. |
| `note_record` | holder, R2 | The journal's or archive's record at `seq` has another hash. |
| `note_custody` | holder | A listed record's hash or kind disagrees with the journal. |
| `note_behind` | holder | Lower `seq`; equal `seq` with another hash; or an older `verified_at`. |
| `note_future` | holder, custody | `verified_at` is after the consumer's trusted time. |
| `note_clock` | holder, custody | The consumer has no trusted time. |
| `note_stale` | every gate, at use | Older than 5 minutes. A gate refuses; nothing is stored. |

The exchange answers a refused submission 409 `{"code":"refused","reason":"<code>"}`, the shape
`internal_protocol.rs:2356` already gives a `Refused` reason.

## 6. The custody list and what custody checks

**Which records.** A *gated* record is a custody record of kind `custody_cursor`,
`attempt_authorized` or `withdrawal_prepared`. Those are the records the three custody gates wait
on: cursor advance, signing authorization and first broadcast (`001m:413-416`; `001zs:96-98`).
Sweeps and gas top-ups use the same two attempt records (plan 1zr). The fourth gate, address
disclosure, is the exchange's own and needs only the sequence.

**What the verifier keeps.** For each verified record of a gated kind it keeps (sequence, kind,
SHA-256 of the record line). It keeps the newest 512. When it drops one, `floor` becomes the
dropped sequence plus one; until then `floor` is 1. The list and `floor` are stored in the
checkpoint file (section 7.3), so a restart keeps them.

**The record route.** The custody listener gains `GET /internal/v1/record?seq=<n>`. It answers
200 `{"generation", "seq", "line"}` with the canonical line (`Record::to_line`,
`fbx-journal/src/record.rs:891-896`) of the active chain's record at `n`, when its kind is gated.
Otherwise it answers 404 `record`. It is a read: no lease, no record written. The line is not
trusted; custody trusts only the signed hash.

**What custody checks, at the moment it acts** (custody-repo slice C1). For a gated act on the
record at sequence `s` that custody learned from a write's answer:

1. Read `GET /internal/v1/verified_run`; take its `note` field. No note: wait.
2. Steps 1 to 5 of section 5.4 against custody's own two pinned keys.
3. `origin` names the launch hash custody pinned from `GET journal` (`001o:287`, `:696`) and the
   generation custody has noted. A new generation follows today's `NewGeneration` path.
4. `fbx-bucket` equals custody's configured backup bucket.
5. Custody's own trusted clock reads `now`. `verified_at ≤ now` and `now − verified_at ≤ 5 minutes`.
   No trusted time: wait.
6. `floor ≤ s ≤ seq`, and a custody line has sequence `s`.
7. Read `GET /internal/v1/record?seq=s`. The SHA-256 of `line`'s UTF-8 bytes equals the listed
   hash; the line's `seq` is `s` and its `kind` is the listed kind.
8. The line's body says exactly what custody is about to do: for an authorization, the withdrawal
   id, attempt, kind, destination, amount, inputs or nonce, and fence; for a preparation, the
   transaction bytes and txid; for a cursor, the rail, feed and position.

If any step fails, custody does not act and checks again on its next pass. If `s < floor`, custody
pages `custody_record_below_floor`; the act waits for the owner. The whole check runs again
immediately before each act; one check serves one act, as today (`lib.rs:2579-2580`).
`verified_at` is the start of the pass that signed it, so a long walk only makes the note older.

## 7. The verifier

### 7.1 One pass

A pass runs every `VERIFIER_EVERY` (10 s, `fbx-budget/src/lib.rs:332-333`).

1. Read the trusted clock. A fault, or a time earlier than the last note this verifier signed,
   ends the pass: sign nothing.
2. Walk the source's active chain from the checkpoint as today, checking each backup segment's
   bytes, records, hashes, continuity, single version, compliance retention and legal hold
   **in the backup bucket only**. The primary bucket is not read.
3. The walk ends one of four ways:

| Ending | Note |
| --- | --- |
| Reached the pinned head | Sign the head. |
| `Stop::Missing`: the next segment is not in the backup yet | Sign the last verified record: the prefix. |
| `Stop::Mismatch`, `Stop::Versions`, `Stop::Retention` | Sign nothing. Report an integrity breach. |
| `Stop::HeadBehind`, `Stop::HeadChanged`, any `Failure` | Sign nothing. |

4. A prefix needs a verified record. Before the launch segment verifies, there is no note (spec
   1n section 2, unchanged). When nothing lies beyond the checkpoint, the pass re-reads the last
   verified object and its versions in the backup before it signs a fresh time, as today, but in one
   bucket.
5. Build the body (section 5.1) with `verified_at` from step 1, sign it, and post it as
   `{"note": "<text>"}` to `POST /internal/v1/verified_run` over the verifier listener. A refusal
   or a timeout is logged and counted; the next pass signs again.

`Verifier::pass` changes so that `Stop::Missing` returns `run: Some(prefix)` and `verified_at:
Some(now)`, with `Verdict::Stopped(Stop::Missing(key))` kept as the reason. Every other stop and
failure keeps `Pass::nobody`.

### 7.2 The hourly audit

The audit still lists both buckets (`audit.rs:61`). It gains one check that the position path
loses: for each primary key it has not checked before, it calls `GetObjectRetention` and
`GetObjectLegalHold`, and finds `PrimaryRetention` when the lock is not compliance mode or ends too
early, and `HoldDiffers` when the primary's hold differs from the backup's. These are findings
that page; they do not stop the note. A primary second version or delete marker is likewise a
finding, not a stopped note (D1).

### 7.3 The checkpoint file

The file (`checkpoint.rs:117-132`) gains `custody` (up to 512 entries of sequence, kind and
hash), `floor`, and `last_verified_at`, the time of the last note signed, so a restart still
refuses a clock that went back (section 7.1, step 1). The file is written before the note is
posted. A file without them is treated like a file without `rails` today: the verifier
walks again from launch (`verifier.rs:381-383`), which rebuilds the list. The file is the
verifier's own; it is not a journal record.

### 7.4 The binary and its settings

The verifier is a subcommand, `fbx-exchange verifier`, dispatched beside `restore`
(`main.rs:245`). Reasons: the verifier role already pulls the pilot's ECR images
(`main.tf:543-547`); the subcommand reuses the exchange's chrony-fed `SystemClock`
(`crates/fbx-api/src/clock.rs:190-344`) and its mutual-TLS client code. Settings:

| Setting | Meaning |
| --- | --- |
| `FBX_ENVIRONMENT` | `production` refuses `FBX_S3_PATH_STYLE`, `AWS_ENDPOINT_URL` and `AWS_ENDPOINT_URL_S3`, as the exchange does (`001n:120-124`). |
| `FBX_BACKUP_BUCKET`, `FBX_BACKUP_REGION` | The bucket the note is about. |
| `FBX_PRIMARY_BUCKET`, `FBX_PRIMARY_REGION` | Read by the hourly audit only. |
| `FBX_VERIFIER_EXCHANGE_URL` | `https://<exchange address>:9445`. |
| `FBX_VERIFIER_SERVER_CA`, `FBX_VERIFIER_CLIENT_CERT`, `FBX_VERIFIER_CLIENT_KEY` | Mutual TLS, from 1p's verifier leaf (`001p:154`). |
| `FBX_VERIFIER_NOTE_KEY` | The note key file, 0600, owned by the service user. |
| `FBX_VERIFIER_STATE` | The checkpoint directory, `/opt/fbx/state/verifier` (0700). |

A missing or extra setting stops the start and names it.

### 7.5 Metrics

Once a minute the verifier puts, in namespace `FBX/Verifier`: `Heartbeat` (notes the exchange
accepted that minute), `IntegrityBreach` (1 if any pass that minute ended in an integrity stop or
an audit finding, else 0), and `PrefixLag` (pinned head minus signed sequence, the latest value).
It puts all three every minute, zero included, so missing data means the verifier is gone.

## 8. The consumers

### 8.1 The exchange's holder

`VerifiedRun` (`verified_run.rs`) holds the note's text and its parsed fields. It takes a note
only when all of these hold, and otherwise refuses it and keeps what it held:

1. Steps 1 to 5 of section 5.4 pass under `FBX_VERIFIER_NOTE_KEYS`.
2. `origin`'s launch hash is the journal's launch record hash, and its generation is the active one.
3. `fbx-bucket` is `FBX_BACKUP_BUCKET`.
4. The journal's record at `seq` on the active chain has exactly `hash`.
5. Not behind: on the same generation `seq` is at or above the held `seq`; an equal `seq` has the
   same `hash`; and `verified_at` is at or after the held `verified_at`. The last part is new: a
   replayed older note can no longer age the held position.
6. The exchange has a trusted time and `verified_at` is not after it.
7. Each custody line whose sequence is above the held `seq` (every line, when none is held) names
   a journal record of that kind with that hash.

Rules 2 to 6 hold spec 1o's five. The launch-hash check in rule 2 and the time part of rule 5 are
new. A generation change drops the held note, as today.
"Inside" is unchanged and still checked at use (`verified_run.rs:61-75`).

`FBX_VERIFIER_NOTE_KEYS` holds one or two vkeys, separated by a space. A mainnet start with
`FBX_BACKUP_POSITION=verifier` and no key stops and names the setting, beside
`check_backup_position` (`http.rs:1799-1808`). The example key of section 5.3 is refused.

### 8.2 The routes

| Route | Change |
| --- | --- |
| `POST /internal/v1/verified_run` (verifier listener) | Body `{"note": "<text>"}` only. The five fields go; the note carries them. No client exists yet. |
| `GET /internal/v1/verified_run` (custody listener) | Adds `note`, the held text byte for byte. 503 `backup` unchanged. |
| `GET /v1/backup-position` (public) | Adds `note`. `Cache-Control: no-store` unchanged. |
| `GET /internal/v1/record?seq=` (custody listener) | New, section 6. |

With `FBX_BACKUP_POSITION=primary` (certification) there is no note; both reads answer
`"note": null`. Custody on a mainnet journal refuses an answer without a note.

### 8.3 Custody (fbx-custody repo, slice C1)

The custody service pins two vkeys, verifies each note and checks age on its own chrony clock, at
each act (section 6). `VerifiedRunBody` (`lib.rs:633-636`) reads `note`. `Gate::check_all`
(`lib.rs:2599-2622`) applies section 6's steps. It adds the record route call to the exchange
client. The note format comes from the shared crate (`crates/fbx-note`, section 15 S1); how custody
pins it is open question Q3.

## 9. Recovery step R2

**Today.** R2 (`restore verify`) skips the prefix up to the newest `audit-checkpoints/<gen>/`
object and walks only the rest (`restore.rs:47-57`, `:95-128`). That object is unsigned; the writer
role writes it (`store.rs:472-509`); a forged newer one makes R2 check nothing (`001zp:804-825`).

**The change.**
1. The exchange keeps, beside the held note, the time it last archived one. At most once an hour
   (`VERIFIER_NOTE_ARCHIVE_EVERY`, 1 hour, a new `fbx-budget` constant), it puts the held note
   under `verifier-notes/<generation as 32 hex>/<20-digit u64::MAX − seq>`, create-only, with the
   segments' compliance retention. A smaller key sorts first, so the newest note is listed first.
2. R2 lists that prefix for the head's generation and takes the first object that passes steps 1
   to 5 under the pinned keys, names this journal's launch and the head's generation, and has a
   `seq` at or below the archived head. Its `seq` and `hash` must match the archived segment that
   ends at `seq`, read and checked as `checkpoint` does today (`restore.rs:113-127`). R2 then walks
   from there.
3. With no valid note, R2 walks from genesis, still within its bound (`main.rs:1128`, 350,000
   records, 20 minutes). Over the bound, R2 refuses and the operator runs the full audit, as today.
4. The exchange stops writing `audit-checkpoints/`: the background audit (`http.rs:2996-3010`)
   and `restore audit` (`restore.rs:74`) no longer publish. R2 stops reading them.
   `audit_checkpoint` and `publish_audit_checkpoint` are removed.
5. `restore verify` reads `FBX_VERIFIER_NOTE_KEYS` as the exchange does.

**Migration.** Existing `audit-checkpoints/` objects are locked and cannot be deleted. They stay
and are ignored. The real-money journal starts empty (`001zp:280-283`), so it never holds one.
Certification and rig journals hold them; their R2 walks from genesis until a signed note exists.
So the rig rehearsal runs the verifier with a rig key against its MinIO pair (Q2). The genesis
audit before any rail resumes (1zp section 13) is unchanged.

**Format gate check.** `generations()` keeps only 32-hex top-level prefixes (`store.rs:191-224`),
and readers list a generation's own prefix (`store.rs:137`, `:165`), so a `verifier-notes/`
object is never taken for a segment, as `audit-checkpoints/` and `snapshots/` are not today.

## 10. Deployment

**Host.** 1n's verifier host, built when `verifier_host` is true: `t4g.small`, Ubuntu, 20 GB
encrypted root, IMDSv2, Elastic IP, in us-west-2 (`main.tf:820-856`). Start order: chrony, then
`fbx-verifier.service`, which runs the `fbx-exchange` image by digest with `verifier`.

**IAM** (`fbx-pilot-verifier`, replacing `main.tf:133-149`):

| Statement | Effect | Actions | Resource |
| --- | --- | --- | --- |
| `ReadBackup` | Allow | `s3:GetObject`, `s3:GetObjectVersion`, `s3:GetObjectRetention`, `s3:GetObjectLegalHold` | backup objects |
| `ListBackup` | Allow | `s3:ListBucket`, `s3:ListBucketVersions`, `s3:GetBucketLocation`, `s3:GetBucketVersioning`, `s3:GetBucketObjectLockConfiguration` | backup bucket |
| `AuditPrimary` | Allow | `s3:ListBucket`, `s3:ListBucketVersions`, `s3:GetObjectRetention`, `s3:GetObjectLegalHold`, `s3:GetReplicationConfiguration` | primary bucket and objects; no `s3:GetObject` |
| `Metrics` | Allow | `cloudwatch:PutMetricData` with `cloudwatch:namespace` = `FBX/Verifier` | `*` |
| `NeverSecrets` | Deny | `ssm:*`, `secretsmanager:*`, `kms:Decrypt` | `*` |
| `NeverDatabaseBackup` | Deny | `s3:*` | the database-backup bucket and its objects (`recovery.tf:32`) |
| `NeverWrite` | Deny | `s3:Put*`, `s3:Delete*`, `s3:BypassGovernanceRetention`, `s3:Replicate*` | `*` |

The role keeps `AmazonEC2ContainerRegistryReadOnly`. The records buckets use SSE-S3
(`main.tf:435`, `:445`), so reads need no KMS and the `kms:Decrypt` deny costs nothing. The host is administered by SSH from the
operator's /32, as 1n's module builds it. If 1p slice 9d moves it to Session Manager, the
`ssm:*` deny must narrow to parameter reads and `ssm:SendCommand`. IAM Access Analyzer validates
the policy before apply (`001n:290`).

**Network** (D14). A security group rule on the exchange host admits TCP 9445 from the verifier's
Elastic IP /32 only. A new overlay `deploy/aws/compose.pilot-verifier.yaml` publishes 9445 on the
exchange's private address, as the custody overlay does for 9443, and sets `FBX_VERIFIER_LISTEN`,
`FBX_VERIFIER_CA`, `FBX_VERIFIER_LEAF_KEYS` and `FBX_VERIFIER_NOTE_KEYS`.

**The key.** The owner makes it on the offline device with `fbx-operator note-key <name>` (new in
S1). It prints the vkey and writes the private file. Ansible copies the file once from an
operator-local path to `/opt/fbx/state/verifier/note.key` (0600, `fbx`). It is never in git, Terraform
state or Ansible variables (`001p` section 5). **Rotation:** make key `-2`; add its vkey as the
second slot on the exchange and custody; deploy; switch the verifier's file; then remove the old
vkey. **Compromise:** remove that vkey from both pins and redeploy. The gates close until a new key
is pinned; nothing else is needed.

**Alarms** (all `treat_missing_data = breaching`, to `fbx-pilot-alerts`):

| Alarm | Metric | Fires |
| --- | --- | --- |
| `fbx-pilot-verifier-heartbeat` | `FBX/Verifier Heartbeat`, Sum, 60 s | below 1 for 2 periods: about 3 minutes before the gates close |
| `fbx-pilot-verifier-integrity` | `FBX/Verifier IntegrityBreach`, Maximum, 60 s | 1 or more for 1 period |
| `fbx-pilot-verifier-held-note-age` | `FBX/VerifierHeld HeldNoteAgeSeconds`, Maximum, 60 s | above 60 for 2 periods |

The held-note age comes from a timer on the exchange host, like the database-backup freshness
timer (`001zp` section 3.2). It reads `GET /v1/backup-position` on loopback and puts `now −
verified_at`, or 86,400 on a 503. The writer role gains `cloudwatch:PutMetricData` limited to
`FBX/VerifierHeld`. The two namespaces differ so neither host can write the other's metric. The
replication alarms stay (`main.tf:664-703`).

## 11. Threat model

"Before" is specs 1n and 1o as written: an unsigned five-field position and unsigned R2
checkpoints. "After" is this plan.

| Who | Before: can make the system believe | After: can make the system believe |
| --- | --- | --- |
| **Compromised exchange host** (writer role, journal, its own TLS keys) | Any fresh position, by setting its in-memory holder; custody then signs and broadcasts records the backup lacks. A different record at a sequence custody acts on. A forged `audit-checkpoints/` object, so R2 skips the prefix. | Nothing fresh: it holds no note key. It can withhold notes (gates close: safe) or replay an older valid one (stale at use, or a shorter prefix). A fake record line fails custody's hash check. R2 skips only a prefix a signed note covers. It can still defeat its own address gate and anything not gated, as any compromise of the exchange can. |
| **Compromised verifier host** (note key, read-only S3, verifier TLS leaf) | Any position whose record the exchange has: opens the gates for records not yet in the backup. | The same, now with a signature: it can sign a note for any real record with any past time. It cannot make custody act on a record the exchange did not journal, because the holder checks the head and the custody lines against the journal (rules 4 and 7). It can make R2 skip a prefix; the genesis audit before money (1zp section 13) still walks it. Defence: one key on one host, rotation slots, the integrity and heartbeat alarms, and the drills. |
| **Lying storage provider** | That a missing or changed copy is present. | It can hide or delay objects: the note stays behind (safe). Wrong bytes fail the hash walk: no note. It can claim a lock or copy it does not keep. The verifier cannot see that. Only restore drills from the backup (`001n` section 4) test it. Residual. |
| **AWS account administrator** (shared account, D10) | Everything. | Still everything. They can snapshot the verifier's volume and read the key; change the verifier role, the alarms and the exchange's pins; stop either host; turn off CloudTrail. Compliance mode stops them shortening a lock or deleting a locked version, even as root. Accepted for the pilot; production separates the verifier's account (Q7). |

## 12. Failure modes

"Closed" means the gate refuses; "prefix" means records up to the note's sequence pass and later
ones wait. Custody's three gates (cursor advance, signing authorization, first broadcast) follow
one rule, so they share a column; trading is never gated.

| Event | Verifier | Exchange address gate | Custody cursor, signing, first broadcast | Alarm |
| --- | --- | --- | --- | --- |
| Verifier down | No notes. | Held note ages; closed 5 minutes after its `verified_at`. | Same, on custody's clock. | Heartbeat, held-note age |
| Bucket lag (replication pending) | Signs the prefix each pass. | Prefix. | Prefix, by exact record. | None if under the RTC alarm; `PrefixLag` rises |
| Gap (a copy failed) | Signs the prefix, still fresh. | Prefix; later records wait until Batch Replication repairs it. | Same. | Replication failure |
| Mismatch, second version, delete marker or weak lock in the backup | Signs nothing; reports the breach. | Closed at 5 minutes, inside the old prefix too. | Same. | Integrity, then heartbeat |
| Primary bucket outage | Unaffected (D1). The audit fails and pages. | Prefix. | Prefix. | Audit finding |
| Exchange unreachable from the verifier | No definitions, so no new note; posts fail. | If the exchange is up, its held note ages and it closes at 5 minutes. | Same. | Heartbeat, held-note age |
| Exchange restarts | Next pass's note is taken (10 s). | Closed until then: the holder starts empty. | Same. | None |
| Recovery (new generation) | Walks again from launch. | Closed until a note of the new generation. | Same; custody re-learns positions. | Heartbeat during the walk |
| Clock fault on the verifier | Signs nothing. | Closed at 5 minutes. | Same. | Heartbeat |
| Clock fault on the exchange | Notes refused (`note_clock`). | Closed: no trusted time. | `GET verified_run` answers 503. | Held-note age |
| Clock fault on custody | Unaffected. | Unaffected. | Closed: custody has no trusted time. | Custody's own clock page |

## 13. Format gate (spec 001a)

This plan changes **no journal record, no replay acceptance rule and no snapshot encoding.**

- The note is not a record. It is held in the exchange's memory, served by routes, and stored as
  an object under `verifier-notes/`. Replay and snapshot restore never read it; recovery's segment
  reads skip non-generation prefixes (section 9).
- The verifier's checkpoint file is the verifier's own file (`001n:153-156`); it gains fields.
- R2's starting point changes. R2 is a check before reopening, not replay; a valid journal walks
  the same with or without a note, only further.
- The record route reads existing canonical lines; it writes nothing.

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
| Primary lock reads | Two GET-class per new primary object, $0.004/10,000 × 865,440 | $0.35 |
| Custom metrics and alarms | Four metrics × $0.30; three alarms × $0.10 | $1.50 |
| Metric calls | Two hosts, once a minute: 86,400 × $0.01/1,000 (rate to confirm) | $0.86 |
| Notes across regions | Worst case 48 KB × 8,640 a day × 30 at $0.02/GB | $0.25 |
| **Total** | `python3 -c 'print(round(12.10+5.20+0.69+2.16+1.56+0.35+1.50+0.86+0.25,2))'` | **~$24.67** |

1n's verifier rows came to $23.88. The change is +$0.79: one bucket's version checks fewer, and the
metrics and alarms added. The hourly listing still grows to about $261.72 a month by year seven
(`001n:268`); S3 Inventory is the remedy then.

## 15. Slices

Dependency order: S1, S2, S3 (and custody C1), S4, S5, S6. Each slice commits failing tests first,
then code; every test it touches must fail without its code. "Offline" means PostgreSQL and two
MinIO servers on the box or CI, standing in for the two regions.

**S2's first step is a spike:** two MinIO servers, versioned, Object Lock in compliance mode, with
`mc replicate add` between them. Pin whether MinIO replicates the lock and the hold, and how late.
If it cannot, the harness copies each object with its retention (`tests/support/mod.rs:142`,
`copy_to_backup`) on a seeded delay, and the plan states that replication timing is simulated.

### S1. The signed note (class A)

- **Files.** New `crates/fbx-note` (format, sign, verify, refusal codes; depends on nothing in the
  workspace, so custody can use it); vectors under `crates/fbx-note/tests/vectors/`; `fbx-budget`
  constants `VERIFIER_NOTE_CUSTODY_MAX` and `VERIFIER_NOTE_MAX_BYTES`; `fbx-operator note-key`;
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
  `more_than_512_custody_lines_or_a_note_over_64_kib_is_refused`;
  `the_example_key_is_refused_in_production`.
- **Wrong builds to plant.** Sign the body plus the empty line; key ID without `0x0A`; accept the
  first good signature and skip a failing one; accept non-canonical base64; accept custody lines
  out of order.
- **Offline:** all.

### S2. The binary, the loop and the prefix fix (class A)

- **Files.** `crates/fbx-verifier/src/verifier.rs` (prefix on `Stop::Missing`; backup-only
  position path; the custody window), `checkpoint.rs` (`custody`, `floor`), `audit.rs` (primary
  lock findings), a new `src/run.rs` (loop, signing, posting, metrics), `crates/fbx-api/src/main.rs`
  (`verifier` subcommand), the crate README.
- **Approved test edits** (the expectation this plan changes, nothing else in each test):
  `a_gap_stops_at_the_first_missing_segment_then_advances_when_it_is_filled` (`tests/pass.rs:41`)
  now expects the prefix run at 10 with a `verified_at`;
  `a_changed_primary_legal_hold_stops_an_idle_pass` (`:190`) and
  `a_second_version_in_the_primary_stops_the_pass` (`:377`) become audit findings that leave the
  run. Each is renamed for its new outcome.
- **Tests.** `a_gap_signs_the_verified_prefix_and_then_the_head_once_filled`;
  `under_steady_load_with_replication_lag_every_pass_signs_a_note` (a writer cuts a segment every
  250 ms for 120 s with replication 2 to 5 s behind, seeded; every pass signs and the held note is
  never older than two passes);
  `a_stopped_primary_does_not_stop_the_note`;
  `a_backup_mismatch_second_version_delete_marker_or_weak_lock_signs_nothing`;
  `a_primary_second_version_is_an_audit_finding_not_a_stopped_note`;
  `a_changed_primary_legal_hold_is_an_audit_finding`;
  `a_clock_fault_or_a_clock_behind_the_last_note_signs_nothing`;
  `the_note_lists_every_gated_record_through_its_sequence_and_raises_the_floor_past_512`;
  `a_restart_keeps_the_custody_list_from_the_checkpoint_file`;
  `a_checkpoint_without_a_custody_list_walks_again_from_launch`;
  `production_refuses_a_custom_storage_endpoint`;
  `a_refused_or_timed_out_post_is_signed_again_next_pass`;
  `every_minute_puts_heartbeat_integrity_and_lag`, against a local listener that speaks the
  CloudWatch query protocol.
- **Wrong builds to plant.** Sign the pinned head instead of the prefix; sign a prefix after a
  mismatch; refresh `verified_at` after a failed read; keep a primary read on the position path
  (the stopped-primary test catches it); drop the custody list on restart.
- **Offline:** all but real CloudWatch, which S6 shows.

### S3. The consumers (class A)

- **Files.** `crates/fbx-api/src/verified_run.rs` (holds the note; rules 1 to 7),
  `internal_protocol.rs` (submission `{note}`; answers add `note`), `service.rs`, `http.rs`
  (custody-line lookups; `check_backup_position` gains the key check), `internal.rs` (record
  route), `main.rs` (`FBX_VERIFIER_NOTE_KEYS`), `deploy/front/site/openapi.json` and its docs page.
- **Tests.** `the_holder_takes_only_a_note_signed_by_a_pinned_key`;
  `a_replayed_older_note_moves_neither_the_held_position_nor_its_time`;
  `a_note_for_another_launch_generation_or_bucket_is_refused`;
  `a_note_whose_custody_line_disagrees_with_the_journal_is_refused`;
  `both_read_routes_return_the_held_note_byte_for_byte`;
  `a_fresh_behind_note_shows_an_address_inside_it_and_hides_one_after_it`;
  `five_minutes_after_verified_at_the_address_is_hidden_while_the_note_is_still_held`;
  `a_mainnet_start_without_a_note_key_is_refused_and_names_FBX_VERIFIER_NOTE_KEYS`;
  `the_record_route_answers_gated_kinds_only`;
  `the_verifier_listener_still_serves_only_its_two_calls`.
- **Wrong builds to plant.** Check age at acceptance only; skip the signature when the bucket
  matches; accept an equal `seq` with an older time; re-serialise the note instead of returning it.
- **Offline:** all, with the S2 binary as the real verifier.

### C1. Custody (fbx-custody repo, class A)

- **Files.** `crates/fbx-custody-service/src/lib.rs` (`VerifiedRunBody`, `Gate::check_all`, the
  record call), settings for two pinned vkeys and the backup bucket.
- **Tests.** `custody_signs_only_when_the_exact_authorization_is_in_a_fresh_signed_note`;
  `custody_refuses_a_note_the_exchange_holds_but_custody_finds_stale_on_its_own_clock`;
  `custody_refuses_a_record_line_whose_hash_is_not_listed`;
  `custody_refuses_an_unsigned_or_unknown_key_note`;
  `a_record_below_the_floor_pages_and_waits`.
- **Wrong builds to plant.** Trust the exchange's five fields; check age once per pass, not per
  act; hash the parsed record instead of the line's bytes.
- **Offline:** regtest and the S3 exchange, as custody's suites run today.

### S4. R2 trusts only signed notes (class A)

- **Files.** `crates/fbx-io/src/restore.rs`, `store.rs` (`verifier-notes/` put and read; remove
  the audit-checkpoint pair), `crates/fbx-api/src/http.rs` (stop publishing; archive the held note
  hourly), `main.rs` (`restore verify` reads the keys).
- **Approved test edits.** `recovery_refuses_the_prefix_breach_when_the_archive_checkpoint_hash_is_forged`
  (`crates/fbx-io/tests/bounded_start.rs:1475`) and
  `recovery_rail_gate_refuses_a_forged_head_checkpoint_until_genesis_is_audited`
  (`crates/fbx-server/tests/writer.rs:12208`) plant an unsigned checkpoint today; they plant it
  beside a signed note instead, and their refusals stay.
- **Tests.** `r2_trusts_a_signed_note_and_walks_only_the_suffix`;
  `a_forged_unsigned_audit_checkpoint_no_longer_shortens_r2`;
  `a_note_by_an_unpinned_key_is_ignored_and_r2_walks_from_genesis_within_its_bound`;
  `a_note_whose_hash_disagrees_with_the_archived_segment_is_ignored`;
  `the_exchange_archives_its_held_note_once_an_hour_create_only_and_locked`;
  `existing_audit_checkpoints_stay_and_are_never_read`.
- **Wrong builds to plant.** Take the newest object without a signature; take a note of another
  generation; take a note beyond the head.
- **Offline:** all.

### S5. Deploy (class A for IAM; class B for the rest)

- **Files.** `deploy/aws/terraform/pilot/main.tf` (section 10's policy, the 9445 rule, three
  alarms, the writer role's metric statement), `tests/records.tftest.hcl`,
  `deploy/aws/ansible/verifier.yml` (key file, unit, image by digest), a new
  `deploy/aws/compose.pilot-verifier.yaml`, `pilot-phase.yml` (settings), the exchange-host timer,
  and the runbook.
- **Approved test edit.** `the_verifier_reads_both_buckets` (`records.tftest.hcl:226`) becomes
  `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary`.
- **Tests.** `the_verifier_cannot_write_or_delete` (kept);
  `the_verifier_role_denies_ssm_secrets_and_the_database_backup_bucket`;
  `only_the_verifier_address_reaches_port_9445`;
  `the_three_verifier_alarms_treat_missing_data_as_breaching`;
  `the_verifier_key_file_is_0600_and_owned_by_the_service_user` (Ansible check on the rig);
  `the_host_timer_puts_the_held_note_age`.
- **Checks.** `terraform test`, `ansible-playbook --check`, `check/pilot_rollout_selftest.py` via
  `run-ci`, IAM Access Analyzer. The IAM diff gets its own class A review.
- **Offline:** everything but AWS's enforcement.

### S6. Prove it on AWS (owner-authorised apply)

1. The owner approves the apply and the cost. Apply with `verifier_host = true`; install the key.
2. Show a real segment in the backup: one version, compliance lock, replicated from the primary.
3. Show a published note: `GET /v1/backup-position` returns it, and `fbx-note` verifies it with
   the pinned vkey on the operator's machine.
4. Make a candidate record of each gated kind on a testnet rail: an address, a cursor, an
   authorization and a preparation.
5. Stop the verifier before they are inside. Show all four gates refuse the candidate, and keep
   refusing at 5 minutes after the last `verified_at`. The heartbeat and held-note-age alarms fire.
6. Start the verifier. Show the next note lists that exact record (sequence and hash), and each
   gate then passes it.
7. Keep the commands, outputs and alarm history as the slice's evidence.

## 16. Amendments to other specs

Edited in this commit, where a sentence would otherwise contradict this plan:

| Spec | Line | Edit |
| --- | --- | --- |
| 1n | 143 | Per-key version checks before an advance read the backup bucket; the primary is read by the hourly audit (plan 1zzd D1). |
| 1n | 164 | The idle re-read is "in the backup bucket", not "in both buckets". |
| 1n | 181 | The submission is `{note}`, a signed note (plan 1zzd section 5). |
| 1n | 189 | The holder applies spec 1o section 1's rules as plan 1zzd section 8.1 extends them. |
| 1n | 192 | The public route adds `note`. |
| 1o | 32-34 (new) | A pointer: the holder first verifies the note's signature and also applies plan 1zzd's rules 5 (time not behind) and 7 (custody lines). |
| 1p | 107, 121 | Until slice 9d, the verifier reaches the exchange's public address on 9445, not a peering (plan 1zzd D14). |

Amendments listed, not edited (no sentence contradicts; the owning slice edits them):
- **1n.** Section 4's "missing verifier heartbeat, stale position or integrity breach" gains
  section 10's three alarms. Section 5's cost rows change as section 14 shows. Section 6's
  `verifier_host` gains the network rule. Done-when row 3 adds the prefix rule; row 11 the denies.
- **1o.** `GET verified_run` adds `note`; the custody listener adds `GET record`; done-when row 24
  adds `note_*` refusals.
- **1zp.** Section 15 is closed by S4. Section 3.10's "verifier host … running before the first
  deposit" adds "and its key pinned on the exchange and custody". The runbook's R2 step names
  `verifier-notes/` and `FBX_VERIFIER_NOTE_KEYS`. Section 3.2's journal row adds "signed note".
- **1p.** Section 5's leaf-key row gains the note key: made offline by the owner, held only on the
  verifier host, 0600; lost means re-key and re-pin; stolen means remove its pin.
- **1zs.** Item 3 (`001zs:96-98`) holds as written; custody now checks the note and the age itself
  (section 6) instead of trusting the exchange's answer.

## 17. Open questions for the overseer

1. **Q1. Network path.** Use the exchange's public address, port 9445, the verifier's /32 and
   mutual TLS until 1p slice 9d builds the two VPCs? *Recommended: yes.* Peering the default VPCs
   is impossible, and a NAT or Transit Gateway adds cost for no gain over mutual TLS.
2. **Q2. Signed-only R2 everywhere.** Should R2 trust only signed notes on certification and rig
   journals too, so the rehearsal runs a verifier with a rig key? *Recommended: yes.* Tests then
   match production, and the unsigned path is deleted, not kept.
3. **Q3. How custody gets `fbx-note`.** A git dependency on fbx-exchange at a pinned commit, or a
   second implementation in custody checked against the same vectors? *Recommended: the pinned git
   dependency, with the vector test in custody's CI.* It needs custody CI to read this repo.
4. **Q4. The custody list.** 512 entries, kinds `custody_cursor`, `attempt_authorized` and
   `withdrawal_prepared`, and the record route? *Recommended: yes.* S2 measures the pilot's real
   gated-record rate on the rig and reports how many minutes 512 entries cover.
5. **Q5. Verifier as an `fbx-exchange` subcommand** in the existing image, rather than its own
   binary and image? *Recommended: the subcommand.* The role already pulls that image, and the
   clock and TLS code is shared.
6. **Q6. Primary-only audit findings.** Should a primary second version, delete marker or weak lock
   page only, or also stop signing? *Recommended: page only*, as D1 decides; the note is about the
   backup.
7. **Q7. Production key and account.** Before production: check whether AWS KMS signs Ed25519 for
   this format (this plan does not assume it), and move the verifier to its own account.
   *Recommended: a spike against KMS before the production spec, and a separate account in that
   spec.*
8. **Q8. Note archive cadence for R2.** Once an hour? *Recommended: yes.* At 350,000 records per
   R2 bound, an hour of pilot load stays well inside it; S4 reports the measured worst case.

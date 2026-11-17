# Spec 1k: production API keys

Status: approved by Rahul at gate 1, 2026-11-13 (decision 10): record format 2 is amended with the three key kinds. Slice 3 of the real-money pilot plan.

## Why

The pilot uses real money, at most US$100, and only the owner's wallets.
A market maker trades with a production key. Retail seats make keys on the web page.
Production creation is blocked until its creation record is archived.
Certification keys bypass that record only because their assets are worthless.

## 1. Records

Recommend adding three control kinds to record format 2: `key_created`, `key_scopes_changed`, and `key_revoked`.
This requires an amendment to format 2. Spec 1c reserves format 2 for custody and defers control events to format 3.
The alternative is to introduce format 3 and its upgrade before production keys. That preserves format 2's boundary but adds the time to specify, review, implement and test the new format and upgrade before this slice can ship. No calendar estimate is available yet.
Neither alternative permits unjournaled production keys.

Each record names the account and key id. Creation carries the initial permissions and canonical IP ranges.
A scope change carries the complete new permissions. Revocation carries no secret.
Creation also carries an account-scoped client operation id for retry. IDs are random 128-bit values.
The writer enforces one creation per account and operation id, including across restart and recovery.
A repeated operation with different permissions or ranges is a conflict. It writes nothing.
The records contain no secret, encrypted secret, identity, cookie, or delivery token.
The writer checks transitions and ownership. Replay rejects duplicates, unknown keys, invalid transitions, invalid permissions, and malformed fields.
The record reader, database constraints, vectors, and snapshot restore must recognize these kinds.
The writer keeps, per key id, its account, permissions and journal state: created or revoked.
It also keeps the set of used `(account, creation operation id)` pairs.
This is enough to reject illegal record transitions and repeated creation operation ids.
The key store handles delivery, archival and generation states; those are not journal states.
Encoding 4 gains a `keys` map holding this writer state.
Restore checks it against the journal at the snapshot position.
Replay from launch and from a snapshot must agree on key metadata and operation ids.
Format 1 remains readable and cannot contain these kinds. Production creation stays disabled until the chosen format is live.

## 2. Permissions and routes

Every key has `read`, with independent `trade` and `withdraw` permissions. Trade includes read.
Withdraw is off by default and requires an explicit separate opt-in at creation or scope change.
For the pilot, a key with withdraw must carry at least one IP range. Refuse creation or a scope change that would violate this rule.
The page shows withdraw separately and asks for explicit confirmation. An AAL2 account session and CSRF protection authorize changes.
Unknown permissions and implicit withdraw grants are refused. Only the owning account may manage its keys.

| Custody route | Key permission | Session |
| --- | --- | --- |
| `GET /v1/deposit-address` | read | authenticated account |
| `GET /v1/deposits` | read | authenticated account |
| `GET /v1/withdrawals` | read | authenticated account |
| `POST /v1/withdrawals` | withdraw | AAL2 and CSRF |
| `DELETE /v1/withdrawals/{id}` | withdraw | AAL2 and CSRF |

The deposit-address GET may create an address, but cannot move funds.
Each route derives the account from authentication, never from client input. Withdrawal cancellation also checks ownership.
Every signed request checks signature, generation, timestamp, address, nonce, active state and the route's permission.
The admission transaction checks current state and permissions together with the nonce. A stale cached scope cannot authorize a request.
Apply a named `key_management` rate limit to key creation, scope changes, revocation and confirmation.
Apply a named `withdrawal` rate limit to withdrawal submission and cancellation.
Use keyed `governor` GCRA buckets as in spec 1i, keyed by account for these routes.
The `key_management` buckets read the service clock's monotonic time (`Clock::monotonic`), as the per-account request limit does.
Set and document their burst and refill rates before production; reject over-limit requests with `429`.

## 3. Lifecycle and delivery

A production create requires an open account and an AAL2 session. The client supplies a fresh operation id.
The server generates a random key id and secret, encrypts the secret at rest, and inserts `creating`.
It submits `key_created` to the leased writer. The operation id binds the row and record.
The key cannot sign while `creating`. The worker activates it only after the record's containing segment is in the archive bucket.
A database commit alone is insufficient. Archive failure leaves the key unusable and the request pending or unavailable.
Restart resumes the same operation, checks the record and bucket, and never creates a second key.

Only the original create response can contain the secret. Mark delivery consumed before sending that response.
A retry with the same operation id returns the key id and state, but never the secret.
If the response was lost, the account revokes that key and creates another with a fresh operation id.
Concurrent retries share one operation. A disconnect cannot cancel work already accepted.
The page warns that the secret is shown once. Lists, logs, records and later responses never expose it.
Use no-store responses and do not place the secret in a URL.

`creating` becomes `active` after archival, or `revoked` on cancellation. `active` becomes `revoked` on revocation.
Recovery moves `active` to `suspended` and re-marks previously suspended keys for the new generation.
An owning account's AAL2 confirmation moves only a key suspended for the current generation to `active`.
`revoked` is terminal. Confirmation and activation cannot revive it. Other transitions are refused.
A creating key whose record survives recovery remains unusable until archived, then requires current-generation confirmation.
A creation whose record was orphaned is revoked locally and cannot activate. Its client starts a fresh operation.

Scope changes are serialized per key. A reduction blocks the removed permissions at admission immediately.
A grant is effective only after its change record reaches the bucket. Revocation blocks admission immediately.
Both changes are journaled; their successful response waits for the record in the bucket.
While recording or archiving fails, the key remains blocked for the affected permissions.
An admitted request may finish; one admitted after the restriction cannot use the removed permission.
A repeated revocation returns the original result without another record. A revoked key cannot change scopes.

## 4. Lease and recovery

All key mutations, including create, activation, scope changes, revoke, confirm, address clearing and recovery sweep, are fenced.
A start-only lease check is insufficient across the journal and identity databases.
Before production, implement a durable fencing token in the key store, advanced by each writer generation.
Each mutation transaction locks and verifies that token through commit. Recovery advances it before its sweep and before serving.
The old writer must lose authority before the new token is installed. Recovery must stop old-region servers before promotion.
No stale transaction may commit after the token advances. Lease loss rejects new mutations with `503 stopped`.
The writer also fences every journal append with its lease. If either fence cannot be established, fail closed.

After region loss, end sessions and run the existing generation-keyed sweep before announcing the new generation.
A restart in the same generation does not suspend a confirmed key again. A later recovery suspends it again.
Restore key metadata from the surviving journal and reconcile the key store before serving.
Never restore a discarded grant or activate an orphaned creation. Restored keys still need their encrypted secrets from protected backups.
If a secret or its wrapping key is unavailable, revoke the key and make another. Never reconstruct secrets from records.
The recovery notice asks accounts to repeat changes near the loss, including revocations.

## 5. Maker provisioning

The maker seat has its own open account. Its owner signs in with AAL2 and creates the key through the same page.
The owner transfers the one-time secret to the maker through an approved secure channel.
The maker key has trade and read, with withdraw off. Set IP ranges when the maker has stable addresses.
The owner revokes and replaces a lost or exposed maker key through the same workflow.
No production command or operator bypass creates an active unrecorded key.

## Build or buy

Kratos provides account sessions and AAL2. It does not provide this journal and archive gate.
Unkey offers API key management, but an external key authority would need the same journal, fencing and recovery integration.
Vault can protect secrets and issue credentials. It does not replace the exchange's record ordering or admission checks.
Keep key admission and the journal integration in the exchange. Use the existing encrypted key store and its configured master key.

## Done when

Write these tests before the corresponding code. Each test must fail without the behavior it names.

**Step 0 gate.** Amend `check/snapshot_encoding_4.md`, `check/snapshot_encoding_4_state.json` and `check/snapshot_encoding_4.py` with the `keys` map and its full schema, ordering and validation rules.
Include keys in the fixed state and regenerate `check/snapshot_encoding_4.hex` with the independent Python encoder.
Review these artifacts before code lands, as in spec 1c.
Extend `check/journal_lines.py` and its selftest for all three kinds, with planted bad records.
Add each kind to the record vectors and run both oracles and the selftest.

1. **Production creation waits for the bucket.** Hold the archive; creation stays unusable and returns no secret. Release it; one archived record precedes activation and delivery.
2. **A lost response makes no duplicate.** Drop the create response, retry concurrently and restart. One key and one record exist; retries never return its secret.
3. **An operation id binds its request.** Reuse it with changed permissions or ranges. The request conflicts and writes nothing.
4. **Secrets appear once.** Inspect lists, retries, logs and records after creation. None contains the secret; the original response has no-store.
5. **Records replay the key history.** Create, change scopes and revoke. Launch replay and snapshot replay agree; malformed and illegal records fail replay.
6. **Format boundaries hold.** Format 1 rejects these kinds. Production creation remains disabled until the amended format is active.
7. **Revocation wins admission races.** Revoke before admission and the request fails. Admit first and it may finish; later requests fail, including after restart.
8. **Scope changes fail closed.** Remove trade or withdraw during an archive outage. Admission refuses it immediately; a grant works only after archival.
9. **Withdrawal requires separate consent.** Read and trade keys cannot submit or cancel withdrawals. An explicitly opted-in key can; removing withdraw blocks both.
10. **Every custody route checks its account and permission.** Exercise each table row with permitted and denied keys and sessions. Cross-account cancellation fails.
11. **Stale writers cannot mutate keys.** Pause each mutation before commit, advance the fence, and resume it. Every stale commit fails; the new writer succeeds.
12. **Recovery requires fresh confirmation.** Recover twice, including a restart after confirmation. Active keys suspend, revoked keys stay revoked, and old confirmations cannot reactivate them.
13. **Recovery reconciles pending creation.** Recover with archived, unarchived and orphaned creation records. Only a surviving archived creation can activate, after current-generation confirmation.
14. **Maker provisioning uses the production path.** Create the maker key through its owner's page. It trades after archival, cannot withdraw, and stops after revocation.
15. **Certification remains isolated.** Its unjournaled command works only outside production. Production command creation is refused before connecting.
16. **The record oracle checks keys.** `check/journal_lines.py` and `check/journal_lines_selftest.py` cover all three kinds. Planted malformed and illegal records are refused. The vectors include each kind.
17. **Encoding 4 restores keys.** The Python and Rust encoders agree on the fixed state. Restore reproduces the journal's keys and creation operation ids, rejects a mismatched snapshot, and refuses illegal transitions and reused operation ids from before the snapshot.
18. **Withdraw keys have IP ranges.** Creation and scope changes refuse withdraw without a range. Removing the last range while withdraw remains enabled is refused.
19. **Route limits work.** Exhaust each named bucket and its routes return `429`. Other accounts retain their own allowance.

## Gate 1 decisions

Rahul: choose the record format before this slice ships. Recommended: amend format 2 for these three kinds.
Alternative: format 3 adds the specification, review, implementation and test time for a new format and upgrade before production keys can ship; its calendar cost is not yet estimated.

## Open
Rahul: approve the maker's secure secret transfer channel and any maker IP ranges before provisioning.

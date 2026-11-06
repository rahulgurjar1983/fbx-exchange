# Spec 1, part 2: the API and accounts

Status: draft for milestone 2, 2026-11-05. It details spec 1's "Who uses it", rule 15 (API),
Records 1 (account events), Records 3 (replies wait for the bucket; records outage), Records 6
(the identity store is rebuilt from the buckets) and Records 7 (clocks). Where this part and
`001-crypto-batch-demo.md` disagree, that spec wins and this part is fixed. Account recovery (a
lost second factor) is spec 2.

## What this adds

One server process, `fbx-api`, runs the writer (spec 1 rule 4), its clock-driven loop, and the
API. Accounts live in Ory Kratos. Both run on one machine for milestone 2 and on AWS from
milestone 3.

## Identity: Ory Kratos

1. **Kratos v26.2.0**, Apache-2.0, image
   `oryd/kratos@sha256:2a13bb8d362c7a7ae33bd7c0f5168aee46921f15c916a06346db91c06dc76643`. Its
   tables and ours (accounts, keys, the capture table) are the **identity database**, separate from the
   journal database. Kratos was chosen over Keycloak because it is headless (the exchange's page
   draws every screen), covers password, TOTP and passkeys (spec 3 needs passkeys), and keeps all
   its state in PostgreSQL tables we can capture and restore (below). Keycloak brings its own
   pages, admin console and a JVM. v26.2.0 is the newest open-source release; Ory's later
   fix for imported TOTP credentials is not in it, which is why the rebuild below restores
   Kratos's own rows instead of using its import API.
2. **Assurance.** An identity has a verified email, a password and TOTP. A session at AAL1
   (password only) may do only what the table below allows; everything else needs AAL2. Kratos's
   `required_aal` is `highest_available` for settings and `whoami`, and its privileged session
   lasts 5 minutes. A lost TOTP has no self-service path in spec 1 (spec 2 adds recovery).

   | Kratos route through the proxy | Without a session | AAL1 | AAL2 |
   | --- | --- | --- | --- |
   | registration, login, verification flows (`GET` to start or read, `POST` to submit) | yes | yes | yes |
   | `whoami`, logout flow | — | yes | yes |
   | settings flow, `POST` with `method=totp` adding a factor (`totp_code` set, `totp_unlink` absent) | — | yes, when the identity has no TOTP yet | yes |
   | settings flow, `POST` with `method=webauthn` or `passkey` adding a key | — | — | yes |
   | settings flow, any other `POST` (password, profile, removing a factor) | — | — | yes, signed in within 5 minutes |
   | settings flow `GET` | — | yes | yes |
   | anything else | — | — | — (404) |

   The proxy reads the session with `whoami` and the form fields before forwarding a settings
   submission, and refuses one the table does not allow (403 `aal`); Kratos enforces the same
   levels on its side. `fbx-api` checks `whoami` (`aal`, verified email, active) on every `/v1`
   request that uses a session.
3. **The proxy.** Kratos's public API is served only under `/auth/` by `fbx-api`, with Kratos's
   `base_url` set to `https://<host>/auth/` and `allowed_return_urls` set to the page's own
   origin. Its admin API listens on a private interface that only `fbx-api` reaches.
4. **Cookies and CSRF.** Kratos's session cookie is `Secure`, `HttpOnly`, `SameSite=Lax` and
   host-only, and Kratos guards its own flows with its CSRF token. For `/v1`, the page gets a
   token from `GET /v1/session` (AAL2): `csrf` = lowercase hex HMAC-SHA256(server CSRF key,
   Kratos session id), answered with `Cache-Control: no-store` and no CORS headers, so no other
   origin can read it. Every `/v1` request authenticated by the cookie that changes anything must
   carry it as `X-CSRF-Token` and an `Origin` equal to the page's origin, else 403 `csrf`. A new
   session has a new id and so a new token; the CSRF key rotates by keeping the old key valid
   for one day.
5. **Transport.** Everything is TLS except on one machine, where `fbx-api` listens only on the
   loopback interface and the cookie may drop `Secure`; it refuses to start with plain HTTP on
   any other interface.
6. **The client's address.** On one machine the only trusted hop is the front on that machine,
   which reaches `fbx-api` over loopback and appends the peer it saw to `X-Forwarded-For`: a
   request from loopback takes the last entry of that header, and one without it is local, with
   the loopback address; a malformed entry is refused 401 `header`. A request from anywhere else
   cannot arrive, because `fbx-api` listens only on loopback. On AWS the only trusted hop is the load balancer, which appends the peer it saw to
   `X-Forwarded-For`; `fbx-api` takes the last entry of a request from the load balancer's
   ranges, refuses (400) one from those ranges with a missing or malformed header, and ignores
   the header from any other peer. An address is kept in canonical form: IPv4 dotted decimal,
   IPv6 in RFC 5952 form, an IPv4-mapped IPv6 address as its IPv4 address.

## Personal data and the journal

1. **Typed fields only** (Records 8). Every journaled field is a number, id, digest or name from
   a fixed list, and the decoder refuses any other field (it checks exact field sets). The only
   field a client chooses freely is the client order id, a number; the API documents that it
   must carry no personal data.
2. **Capturing every change.** Triggers on Kratos's tables (identities, credentials and their
   identifiers, verifiable addresses, sessions, login flows) and on ours (accounts, keys, key
   addresses, login attempts) insert a
   row into a `capture` table in the same transaction as each change: a gapless id, the
   database transaction's id, the table, the operation, the person, and the row's old and new
   values. The id comes from a counter row
   that the trigger updates and holds locked until the transaction ends, so ids follow commit
   order and a rolled-back transaction takes its id back with it. Nothing Kratos or `fbx-api`
   commits can escape it. One worker reads `capture` in id order from its last checkpoint and,
   for each database transaction (its rows are consecutive, since the counter stays locked until
   it commits), journals in **one journal transaction** the identity changes for all its rows and
   the events they mean (below). A journal transaction is never split across segments (Records
   4), so a recovery point never falls inside one identity transaction. Kratos v26.2.0 persists a refused login flow, with the refusal as a flow message,
   before it answers (`selfservice/flow/login/error.go`, `WriteFlowError` calls
   `UpdateLoginFlow`), so every refused submission is a captured row.
3. **Identity changes** (Records 6). The **lasting** tables are Kratos's identities, credentials,
   credential identifiers and verifiable addresses, and our accounts, keys and key addresses. Each
   captured transition of a lasting table belongs to a person and is journaled, in capture order, as `identity_change` with fields `person` (the person's key id),
   `capture` (the capture id), `schema` (the Kratos version whose tables it comes from),
   `wrapped_key` (the record's data key, encrypted by the person's own multi-Region KMS key; on one
   machine by a local key file per person), `nonce` and `ciphertext`: AES-256-GCM, with the
   generation, the person and the capture id as associated data, of the transition (table,
   operation, old and new row). Deleting a person's KMS key makes all their identity records
   unreadable (crypto-shredding, Records 8).
   The **transient** tables (sessions, login and other self-service flows, login attempts, and
   Kratos's mail and continuity tables) are captured only for the events they mean, never journaled
   as identity changes, and start empty after a rebuild; a rebuild ends every session anyway, and
   the page starts new flows.
4. **Rebuilding.** The identity changes on the active chain, in journal order, are decrypted with
   the regional KMS replicas and applied as row inserts, updates and deletes to the lasting
   tables of an empty identity database migrated to the recorded Kratos version. The capture
   counter and the worker's checkpoint are then set to the highest capture id on the active chain,
   so new ids continue after the writer's restored record of written ones and never collide with
   it. Each record is exactly one committed
   transition, so the result is the identity database as it stood at the recovery point, no more
   and no less, with credential ids and identifiers exactly as Kratos wrote them.
5. **Answers wait for the journal.** A Kratos answer to a submission that changed an identity
   (registration, verification, settings, a sign-in that created or raised a session) is held by
   the proxy until every capture row committed before the answer has been worked and its records
   are in the primary bucket, as any answer waits (Records 3). If that takes more than 5 seconds,
   the proxy answers 503 `records_unavailable_pending`; the change stands in Kratos and is
   journaled when records return.
6. **After a region loss** (Records 3). Identity changes share the trading records' recovery
   point: whatever the backup did not hold is lost, including a password change, a new second
   factor or a key revocation answered in the last seconds, exactly as spec 1 accepts for orders
   and fills. To bound what that can undo, a region-loss recovery ends every session and suspends
   every API key that is `active` at the recovery point (each journaled as `api_key_suspended`);
   a key `revoked` at the recovery point stays revoked, since `revoked` is final; a key works again only after its account
   signs in and confirms it (`POST /v1/keys/{id}/confirm`), and the
   recovery notice asks everyone who changed a password or revoked a key near the loss to do it
   again.

## Events

1. **Exactly once.** The worker marks a capture row done only after the writer has written its
   records. The writer keeps every event id it has written (in its state, so snapshots and replay
   keep it) and answers a repeated one as already done, so a change worked twice after a crash is
   journaled once.
2. **Account events** (Records 1) are journal records of kind `account_event`: the account id
   (or none), the event id, `event`, and where it applies `aal` (1 or 2), `key` (an API key id)
   and `reason` (`logout`, `expired` or `revoked`). Each comes from a captured change, and its
   event id is derived from that change, so the writer journals it once:

   | Event | Captured change |
   | --- | --- |
   | `login` with `aal` | a session row created, or raised to a higher level |
   | `session_ended` with `reason` | a session row made inactive: `logout` if our sign-out endpoint asked for it (recorded with the request), `revoked` otherwise; and `expired` when the worker's minute check finds an active session past its expiry |
   | `second_factor_added`, `second_factor_removed` | a TOTP, WebAuthn or passkey credential row inserted or deleted |
   | `login_failed` | a login flow row updated with Kratos's invalid-credentials or invalid-TOTP message, matched to the one login attempt in flight for that flow (below); the identity is the one the attempt's identifier names (password step) or the attempt's session (TOTP step), and the event carries its account or none |
   | `api_key_created`, `api_key_revoked`, `api_key_suspended`, `api_key_confirmed`, `api_key_new_ip` | a key row created, revoked, suspended or confirmed, or its first use from an address |

   **Login attempts.** Before forwarding a login submission, the proxy commits an attempt row
   (flow id, the submitted identifier, or the AAL1 session on a TOTP step), captured like any row,
   and after Kratos answers it commits the outcome. A flow takes a new submission only when every
   earlier attempt on it has an outcome; a second one meanwhile waits. When `fbx-api` starts, every
   flow with an attempt that has no outcome is closed for good: the proxy refuses any further
   submission on it (the page starts a new flow). So each refused submission's captured flow
   update belongs to exactly one attempt, the only one that can still be open on its flow, and is
   attributed to it even if `fbx-api` stopped while Kratos was working on it. The public answer to a failed sign-in is Kratos's
   own, unchanged; nothing in the proxy depends on whether the email exists.
3. **Provisioning an account.** The first time `fbx-api` sees an AAL2 session for an identity
   with no account row, it inserts `(identity id unique, random 128-bit account id, opening)`;
   the capture worker sees the insert and asks the writer to open the account. When the open is
   written and its record is in the bucket, the row becomes `open`. A request from an identity
   whose row is `opening` waits for that (or gets 503 `opening`). Two racing first sessions are
   settled by the unique identity id.

## API keys

1. **States.** A key has an id (random 128-bit), the account, a scope (`read`, or `trade`, which
   includes read), optional IP ranges, its secret encrypted at rest, a last nonce, and a state.
   Each change below is captured in its own transaction (Personal data 2), and its event follows:
   - **create** (AAL2 session): the row as `creating` and the `api_key_created` event; the key
     becomes `active` only when that event's record is in the bucket, and the answer with the
     secret is sent then, once. If the answer is lost, the account revokes the key and makes
     another; the secret is never shown again;
   - **revoke**: `revoked` and the `api_key_revoked` event; it applies to every request not yet
     admitted;
   - **suspend** (a region-loss recovery, for every key `active` at the recovery point; a
     `revoked` key stays revoked): `suspended` and `api_key_suspended`;
   - **confirm** (AAL2 session, a key that is `suspended`; any other state is refused): `active`
     and `api_key_confirmed`; the answer is
     sent, and the key works again, once that event's record is in the bucket;
   - **first use from an address**: the `(key, address)` row (unique) and the `api_key_new_ip`
     event; the request is served after that event's record is written.
2. **The secret** is 32 random bytes, shown once as base64url without padding, stored encrypted
   with AES-256-GCM under its own data key with the key id as associated data. The row keeps that
   data key wrapped by the API-secret KMS key, a multi-Region key whose replicas only `fbx-api`'s
   role may use, so a row restored from the journal (it is in the person's identity snapshot) is
   decrypted with the regional replica. On one machine a 32-byte file named in the config stands
   in for the KMS key. Rotating the KMS key re-wraps every row's data key.
   Request logs redact `FBX-Signature`, `Cookie` and `X-CSRF-Token`.

## Signing a request

1. A signed request carries exactly one each of `FBX-Key` (32 lowercase hex), `FBX-Generation`
   (the newest generation, 32 lowercase hex, as every answer's `generation` gives it),
   `FBX-Timestamp` (Unix milliseconds, decimal), `FBX-Nonce` (decimal, 1 to 2^53 − 1) and
   `FBX-Signature` (64 lowercase hex). The signed message is these six fields joined by one line
   feed byte (0x0A), with none at the end: the generation; the timestamp as sent; the nonce as
   sent; the method in upper case; the request target exactly as on the request line; the
   lowercase hex SHA-256 of the body bytes as received (of nothing, for an empty body). The
   signature is HMAC-SHA256 with the decoded secret over those bytes. A request signed for a
   generation that is not the newest is refused (401 `generation`), so no request signed before
   a recovery is accepted after it, whatever its timestamp or a restored nonce.
2. **A request target** must match `^/v1/[a-z0-9/_-]*(\?[a-z0-9_]+=[A-Za-z0-9_-]*(&[a-z0-9_]+=[A-Za-z0-9_-]*)*)?$`,
   with no query key twice. Nothing is percent-encoded, so there is nothing to decode and the
   router sees exactly the signed target. HTTP/1.1 and HTTP/2 are served; a request with both
   `Content-Length` and `Transfer-Encoding`, `Content-Length` values that disagree, or any
   `Transfer-Encoding` on a signed request is refused (400) before routing. Identical repeated
   `Content-Length` values are one value, as RFC 9112 section 6.3 allows.
3. **Refusals, in this order:** 400 for a bad target or framing; 401 for a missing or repeated
   header, a generation that is not the newest, a timestamp more than 5 seconds from the
   server's clock, an unknown key, or a
   signature that does not match (compared in constant time on the decoded 32 bytes); then the
   **admission** step, one statement:
   `UPDATE api_key SET last_nonce = $n WHERE id = $k AND state = 'active' AND last_nonce < $n`.
   No row changed means 401 `nonce` (a replay, a stale nonce, or a key that is not active).
   Then 403 for a scope or address outside the key's. Admission is the moment a request counts;
   a revocation or a replay after it does not undo it. If the identity database cannot be
   reached, signed requests are refused (503).
4. A client with requests in flight at once gives each a larger nonce; one refused for its
   nonce signs again with a new one.
5. **Test vectors.** Secret `AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8` (bytes 0 to 31),
   generation `6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071`, timestamp `1793869200000`:
   - nonce `1793869200000001`, `POST /v1/orders`, body
     `{"client_id":7,"side":"buy","price":10500000,"lots":10,"tif":"gtc"}` (SHA-256
     `2758400f5ebfbb3d5daea20907525e07bc3bfa04dd663852041b6840bdc2d328`): signature
     `1252049a923d4498ca93d69a64e31427ff1122d43f8fc11f15dd8c6ccaed3d64`;
   - nonce `1793869200000002`,
     `GET /v1/history?from_gen=6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071&from_seq=1&limit=100`, empty
     body: `91f21445ab91260b81c08b03ae166e8299fa23f93073ca7519afe60be18e36c9`.

## Limits

- **Per account:** 20 requests a second over all its keys and sessions together, as a token
  bucket in `fbx-api`; over it, 429 `rate`. A restart refills the bucket. It is taken after the
  signature checks and before the nonce is admitted, so a client over its limit costs no
  database write.
- **Per address, before the key is looked up:** 100 signed requests a second from one client
  address, as a token bucket; over it, 429 `rate`. Requests with an unknown key or a bad
  signature cannot reach the key store faster than this.
- **Before sign-in:** login submissions through the proxy are limited to 10 a minute per client
  address and 5 a minute per identifier (keyed by an HMAC of the lower-cased identifier); over
  either, 429 `rate` without forwarding, the same for an email that exists and one that does not.

## Endpoints

JSON under `/v1`. Numbers sent are integers from 0 to 2^53 − 1 (else 400 `range`). Numbers
returned are JSON integers, except USDT amounts, fee reserves, volumes and curve totals, which are
decimal strings. An order id is the journal sequence number of the record that accepted it.
Account and key ids are 32 lowercase hex. A **position** is `{"gen": "<32 hex>", "seq": <n>}`.

| Method and path | Who | Request → answer |
| --- | --- | --- |
| `GET /v1/markets` | anyone | → `{market, tick, lot, seal_interval_ms, taker_fee_micros, max_lots}` |
| `GET /v1/chain` | anyone | → `{generations: [{gen, parent}], newest, backup, latest: {position, hash}}` |
| `GET /v1/batches/{gen}/{seq}` | anyone | → `{batch, result, price, volume, reason, curves: [[price, D, S]]}` |
| `GET /v1/trades?after_gen=&after_seq=&limit=` | anyone | → `{trades: [{position, price, lots, time}], next}`, at most 1,000 |
| `GET /v1/session` | AAL2 session | → `{account, csrf}` |
| `GET /v1/balance` | read | → `{usdt_available, usdt_reserved, btc_available, btc_reserved, fee_reserved}` |
| `GET /v1/orders/open` | read | → `{orders: [{id, side, price, lots, tif, batch, seq, fee_reserved, queued: [...]}]}` |
| `GET /v1/history?from_gen=&from_seq=&limit=` | read | → `{entries: [{position, time, kind, body}], next}`, at most 1,000: only records whose account is the caller's, with `kind` and `body` exactly as the journal's published lines have them |
| `POST /v1/orders` | trade | `{client_id, side, price, lots, tif}` → `{reply, order?, reason?}` |
| `PATCH /v1/orders/{id}` | trade | `{price, lots, expected, op?}` → `{reply, order?, new?, reason?}` |
| `DELETE /v1/orders/{id}` | trade | `{op?}` → `{reply, order?, reason?}` |
| `DELETE /v1/orders` | trade | `{op?}` → `{cancelled: [...], queued: [...]}` |
| `GET /v1/ops/{op}` | read | → `{status: unknown}`, or `{status, answer, watermark, final?}` |
| `POST /v1/faucet` | trade | → `{reply, reason?}` (certification only; rule 16) |
| `POST /v1/keys`, `GET /v1/keys`, `DELETE /v1/keys/{id}` | AAL2 session | create (`{scope, ranges}` → `{id, secret}`, once), list (`{keys: [{id, scope, ranges, state}]}`), revoke (→ `{done: true}`); and `POST /v1/keys/{id}/confirm` for a suspended key (→ `{done: true}`) |
| `POST /v1/session/logout` | session | sign out → `{done: true}` |
| `/auth/…` | as the table above | Kratos |

`reply` is one of `accepted`, `rejected`, `cancelled`, `modified`, `replaced`, `queued`, `done`.
`reason` is one of the engine's rejections, named as the journal names them: `no_reference`,
`collar`, `too_large`, `zero_size`, `funds`, `self_trade`, `too_many_open`, `unknown_account`,
`account_exists`, `unknown_order`, `already_filled`, `already_cancelled`, `already_expired`,
`changed_by_fill`, `faucet_used`, `outcome_pending`. `side` is `buy` or `sell`, `tif` is `gtc` or
`ioc`. Every answer also carries `watermark` and `generation`.

1. **Watermarks.** A write's watermark is the record it created, or for a repeated client order
   id the first request's record. A read's watermark is the last record applied to the state it
   read. An answer that touched no state (a refusal before the writer, `markets`) carries the last
   acknowledged position.
2. **Which answers wait for the bucket.** Every answer that reflects a record (trading writes,
   account reads, `history`, `trades`, `batches`) goes out only after the archive has acknowledged
   its watermark, and after a lease check (Records 3). The others do not wait. A write whose
   answer is still waiting when a records outage starts (below) is answered 503
   `records_unavailable_pending`, with the last acknowledged position as its watermark and no
   result, so it discloses nothing unacknowledged.
3. **Operations and lost answers.** A place has its client order id (rule 2). A modify, cancel
   or cancel-all may carry `op` (until the writer journals ops, a request carrying `op` is
   refused 400 `body`, so no repeat can act twice), a number the client chooses, unique per account; the writer
   journals it in the request's records and keeps the first answer for each `(account, op)`, so
   sending it again returns the first answer and changes nothing, as a repeated client order id
   does. `GET /v1/ops/{op}` answers `unknown` (not yet written), or the first answer with its
   watermark, and for a queued request its final answer once written. A client that lost an
   answer, or got `records_unavailable_pending`, sends the same `op` again or asks
   `/v1/ops/{op}`; without an `op`, it must not resend a modify or cancel-all blind. A faucet
   claim answers `faucet_used` once done. A key creation whose answer was lost is revoked and
   made again.
4. **History.** An account's history is every record whose account is that account: its
   accepts, rejections, modifies, replacements, cancels, cancel-alls, queued requests and their
   final answers, fills with their fees, expiries, balances, tie rotation changes, faucet credits
   and account events. Each of these records belongs to one account and holds only that account's
   own orders and amounts, so it is returned whole: `kind` and `body` exactly as the journal's
   published lines have them. Records with no account (seals, outcomes, clock samples) are public
   through `batches` and never in history, and `identity_change` records are never returned.
   Entries are oldest first, whole records only, and `next` is the position after the last one, in
   the generation of the record there (a recovery's, at a generation's end); a page with no
   entries has `next` `null`. A position off the active chain (a region-loss recovery orphaned it)
   is answered 409 `off_chain` with `recovery`, the recovery record's position, from which the
   client reads again (rule 15, "Reconciling"). Final
   answers to queued requests (rule 4) name `queued_at`, their order and their `op`; there is no
   push in spec 1.
5. **Errors** are `{"code", "message", "watermark", "generation"}`. `code` is an engine reason
   above (409) or one of the API's own: `target`, `framing`, `body` (a JSON body that is not the operation's shape), `range` (400); `header`,
   `generation`, `timestamp`, `key`, `signature`, `nonce` (401); `scope`, `address`, `aal`, `csrf` (403);
   `not_found` (404); `off_chain` (409); `rate` (429); `records_unavailable`,
   `records_unavailable_pending`, `opening`, `resuming` (the writer is still journaling the scheduled times it missed), `clock`, `stopped`, `unavailable` (503).

## The writer's new operations

The writer (`fbx-server`) gains `account_event` and `identity_change` (new journal kinds, a
database migration adding them, and published example lines), clock samples and seal-skipped
records (existing kinds) written by the loop, the set of written event ids in its state, and an
optional `op` field on the records of modifies, cancels and cancel-alls (with each op's first
answer kept in its state, as client order ids are).
The writer's `identity` operation takes all the records of one captured identity database
transaction (its `identity_change` records in capture order, then its `account_event` records)
with the transaction's capture ids, and writes them as **one** journal transaction; if that
transaction's first capture id was already written, it answers "already done" and writes nothing,
so a batch worked twice after a crash is journaled once. Clock samples and seal-skipped records
are each their own transaction. Replay copies each identity batch as one transaction, copies
clock samples and seal-skipped records, and rebuilds the set of written capture and event ids.

## The server loop

`fbx-api` drives the writer from one task, one step at a time, using a monotonic clock for
durations and the synchronised clock for times:

1. **Clock** (Records 7): it reads chrony's tracking every minute and before every seal, and
   journals a clock sample every minute and whenever the state changes. An error above 1 ms or
   lost sync is a clock fault: new orders and modifies are refused (`clock`), cancels and
   cancel-all are taken, each scheduled seal is journaled as skipped (`clock`), and the on-call is
   paged. In tests a test clock stands in for chrony.
2. **Seals** (rule 1): at each scheduled time with no fault, it seals with the frozen reference
   (rule 3) and computes the outcome right after.
3. **Archive** (Records 3): every 250 ms and right after every outcome. When the oldest record
   not in the bucket is more than 5 seconds old by the monotonic clock, records are out: every new
   request is refused (`records_unavailable`), each scheduled seal is journaled as skipped
   (`records`), the page shows "trading paused: records unavailable", and the on-call is paged.
   When the backlog is in the bucket, requests are taken again and the next scheduled time seals.
4. **Also:** the lease renewed once a third of it has passed; a snapshot every hour and at
   00:00 UTC (Records 6); the capture worker continuously, and its expiry check every minute.

## Done when

1. Sign-up with email, password and TOTP works through the proxy in a real browser on one
   machine, and every row of the assurance table is checked by a direct request that bypasses
   the page.
2. An account opens once when two first sessions race and when `fbx-api` is killed at each step
   of provisioning; it is usable only after `account_opened` is in the bucket.
3. The two test vectors verify; a request with each refusal (each target and framing rule, a
   reused nonce sent twice at once and again after a restart, a revocation racing a request, a
   signature older than the newest generation's start) gets its code; a correct one succeeds.
   A modify, cancel and cancel-all sent twice with one `op`, including after a new order placed
   in between, act once and answer the same; `/v1/ops/{op}` reports a queued request's final
   answer.
4. Each account event is journaled exactly once when the worker is killed at each step and
   restarted, including `login_failed` for an unknown email, for an identity with no account, for
   a wrong TOTP code, for two submissions with different identifiers sent at once on one flow
   (each attributed to its own identifier), for a kill of `fbx-api` right after Kratos refused
   the submission, and for a kill while Kratos is still working on one, after which the flow
   refuses another submission; a
   TOTP added and removed within one second gives both events. A failed sign-in's answer is
   identical, and its time within 20 ms at the median over 100 tries, for an email that exists
   and one that does not.
5. Creating and revoking a key, and first use from an address, survive a kill at each step; a key
   works only after `api_key_created` is in the bucket; a revoked key is refused on the next
   request.
6. Every journal line decodes to its typed record, and no line contains any email, password,
   TOTP secret or code, IP address or API secret used in the tests.
7. An empty identity database rebuilt from the journal's identity changes, using only the
   bucket and regional keys, lets every test person sign in with the same password and TOTP on
   the pinned Kratos image and sign requests with the same API keys; a deleted person stays
   deleted. A rebuild to a chosen recovery point restores every identity change at or before it
   and none after it; a change past it is lost, every session is ended and every key is suspended
   until its account confirms it, after which it signs requests again; a key revoked before the
   recovery point stays revoked and its confirmation is refused. A recovery point placed at
   every journal boundary inside a registration and inside a credential change never gives a
   partial identity. After both an ordinary restore and a region-loss rebuild, new identity changes
   are journaled (none is taken for already done), and a flow and an unknown-email attempt that
   were open before the loss are gone. A Kratos answer that changed an identity is not sent before its
   records are in the primary bucket. Overlapping identity transactions are journaled in commit
   order, and a TOTP added and removed before the worker runs gives both events.
8. A history read by one account never returns another account's record or an identity change.
9. Place, modify, cancel and cancel-all return the watermark of the record each created; no answer
   is sent before its watermark is in the bucket; an outage started while an answer waits gives
   `records_unavailable_pending`.
10. Against a test clock, the loop seals on schedule, archives every 250 ms, snapshots on the hour
   and at 00:00, refuses orders but takes cancels in a clock fault, and enters and leaves a records
   outage at 5 seconds with skipped seals journaled; `history` pages with no gaps or repeats while
   writes continue, and answers `off_chain` for a position a recovery orphaned.

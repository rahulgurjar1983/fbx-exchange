# Spec 1, part 2: the API and accounts

Status: approved by Rahul on 2026-11-09, every Open item as recommended, after review rounds 1 to
15 (Codex 1-8, Claude 9-15; round 15 READY). Corrected 2026-11-09 from the first run against
Kratos v26.2.0: a login before verification answers 403 `session_verified_address_required`,
not 400 with message 4000010; enrolling TOTP makes the enrolling session AAL2, and a later
password login answers 422 with the AAL2 login to follow; no decision changes. It details spec 1's "Who uses it", rule 15 (API) and Records 1 (account
events). It also details Records 3 (replies wait for the bucket; records outage), Records 6 (the
identity store is rebuilt from the buckets) and Records 7 (clocks). Where this part and
`001-crypto-batch-demo.md` disagree, that spec wins and this part is fixed. Record format 1
(`001a-record-format-1.md`) fixes what the journal holds at milestone 2. Account recovery (a lost
second factor), identity events and the identity rebuild are spec 2.

Each route and rule below is marked **(built)** when `crates/fbx-api/src/http.rs` on `main` has it
today, and **(this part builds)** when it does not.

## What this adds

One server process, `fbx-exchange` (the `fbx-api` crate; this document calls it `fbx-api`), runs
the writer (spec 1 rule 4), its clock-driven loop, and the API. Accounts live in Ory Kratos. At
milestone 2 both run in the local compose stack on one machine. The try host (spec 1b) keeps the
key-command flow until spec 2 deploys Kratos there. AWS comes with milestone 3.

## Identity: Ory Kratos

1. **Kratos v26.2.0** (<https://github.com/ory/kratos/releases/tag/v26.2.0>), Apache-2.0, image
   `oryd/kratos@sha256:2a13bb8d362c7a7ae33bd7c0f5168aee46921f15c916a06346db91c06dc76643`.
   Kratos's tables live in their own database, `kratos`, owned by its own role; ours (accounts,
   keys, key addresses) live in the `identity` database. Together they are the **identity
   store**, separate from the journal database, and spec 2's rebuild restores both. Kratos was chosen over Keycloak because it is headless (the exchange's
   page draws every screen) and covers password, TOTP and passkeys (spec 3 needs passkeys). It
   keeps all its state in PostgreSQL tables. Keycloak brings its own pages, admin console and a
   JVM. v26.2.0 is the newest open-source release; its release page marks it latest.
2. **Assurance.** An identity has a verified email, a password and TOTP. **No session exists
   until the email address is verified** (this part builds): `require_verified_address` is the
   after-login hook of the password method (`selfservice.flows.login.after.password.hooks`),
   and registration has no session hook, so a registration answers with no session and the
   verification flow follows; a login before the address is verified is answered by Kratos
   with 403, error id `session_verified_address_required`, a `continue_with` entry
   `show_verification_ui` naming a verification flow for that address, and no session (the
   hook's own answer in v26.2.0, pinned by `check/kratos_flows.py`). Kratos runs the hook
   only after the password matched, so a wrong password on an unverified identity answers
   4000006 like an unknown email, and nothing leaks that a correct password does not. Every
   later login method (spec 3's WebAuthn and passkey) must add the same hook under its own
   method, or it would sign an unverified identity in. The verification email carries a
   **code only, never a link** (`selfservice.flows.verification.use: code`;
   `courier.templates.verification_code.valid` is overridden to drop the link), so an
   unrequested email gives its reader nothing to click and verifies nothing. The code is valid
   for 45 minutes (`selfservice.flows.verification.lifespan`), and a code may be resent at any
   time while the identity exists; the hour sweep is the only end. The sweep deletes every
   identity whose address is still unverified one hour after its creation; it re-reads each
   identity right before its delete and skips one verified meanwhile. So an address registered
   by someone who does not own it is free again within the hour, and no password set at
   registration survives it. An unverified identity can own no account and no key: an account
   needs an AAL2 session, which needs a verified address, and a key needs an account; the sweep
   removes Kratos rows and nothing else.

   **Sign-up, in order:** register → verify the address with the code → login (AAL1) →
   settings flow adds TOTP, which makes that session AAL2 (Kratos counts the enrolment as a TOTP
   step). Every later sign-in is a password login, which Kratos answers with an AAL1 session and
   422 `browser_location_change_required` pointing at the AAL2 login, then that login with
   `?aal=aal2` and the TOTP code (AAL2). A session at AAL1 (password only) may do only what the
   table below allows; everything else needs AAL2.
   `selfservice.flows.settings.required_aal` and `session.whoami.required_aal` are both
   `highest_available`, so once an identity has TOTP, Kratos answers `whoami` and the settings
   flow from an AAL1 session with 403 `session_aal2_required`; the proxy treats that as "step
   up now" and answers 403 `aal` with `flow`, the id of an AAL2 login flow it has started
   (`?aal=aal2`), and forwards Kratos's `Set-Cookie` headers from that flow, so the browser can
   submit it. A **privileged session** is a session whose last sign-in is at most 5 minutes
   old; `selfservice.flows.settings.privileged_session_max_age` sets it, and only a privileged
   session may change a password or remove a factor. A lost TOTP has no self-service path in
   spec 1 (spec 2 adds recovery). Signing out is Kratos's own logout flow, through the proxy,
   the same at AAL1 and AAL2; `fbx-api` has no logout route of its own. This part builds the
   proxy and the table.

   | Kratos route through the proxy | Without a session | AAL1 | AAL2 |
   | --- | --- | --- | --- |
   | registration, login, verification flows (`GET` to start or read, `POST` to submit) | yes | yes | yes |
   | logout flow | — | yes | yes |
   | `whoami` | — | yes until the identity has TOTP; after that 403 `aal` with the AAL2 login flow id | yes |
   | settings flow `GET` | — | yes until the identity has TOTP; after that 403 `aal` with the AAL2 login flow id | yes |
   | settings flow, `POST` with `method=totp` adding a factor (`totp_code` set, `totp_unlink` absent) | — | yes, only for an identity that has no TOTP and has never had an AAL2 session | yes |
   | settings flow, `POST` with `method=webauthn` or `passkey` adding a key | — | — | from spec 3 (until then 400 `body`) |
   | settings flow, any other `POST` (password, profile, removing a factor) | — | — | yes, privileged session; removing the identity's last second factor is refused |
   | anything else | — | — | — (404) |

   The proxy calls `whoami` before forwarding a `whoami`, settings read or settings
   submission, and never for a registration, login, verification or logout flow (the table
   allows those in every state, so a session would change nothing). For a settings submission it also reads the form fields, and refuses one
   the table does not allow (403 `aal`). Kratos picks the settings strategy from the fields as
   well as from `method`, and matches field names without regard to case, so a submission must
   name `method` as `password`, `profile` or `totp` and carry only `csrf_token`, `method` and
   that method's own fields (`password`; `traits`; `totp_code`, `totp_unlink`), every name in
   lower case, or it is refused 400 `body` and nothing reaches Kratos; it reaches Kratos with its
   `flow` query parameter alone. Until spec 3 no second factor may be removed at all. WebAuthn, passkeys and
   lookup codes are not enabled in Kratos until spec 3, which must also count an identity's keys
   one by one, under a lock per identity, before it lets one be removed. A `whoami` answer of 403 `session_aal2_required` is
   the step-up above. Kratos enforces the same levels on its side. `fbx-api` checks `whoami`
   (`aal`, verified email, active) on every `/v1` request that uses a session. An identity
   that has never had an AAL2 session owns nothing yet (no account, no key), so it may add TOTP
   at AAL1 at any time. Once it has had an AAL2 session, adding a factor
   needs AAL2. A settings submission that would remove an identity's last second factor
   (`totp_unlink` set, or a `webauthn` or `passkey` removal, with no other factor left) is
   refused 403 `aal` and the factor stays, so no identity with an account falls back to
   password only. Spec 2's account recovery, which this part does not build, must reset the
   password and every factor together, so a recovered account is never left half on its old
   credentials.
3. **The proxy.** Kratos's public API is served only under `/auth/` by `fbx-api`, with Kratos's
   `serve.public.base_url` set to `https://<host>/auth/` (`http://` on one machine, item 5)
   and `selfservice.allowed_return_urls` set to the page's own origin. Kratos binds its public
   and admin ports to its alias `kratos-admin` on a private network that only `fbx-api` joins (item 7); the
   front shares `fbx-api`'s network namespace, so it can open them too, as it can the chrony
   port, and is trusted for that the same way: it runs a fixed config, read-only, with no
   capabilities. The proxy accepts only `application/json`
   bodies to Kratos flows; any other content type, or a body that is not a JSON object, is
   refused 400 `body` and nothing reaches Kratos. It parses the body, re-serialises it, and
   forwards its own bytes, never the client's. The public answer to a failed sign-in is
   Kratos's own, unchanged. One code path serves an email that exists and one that does not;
   nothing in the proxy branches on whether the email exists.
4. **Cookies and CSRF.** Kratos's session cookie is `Secure`, `HttpOnly`, `SameSite=Lax` and
   host-only (in v26.2.0 Kratos sets `Secure` unless it runs with `--dev`, and only the
   one-machine stack does, item 5), and
   Kratos guards its own flows with its CSRF token. For `/v1`, the page gets a token from
   `GET /v1/session` (AAL2): `csrf` = lowercase hex HMAC-SHA256(server CSRF key, Kratos session
   id). It is answered with `Cache-Control: no-store` and no CORS headers, so no other origin
   can read it. Every `/v1` request authenticated by the cookie that changes anything must
   carry it as `X-CSRF-Token` and an `Origin` equal to the page's origin, else 403 `csrf`. A
   new session has a new id and so a new token. The CSRF key rotates by keeping the old key
   valid for one day. A request signed in by a session meets the per-address bucket before
   Kratos is asked, and `whoami` with a first session's account opening share one bound,
   `SIGN_IN_BOUND` (6 s); a request whose account is still opening when it runs out, or whose
   open cannot be written yet, is answered 503 `opening`. One open is in flight per identity:
   another first session for it meanwhile is answered 503 `opening` at once. The request itself
   then waits as a key-signed one does, so its worst answer time is `SIGN_IN_BOUND` plus the
   answer wait, as a key-signed request's is the key lookup and admission plus the answer wait.
   Both bounds, `SIGN_IN_BOUND` and the open's own wait (`ANSWER_WAIT`), are `SessionConfig`
   settings the server takes from `fbx-budget`. The session race tests set the open's wait to an
   hour (the concurrent one sets the sign-in bound to an hour too), stop the service clock and
   cut the archive bucket; once the open's record is in the journal they wait past the production
   bounds, and the open still ends only when the test mends the bucket (issue #67).
5. **Transport.** Everything is TLS except on one machine, where `fbx-api` listens only on the
   loopback interface, `serve.public.base_url` is `http://<host>/auth/`, Kratos runs with
   `--dev`, and so the cookie has no `Secure`. `fbx-api` refuses to start with plain HTTP on any
   other interface (built).
6. **The client's address** (built). On one machine the only trusted hop is the front on that
   machine, which reaches `fbx-api` over loopback and appends the peer it saw to
   `X-Forwarded-For`. A request from loopback takes the last entry of that header. One without
   the header is local, with the loopback address. A malformed entry is refused 401 `header`. A
   request from anywhere else cannot arrive, because `fbx-api` listens only on loopback. On AWS
   the only trusted hop is the load balancer, which appends the peer it saw to `X-Forwarded-For`.
   `fbx-api` takes the last entry of a request from the load balancer's ranges. A request from
   those ranges with a missing or malformed header is refused 400 `framing`. The header from any
   other peer is ignored. An address is kept in canonical form: IPv4 dotted decimal, IPv6 in RFC
   5952 form, an IPv4-mapped IPv6 address as its IPv4 address. Every limit and every remembered
   address is keyed by the address unit derived from that canonical address (Limits), not by
   the address itself (this part builds).
7. **Where Kratos runs** (this part builds). At milestone 2 Kratos runs only in the local compose
   stack, through the overlay `deploy/compose.identity.yaml`; the try host runs
   `deploy/compose.yaml` with its own overlay and never loads this one. It keeps spec 1b's
   key-command flow until spec 2 deploys Kratos there. `deploy/make-secrets.sh` writes Kratos's
   secrets on every host, so they sit unused on the try host until then. The overlay adds:
   - a `kratos` service from the pinned image above, hardened as the other services are, with
     its config and identity schema mounted read-only;
   - a `kratos` database role and database, made by a `kratos-database` job in the overlay the
     way the `databases` job makes `fbx_keys` (so the try host never gets the role), with
     CONNECT on `kratos` for that role alone (the `journal` and `identity` databases still give
     CONNECT to every role, as PostgreSQL does by default; table rights refuse them, and issue
     #54 narrows it), and a `kratos-migrate` job that runs
     `kratos migrate sql` once before `kratos` starts;
   - two internal networks, the only ones Kratos joins: `identity-store`, which it shares with
     PostgreSQL and the mail sink, and `identity-admin`, which only `kratos` and `exchange` (with
     the front in its namespace) join. Kratos binds both its ports to its alias
     `kratos-admin` on `identity-admin`, so nothing on `identity-store` can open them, and nothing publishes them;
   - Mailpit as the mail sink for the code emails, reachable by the developer on loopback;
   - `selfservice.methods.password.config.haveibeenpwned_enabled: false`: Kratos has no route
     to the internet, so the breach lookup only waits out its timeout (15 s a registration), and
     it would send a hash prefix of every new password outside; Kratos's other password checks
     (at least 8 characters, not like the email) stay;
   - `serve.public.base_url` set to `http://<host>/auth/` and Kratos run with `--dev` (one
     machine, item 5; `https://` and no `--dev` everywhere else), `selfservice.allowed_return_urls`
     set to the page's origin, and the session cookie `HttpOnly`, `SameSite=Lax`, host-only, and
     without `Secure` because of `--dev` (item 4);
   - `selfservice.flows.login.after.password.hooks` holding `require_verified_address`, no
     hook after registration, `selfservice.flows.settings.required_aal: highest_available`,
     `session.whoami.required_aal: highest_available`,
     `selfservice.flows.settings.privileged_session_max_age: 5m`,
     `selfservice.methods.totp.enabled: true`, `selfservice.flows.verification.enabled: true`,
     `selfservice.flows.verification.use: code`, `selfservice.flows.verification.lifespan: 45m`,
     and `courier.templates.verification_code.valid` pointed at a template that carries the
     code and no link (item 2);
   - the exchange's `/auth/` proxy pointed at Kratos's public port over `identity-admin`.

## Personal data and the journal

1. **Typed fields only** (Records 8). Every journaled field is a number, id, digest or name from
   a fixed list, and the decoder refuses any other field (it checks exact field sets). The only
   field a client chooses freely is the client order id, a number; the API documents that it
   must carry no personal data.
2. **Identity events are spec 2's.** Under record format 1 no identity event is journaled
   (`001a-record-format-1.md`, section 4): no login, logout, failed login, session, second factor
   or API key event. Keys live only in the key store (spec 1b, section 1). The writer journals
   what format 1 names and nothing more about a person: `account_opened`, the faucet credit
   (`faucet_credit`), orders and their outcomes, fills and balances. Spec 2 brings the identity
   record kinds, the capture triggers that journal every identity change, and the rebuild drill
   that restores an empty identity database from the journal. Until spec 2, the identity
   database is not rebuilt from the journal.
3. **After a region loss** (Records 3). The identity database is not in the journal, so a
   region-loss recovery does not restore it. To bound what a lost or stale identity database can
   let through, a region-loss recovery ends every session and suspends every API key that is
   `active` at the recovery point, and re-marks for this recovery every key still `suspended`
   from an earlier one. A key `revoked` at the recovery point stays revoked, since `revoked` is
   final. A key works again only after its account signs in and confirms it
   (`POST /v1/keys/{id}/confirm`). The sweep is keyed to the recovery's generation (API keys,
   item 1, **suspend**) and runs before the new generation is announced to clients. The recovery
   notice asks everyone who changed a password or revoked a key near the loss to do it again.
   This part builds the suspension and the confirm.

## Events and accounts

1. **Opening an account.** An account opens on its first AAL2 session, or on a key's first faucet
   claim (spec 1b, section 1). Either way the open is the writer's `account_opened` record, and
   the account is usable only once that record is in the bucket.
   - **From a session** (this part builds). The first time `fbx-api` sees an AAL2 session for an
     identity with no account row, it inserts `(identity id unique, random 128-bit account id,
     opening)` and asks the writer to open the account. When the open is written and its record
     is in the bucket, the row becomes `open`. A request from an identity whose row is `opening`
     waits for that, or gets 503 `opening`. Two racing first sessions are settled by the unique
     identity id.
   - **From a faucet claim** (built). Outside production, a claim from a key whose account is
     not open opens it first: the journal gets `account_opened`, then the faucet credit. A claim
     for an open account opens nothing (the engine answers the open `account_exists`, which
     writes no record, and the claim goes on). The claim is queued only once the open has an
     answer; a refused open refuses the claim with the same code. Both wait under the one answer
     wait.
2. **The faucet** exists outside production: in `local` and `certification` (spec 1 rule 16).
   `fbx-api` serves `POST /v1/faucet` only when `FBX_ENVIRONMENT` is not `production` (built).

## API keys

1. **States.** A key has an id (random 128-bit), the account, a scope (`read`, or `trade`, which
   includes read), optional IP ranges, its secret encrypted at rest, a last nonce, and a state:
   `creating`, `active`, `suspended` or `revoked` (built, `keys.rs`).
   - **create** (AAL2 session through the page; this part builds). Outside production the key
     is written `active` in one statement, as `fbx-exchange key create` does (`keys.rs`
     `create_active`), so a failure leaves no row or an active key, never one stuck in
     `creating`. The answer with the secret is sent once. If the answer is lost, the account
     revokes the key and makes another; the secret is never shown again. In production
     `POST /v1/keys` is refused 403 `environment`: a production key is written `creating` and
     becomes `active` only when its creation record is in the bucket, that record is spec 2's,
     and until spec 2 lands no production key is made.
   - **revoke**: `revoked`; it applies to every request not yet admitted (built for the command;
     the page route builds).
   - **suspend** (a region-loss recovery, for every key `active` at the recovery point and
     every key still `suspended` from an earlier recovery; a `revoked` key stays revoked):
     `suspended` (this part builds). The start runs the sweep when its generation began with a
     `region_loss_recovery` record, before it serves, and once per generation: one statement
     records `$gen` in `key_sweep` and, only if it was not there yet, runs `UPDATE api_key SET
     state = 'suspended', suspended_for = $gen WHERE state IN ('active', 'suspended') AND
     suspended_for IS DISTINCT FROM $gen`. A restart mid-recovery therefore suspends nothing,
     and a key made after the sweep, by the page or by `fbx-exchange key create`, belongs to the
     new generation and is never swept for it. A server whose writer has stopped (its lease
     gone) makes, revokes, clears and confirms no key (503 `stopped`), so no server from before
     a recovery writes a key after its sweep. A confirm sets `active` only for a key suspended
     for the current generation, so a confirm from before a later recovery changes nothing.
   - **confirm** (AAL2 session, a key that is `suspended`; any other state is refused 409 `state`): `active`,
     with `suspended_for` set to the current generation, so the sweep run again for the same
     recovery leaves it alone (this part builds). A confirm after a later recovery is a fresh
     AAL2 act for that recovery: a key suspended for G1 and never confirmed is re-marked G2 by
     G2's sweep, a confirm during G2 sets `suspended_for` to G2, and a restart mid-G2 leaves it
     `active`.
   - **remembered addresses** (this part builds). A key with no ranges remembers each address it
     is used from, as a `(key, address)` row, unique, up to 64 entries. The row is inserted only
     after the request is admitted (signature and nonce verified; "Signing a request", item 3),
     so an unsigned or replayed request from a new address leaves no row. An address is
     remembered as the **address unit** (Limits): an IPv4 address as itself, an IPv6 address as
     its /64, and one entry covers that /64. A request from a 65th address is refused 403
     `address`. `GET /v1/keys` lists each key's remembered addresses, and
     `DELETE /v1/keys/{id}/addresses` (AAL2) clears them, after which the key is served again
     from new addresses. A key with ranges remembers none; its ranges decide.
2. **The secret** is 32 random bytes, shown once as 64 lower-case hex, everywhere: the page, the
   key command and the vectors below. It is stored encrypted with AES-256-GCM under its own data
   key with the key id as associated data. The row keeps that data key wrapped by the master key,
   again with the key id as associated data (built, `keys.rs`). From milestone 3 the master key
   is an AWS KMS multi-Region key whose replicas only `fbx-api`'s role may use. On one machine
   it is 32 bytes, as 64 hex digits, in the file `FBX_MASTER_KEY_FILE` names (built). Rotating
   the master key re-wraps every row's data key. Request logs redact `FBX-Signature`, `Cookie`
   and `X-CSRF-Token`.

## Signing a request

Built, `signing.rs` and `http.rs`, except where marked.

1. A signed request carries exactly one each of `FBX-Key` (32 lowercase hex), `FBX-Generation`
   (the newest generation, 32 lowercase hex, as every answer's `generation` gives it),
   `FBX-Timestamp` (Unix milliseconds, decimal), `FBX-Nonce` (decimal, 1 to 2^53 − 1) and
   `FBX-Signature` (64 lowercase hex). The signed message is six fields joined by one line feed
   byte (0x0A), with none at the end. The fields are the generation, the timestamp as sent, the
   nonce as sent, and the method in upper case. Then the request target exactly as on the
   request line, and the lowercase hex SHA-256 of the body bytes as received (of nothing, for an
   empty body). The signature is
   HMAC-SHA256 with the 32-byte secret (decoded from its hex) over those bytes. A request signed
   for a generation that is not the newest is refused (401 `generation`). So no request signed
   before a recovery is accepted after it, whatever its timestamp or a restored nonce.
2. **A request target** must match `^/v1/[a-z0-9/_-]*(\?[a-z0-9_]+=[A-Za-z0-9_-]*(&[a-z0-9_]+=[A-Za-z0-9_-]*)*)?$`,
   with no query key twice. Nothing is percent-encoded, so there is nothing to decode and the
   router sees exactly the signed target. HTTP/1.1 and HTTP/2 are served. A request with both
   `Content-Length` and `Transfer-Encoding`, or any `Transfer-Encoding` on a signed request, is
   refused (400 `framing`) before routing. `Content-Length` values that disagree are an HTTP/1.1
   case only: the HTTP layer (hyper) answers 400 with no body, before `fbx-api` sees the request.
   Over HTTP/2 there is no such request to answer; the frame layer resets the stream with
   `PROTOCOL_ERROR`. Identical repeated `Content-Length` values are one value, as RFC 9112
   section 6.3 allows.
3. **Refusals, in this order:** 400 for a bad target or framing. Then 401 for a missing or
   repeated header, a generation that is not the newest, or a timestamp more than 5 seconds from
   the server's clock. Then 401 for an unknown key, or a signature that does not match (compared
   in constant time on the decoded 32 bytes). Then the **admission** step, one statement:
   `UPDATE api_key SET last_nonce = $n WHERE id = $k AND state = 'active' AND last_nonce < $n`.
   No row changed means 401 `nonce` (a replay, a stale nonce, or a key that is not active).
   Then 403 for a scope or address outside the key's. Admission is the moment a request counts;
   a revocation or a replay after it does not undo it. If the identity database cannot be
   reached, signed requests are refused (503 `unavailable`).
4. A client with requests in flight at once gives each a larger nonce; one refused for its
   nonce signs again with a new one.
5. **Test vectors.** Secret `000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f`
   (bytes 0 to 31), generation `6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071`, timestamp `1793869200000`:
   - nonce `1793869200000001`, `POST /v1/orders`, body
     `{"client_id":7,"side":"buy","price":10500000,"lots":10,"tif":"gtc"}` (SHA-256
     `2758400f5ebfbb3d5daea20907525e07bc3bfa04dd663852041b6840bdc2d328`): signature
     `1252049a923d4498ca93d69a64e31427ff1122d43f8fc11f15dd8c6ccaed3d64`;
   - nonce `1793869200000002`,
     `GET /v1/history?from_gen=6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071&from_seq=1&limit=100`, empty
     body: `91f21445ab91260b81c08b03ae166e8299fa23f93073ca7519afe60be18e36c9`.

## Limits

- **Per account** (built): 20 requests a second over all its keys and sessions together, as a
  token bucket in `fbx-api`; over it, 429 `rate`. A restart refills the bucket. It is taken after
  the signature checks and before the nonce is admitted, so a client over its limit costs no
  database write.
- **The address unit.** One unit keys every per-address limit and the remembered addresses: an
  IPv4 address as itself, an IPv6 address as its /64. The before-sign-in limits add a second,
  wider bucket per IPv6 /48 (an IPv4 address has only its own), since a home or mobile carrier
  hands out /64s by the thousand and a sign-in attacker rotates through them. Today `http.rs`
  has two token-bucket maps: `peers`, which `take_peer` keys on the full canonical `IpAddr`,
  and `rate`, keyed on the account id; both are capped at 100,000 entries with idle entries
  swept. This part changes the `peers` key to the address unit and leaves `rate` as it is.
- **Per address, before the key is looked up** (built; the address unit builds): 100 signed
  requests a second from one address unit, as a token bucket; over it, 429 `rate`. Requests
  with an unknown key or a bad signature cannot reach the key store faster than this.
- **Before sign-in** (this part builds): login submissions through the proxy are limited to 60 a
  minute per address unit (IPv4 address or IPv6 /64) and 600 a minute per IPv6 /48, counting
  every submission, and 5 a minute per identifier (keyed by an HMAC of the lower-cased
  identifier), counting failures only; the per-identifier count is the real bound, the address
  limits only keep one address from flooding Kratos. A **failure** is exactly Kratos's
  credentials-invalid answer on the password step, message id 4000006, or its wrong-TOTP answer
  on the TOTP step, message id 4000008 (`ErrorValidationTOTPVerifierWrong`); nothing else
  counts: not a flow refusal (410 expired flow, 400 CSRF), not the verified-address hook's
  `session_verified_address_required`, not a 429 from these limits, not an accepted submission. A TOTP failure counts
  against the session's identity id in place of the identifier, in the same table. When an
  identity's TOTP count trips (5 a minute), the proxy ends every session of that identity
  through the admin API (`DELETE /admin/identities/{id}/sessions`), so each lockout costs an
  attacker a fresh password login; the trade-off is in Open. Ending an identity's sessions
  touches Kratos sessions only: an API key is an `api_key` row admitted by the nonce statement
  ("Signing a request", item 3), so no maker's trading stops; and reaching the TOTP step needs
  the identity's password. The count is incremented after Kratos answers, so five submissions
  sent at once all reach Kratos and are all answered, and the sixth in that minute is refused;
  the minute is read from the server's injected clock, so a test advances it rather than waiting;
  the limit bounds the rate, not the burst. The per-identifier table is a bounded LRU of 10,000
  entries shared by identifiers and identity ids, each expiring one minute after its last
  failure; a full table evicts the least recently failed entry, which is never one under
  attack. Registration and verification submissions are limited to 10 a minute per address
  unit and 100 a minute per IPv6 /48. Over any of these, 429 `rate` without forwarding, the
  same for an email that exists and one that does not. The per-identifier count is a failure
  count, so an attacker who knows an email can still lock it for a minute; the trade-off is in
  Open, with the numbers.

## Endpoints

JSON under `/v1`. Numbers sent are integers from 0 to 2^53 − 1 (else 400 `range`). Numbers
returned are JSON integers, except amounts, which are decimal strings: the five balance fields,
fee reserves, volumes and curve totals. An order id is the journal sequence number of the record
that accepted it. Account and key ids are 32 lowercase hex. A **position** is
`{"gen": "<32 hex>", "seq": <n>}`.

In the Who column, `read` means a read or trade key, or an AAL2 session; `trade` means a trade
key, or an AAL2 session (whose writes carry `X-CSRF-Token`, Identity item 4).

| Method and path | Who | State | Request → answer |
| --- | --- | --- | --- |
| `GET /v1/markets` | anyone | built | → `{market, tick, lot, seal_interval_ms, taker_fee_micros, max_lots}`: `market` `"BTC/USDT"`, `tick` `"0.01"` and `lot` `"0.0001"` as strings; `seal_interval_ms`, `taker_fee_micros` and `max_lots` integers |
| `GET /v1/markets`, field `book_listed` | anyone | this part builds | the answer also carries `book_listed`: `{book, tick, lot, max_lots}`, the journal's listing (record format 1, section 5): `"BTC-USDT"`, `10000`, `10000`, `10000000` |
| `GET /v1/markets`, fields `reference`, `collar_percent`, `accepted` | anyone | plan 1zj builds | the answer also carries `reference`: `{price, time}`, the public reference price (rule 3 over the newest clear whose outcome is public under rule 13, else the feed; plan 1zj section 4.1) as a decimal string in USDT per BTC and the time it is from in RFC 3339 UTC with 6 decimal places, or `null` when there is none; `collar_percent`, the collar in force as a decimal string (`"10"`); and `accepted`: `{buy_max, sell_min}`, the highest buy and lowest sell price the collar accepts at that reference, decimal strings, or `null` with no reference; every answer, a refusal included, is `Cache-Control: no-store` |
| `GET /v1/chain` | anyone | this part builds | → `{generations: [{gen, parent}], newest, backup, latest: {position, hash}}` |
| `GET /v1/batches/{gen}/{seq}` | anyone | this part builds | → `{batch, result, price, volume, reason, curves: [[price, D, S]]}` |
| `GET /v1/trades?after_gen=&after_seq=&limit=` | anyone | this part builds | → `{trades: [{position, price, lots, time}], next}`, at most 1,000 |
| `GET /v1/session` | AAL2 session | this part builds | → `{account, csrf}` |
| `GET /v1/balance` | read | built | → `{usdt_available, usdt_reserved, btc_available, btc_reserved, fee_reserved}`, five decimal strings; BTC in satoshis, USDT in micro-USDT |
| `GET /v1/orders/open` | read | built | → `{orders: [{id, side, price, lots, tif, batch, seq, fee_reserved, queued: [...]}]}` |
| `GET /v1/history?from_gen=&from_seq=&limit=` | read | built; `fmt` builds | → `{entries: [{position, time, kind, fmt, body}], next}`, at most 1,000: only records whose account is the caller's, with `kind`, `fmt` and `body` exactly as the journal's lines have them |
| `POST /v1/orders` | trade | built | `{client_id, side, price, lots, tif}` → `{reply, order}` with `reply` `accepted` or `queued`; a rejection is 409 (below) |
| `POST /v1/orders/cancel-after` | a trade key with the `cancel_after` option, or the account's AAL2 session | built (plan 1zl X2) | `{timeout_ms, expect, op: {id, at}}` or `{resume: true, expect, op}` → `{arm, state, timeout_ms, deadline, lapse}`; item 6 |
| `PATCH /v1/orders/{id}` | trade | built | `{price, lots, expected}` → `{reply, order, new?}` with `reply` `modified`, `replaced` or `queued` |
| `DELETE /v1/orders/{id}` | trade | built | `{}` → `{reply, order}` with `reply` `cancelled` or `queued` |
| `DELETE /v1/orders` | trade | built | `{}` → `{cancelled: [...], queued: [...]}` |
| `POST /v1/faucet` | trade | built | → `{reply: "done"}`; outside production only (local and certification; rule 16); opens the account first if it is not open |
| `POST /v1/keys`, `GET /v1/keys`, `DELETE /v1/keys/{id}` | AAL2 session | this part builds | create (`{scope, ranges, cancel_after?}` → `{id, secret}`, once; in production 403 `environment`), list (`{keys: [{id, scope, ranges, state, addresses, cancel_after}]}`, `addresses` the remembered addresses, `[]` for a key with ranges), revoke (→ `{done: true}`); `POST /v1/keys/{id}/confirm` for a suspended key (→ `{done: true}`; any other state 409 `state`); `DELETE /v1/keys/{id}/addresses` clearing the remembered addresses (→ `{done: true}`); and `PUT /v1/keys/{id}/cancel-after` `{cancel_after}` giving or taking the item 6 option (→ `{id, cancel_after}`) |
| `/auth/…` | as the table above | this part builds | Kratos, its logout flow included |
| `GET /v1/status` | anyone, on every listener | plan 1zg slice 1 | 200 `{state: "serving", generation}` only while this process holds the lease and serves; otherwise 503 `{state, code, message, outcome}` with `state` `resuming`, `paused` or `stopped` (item 6) |
| `GET /v1/live` | anyone, on every listener | plan 1zg slice 1 | 200 `{state}` in every state: it says only that this process answers |

`reply` is one of `accepted`, `cancelled`, `modified`, `replaced`, `queued`, `done`. A rejected
request is an error answer (item 5): 409 with `code` = the engine's reject name, as the journal
names it, and `message`. The reject names are `no_reference`, `collar`, `too_large`, `zero_size`,
`funds`, `self_trade`, `too_many_open`, `unknown_account`, `account_exists`, `unknown_order`,
`already_filled`, `already_cancelled`, `already_expired`, `changed_by_fill`, `faucet_used`,
`outcome_pending`, and under rule version 2 `price_range` and `value_too_large` (record format 2,
section 9). `side` is `buy` or `sell`, `tif` is `gtc` or `ioc`. Every answer also carries
`watermark` and `generation`.

1. **Watermarks** (built). A write's watermark is the record it created, or for a repeated client
   order id the first request's record. A read's watermark is the last record applied to the
   state it read. An answer that touched no state (a refusal before the writer, `markets`)
   carries the last acknowledged position.
2. **Which answers wait for the bucket** (built). Every answer that reflects a record (trading
   writes, account reads, `history`, `trades`, `batches`) goes out only after the archive has
   acknowledged its watermark, and after a lease check (Records 3). The others do not wait. A
   write whose answer is still waiting when a records outage starts (below) is answered 503
   `records_unavailable_pending`. Its watermark is the last acknowledged position and it has no
   result, so it discloses nothing unacknowledged.
3. **Operations and lost answers.** A place has its client order id (rule 2): a repeated place
   returns the first request's answer and changes nothing. A modify, cancel or cancel-all has
   no such id yet. The `op` field a client would choose for one is a new record field, and
   adding a field is a format change under record format 1, section 2, so `op` journaling and
   `GET /v1/ops/{op}` are deferred to the record format that carries the `op` field. Until then
   a request carrying `op` is refused 400 `body`, so no repeat can act twice (built). A client
   that lost a modify, cancel or cancel-all answer, or got `records_unavailable_pending`, reads
   `GET /v1/orders/open` and its history to learn what happened; it must not resend a modify or
   cancel-all blind. A repeated faucet claim is 409 `faucet_used`. A key creation whose answer
   was lost is revoked and made again.
4. **History** (built, except `fmt`). An account's history is every record whose account is that
   account: its accepts, rejections, modifies, replacements, cancels, cancel-alls, and queued
   requests with their final answers. Also its fills with their fees, fee releases, expiries,
   balances, tie rotation changes, `account_opened` and faucet credits. Each of these records belongs to one
   account and holds only that account's own orders and amounts, so it is returned whole. Each
   entry carries `kind`, `fmt` and `body` exactly as the journal's lines have them. Records with
   no account (launch, listing, seals, outcomes, clock samples, snapshots) are public through
   `batches` and never in history. Entries are oldest first, whole records only. `next` is the
   position after the last one, in the generation of the record there (a recovery's, at a
   generation's end); a page with no entries has `next` `null`. A missing `from_gen` or
   `from_seq` is 400 `body`. A `from_gen` that is not the generation at `from_seq`, and that no
   region-loss recovery explains, is 400 `range`. A position off the active chain (a region-loss
   recovery orphaned it) is 409 `off_chain` with `recovery`, the recovery record's position,
   from which the client reads again (rule 15, "Reconciling"). Final answers to queued requests
   (rule 4) name `queued_at` and their order; there is no push in spec 1.
5. **Errors** are `{"code", "message", "watermark", "generation"}` (built). `code` is an engine
   reject name above (409) or one of the API's own: `target`, `framing`, `body` (a JSON body
   that is not the operation's shape, or a missing query field), `range` (400); `header`,
   `generation`, `timestamp`, `key`, `signature`, `nonce`, `session` (a request signed in by a
   cookie whose Kratos session is missing, inactive or unverified) (401); `scope`, `address`, `aal`
   (under `/auth/` a step-up answer also carries `flow`, the AAL2 login flow id, and Kratos's
   `Set-Cookie` from that flow; under `/v1` it carries neither, and the page steps up through
   `/auth/`), `csrf`, `environment` (key creation in production) (403);
   `not_found` (404); `off_chain`, `state` (a key confirmed that is not `suspended`), `held`,
   `arm_stale`, `timer_lapsed`, `not_held`, `op_conflict` (item 6) (409); `op_expired` (400); `rate` (429); `records_unavailable`,
   `records_unavailable_pending`, `opening`, `resuming` (the writer is still journaling the
   scheduled times it missed), `clock`, `stopped` (the writer has lost its lease and stopped), `unavailable` (503).
6. **Not serving right now** (plan 1zg slice 1). Every 503 carries `Retry-After` in whole
   seconds and, beside `code`, `outcome`: `not_applied` when the request surely changed
   nothing (`resuming`, `records_unavailable`, `clock`, `paused`), else `unknown` (`stopped`,
   `unavailable`, `records_unavailable_pending`, `opening`, `records`, and Caddy's 502
   `upstream_lost` for an exchange that did not answer). Caddy cannot tell a failed dial from a
   lost answer (plan 1zg, slice 1 spike), so every proxy error is `upstream_lost`; Caddy itself
   retries only a failed dial. A client:
   - retries a read after `Retry-After`, then backs off with jitter;
   - polls `GET /v1/status` while it waits, and on `serving` ends a 5xx's `Retry-After` wait
     (a 429's it keeps);
   - resends `POST /v1/orders` only with the same `client_id`, signed again with a fresh
     timestamp (`SIGNED_REQUEST_WINDOW`);
   - after an `unknown` modify, cancel or cancel-all, reads `GET /v1/orders/open` and its
     history first and never resends blind (item 3);
   - on a new generation reads `GET /v1/markets` again before it signs.
   `/auth/…` and `GET /v1/backup-position` answer 503 `stopped` once this process has lost its
   lease, as the other routes do.

6. **The cancel-after timer** (plan 1zl section 7.1; built). One timer per account, in the key
   store, not the journal. `timeout_ms` is 0 (disarm) or from `CANCEL_AFTER_MIN` (5,000) to
   `CANCEL_AFTER_MAX` (600,000), else 400 `range`; `expect` must be the timer's arm number,
   which rises with every change and every lapse (409 `arm_stale`, or `timer_lapsed` when a
   lapse took that arm; both carry `timer`). `op.id` is 32 hex and `op.at` the client's Unix
   milliseconds, within `OP_WINDOW` before and the signing window after now (else 400
   `op_expired`); the last `TIMER_OPS_KEPT` (16) operations of the account are kept, and a
   repeat with the same body returns the first answer (another body: 409 `op_conflict`). An
   arm is refused 503 `clock` while the clock is not trusted. When a timer is due, its account's
   places and modifies are refused 409 `held` and one ordinary `cancel_all` is journaled; the
   account stays held until a new arm or `resume` (409 `not_held` if it is not held); a disarm
   of a held timer is 409 `held`. A key without the option, or a read key, is 403 `scope`.
   The option is off by default; it is given at create (`cancel_after: true`, in the production
   form too) or by `PUT
   /v1/keys/{id}/cancel-after`, for any key that is not revoked, a production key included;
   giving it to a key without trade is 400 `permissions`, and a key of another account is 404
   `not_found`.

## The writer's new operations

The writer (`fbx-server`) gains clock samples and seal-skipped records (format 1 kinds) written by
the loop (built). Clock samples and seal-skipped records are each their own transaction. Every
record this part writes is a kind in record format 1, section 4's table, with that table's fields
and no other; this part adds no kind and no field. The `op` field and its first-answer state are
the record format's that carries `op` (Endpoints, item 3). The identity kinds and the writer's
`identity` operation are spec 2's.

## The server loop

`fbx-api` drives the writer from one task, one step at a time, using a monotonic clock for
durations and the synchronised clock for times (built):

1. **Clock** (Records 7): it reads chrony's tracking every minute and before every seal, and
   journals a clock sample every minute and whenever the state changes. An error above 1 ms or
   lost sync is a clock fault: new orders and modifies are refused (`clock`), and cancels and
   cancel-all are taken. Each scheduled seal is journaled as skipped (`clock`), and the on-call
   is paged. In tests a test clock stands in for chrony.
2. **Seals** (rule 1): at each scheduled time with no fault, it seals with the frozen reference
   (rule 3) and computes the outcome right after.
3. **Archive** (Records 3): every 250 ms and right after every outcome. When the oldest record
   not in the bucket is more than 5 seconds old by the monotonic clock, records are out. Every
   new request is refused (`records_unavailable`), each scheduled seal is journaled as skipped
   (`records`), the page shows "trading paused: records unavailable", and the on-call is paged.
   When the backlog is in the bucket, requests are taken again and the next scheduled time seals.
4. **Also:** the lease renewed once a third of it has passed; a snapshot every hour and at
   00:00 UTC (Records 6).

## Done when

1. Sign-up with email, password and TOTP works through the proxy in a real browser on one
   machine, driven by Playwright with a pinned Chromium, in the order register → verify with
   the code → AAL1 login → settings adds TOTP → login with `?aal=aal2`. Every row of the
   assurance table is checked by a direct request that bypasses the page. A flow submission
   whose body is not `application/json` is refused 400 `body` and nothing reaches Kratos. A
   registration answers with no session, and a login before the address is verified gets
   Kratos's 403 `session_verified_address_required` with a `continue_with` verification flow,
   and no session,
   while a wrong password for that identity gets 4000006, byte for byte the unknown-email
   answer; the first session is the login after verification. Once TOTP is enrolled, `whoami`
   and the settings flow `GET` from an AAL1 session answer 403 `aal` with `flow` and that
   flow's `Set-Cookie`, that flow completes with the TOTP code, and the session is then AAL2.
   The squatting case: a registration with a victim's email gets no session; the victim's
   email carries a code and no link, so there is nothing to click and the unrequested email
   verifies nothing; with the sweep's cutoff time injected one hour after the registration,
   one run deletes the squatter's identity, and the victim registers that email and signs in;
   the same run, with the identity verified between the sweep's read and its delete, leaves it
   in place. No test waits the hour. An AAL1 TOTP enrolment is accepted for an identity that
   has never had an AAL2 session and refused 403 `aal` for one that has had one. A settings
   submission removing an identity's last second factor is refused 403 `aal` from an AAL2
   privileged session, the factor stays, and the next sign-in still reaches AAL2 with it;
   removing one of two factors is accepted. Signing out at AAL1 and at AAL2 goes through
   Kratos's logout flow and ends the session.
2. An account opens once when two first sessions race and when `fbx-api` is killed at each step
   of provisioning; it is usable only after `account_opened` is in the bucket. A faucet claim
   from a key whose account is not open opens it once, then credits it; a second claim that day
   is 409 `faucet_used`.
3. The two test vectors verify; a request with each refusal (each target and framing rule, a
   reused nonce sent twice at once and again after a restart, a signature older than the newest
   generation's start) gets its code, and a `Content-Length` disagreement gets 400 from the
   HTTP layer with no body over HTTP/1.1 and a stream reset with `PROTOCOL_ERROR` over HTTP/2;
   a correct one succeeds. A modify, cancel or cancel-all carrying `op` is refused 400 `body`.
   The revocation race is tested by injecting the interleaving: a revocation committed before
   the admission statement makes the request 401 `nonce` and it acts not at all; one committed
   after the admission statement leaves the request admitted and acted on, and the next request
   on that key is 401 `nonce`.
4. A page-made key outside production is written `active` in one statement: a kill at each step
   leaves no row or an active key, never one stuck in `creating`. A revoked key is refused on
   the next request. A key with no ranges is served from each of its first 64 addresses and
   refused 403 `address` from the 65th; a request with a bad signature or a reused nonce from a
   new address leaves no address row; two IPv6 addresses in one /64 take one entry; `GET
   /v1/keys` lists the 64; `DELETE /v1/keys/{id}/addresses` clears them and the key is served
   from a new address again. `POST /v1/keys` in production is 403 `environment` and writes no
   row. After a region-loss recovery every `active` key is suspended and signs again only after
   its account confirms it; the sweep run a second time for the same recovery (a restart
   mid-recovery) leaves a key confirmed in between `active`. The two-recovery interleaving: a
   key suspended for G1 and never confirmed is still suspended after recovery G2, its
   `suspended_for` is G2; its account confirms it during G2; a restart mid-G2 runs G2's sweep
   again and the key stays `active`. A key revoked before the recovery point stays revoked and
   its confirmation is refused 409 `state`.
5. Every journal line decodes to its typed record under record format 1. The test collects every
   email, password, TOTP secret, client address and API secret it used, then compares every
   string-valued field of every line against that list; none matches. TOTP codes are not
   searched (a six-digit code is a number any amount could equal).
6. A failed sign-in's answer is Kratos's own and identical for an email that exists and one that
   does not. The test shows one code path serves both: a counting double stands in for the
   Kratos admin client and for the identity tables, and the test asserts zero admin-API calls
   and zero identity reads on the password step, for a known email and for an unknown one alike.
   There is no timing test. The before-sign-in limit refuses both the same way. Five wrong
   passwords for one identifier sent at once all reach Kratos and get their five answers, and
   the sixth login submission for that identifier in the minute is 429 `rate`; the test then
   advances the server's injected clock past the minute and the next submission reaches Kratos; five wrong TOTP
   codes (message 4000008) for one identity end every session of that identity and the next
   TOTP submission has no session to use, while a signed request on that identity's API key
   is still admitted; an expired flow (410), a CSRF refusal (400) and the verified-address
   answer (`session_verified_address_required`) count nothing; two IPv6 addresses in one /64 share the before-sign-in unit
   bucket and the per-address request bucket, and two in one /48 but different /64s share only
   the /48 bucket (the 61st login submission from one /64 and the 601st from one /48 are 429
   `rate`).
7. A history read by one account never returns another account's record, and each entry's
   `fmt` is its record's.
8. Place, modify, cancel and cancel-all return the watermark of the record each created. No
   answer is sent before its watermark is in the bucket. An outage started while an answer waits
   gives `records_unavailable_pending`.
9. Against a test clock, the loop seals on schedule, archives every 250 ms, and snapshots on the
   hour and at 00:00. It refuses orders but takes cancels in a clock fault, and enters and
   leaves a records outage at 5 seconds with skipped seals journaled. `history` pages with no
   gaps or repeats while writes continue, and answers `off_chain` for a position a recovery
   orphaned. A missing `from_gen` is 400 `body`, and a `from_gen` no recovery explains is 400
   `range`.
10. `/v1/markets` carries `book_listed` equal to the journal's `book_listed` record's `book`,
   `tick`, `lot` and `max_lots`; `/v1/balance` returns five decimal strings, BTC in satoshis and
   USDT in micro-USDT, that match the journal's balance records.

## Open

- Decision for Rahul, recommended: key-store writes (a key made, revoked, cleared or confirmed,
  and the recovery's sweep) are fenced by the writer's lease only when they start, not at
  commit, because the identity database and the journal are separate (issue #73). A server
  that loses its lease in the middle of such a write during a region-loss recovery could commit
  it after the new generation's sweep. Recommended until the recovery tooling exists
  (milestone 3): the recovery procedure confirms every old-region server is down before the new
  region starts, and #73 then fences the key store with its own copy of the generation chain.

- Decision for Rahul, recommended: an identity that has never had an AAL2 session may add TOTP
  at AAL1 at any time, with no age window, since it owns nothing yet; once it has had an AAL2
  session, adding a factor needs AAL2.
- Decision for Rahul, recommended: a key with no ranges remembers at most 64 addresses, a row
  inserted only after the request is admitted, IPv6 as its /64; the 65th is 403 `address`;
  `GET /v1/keys` lists them and `DELETE /v1/keys/{id}/addresses` (AAL2) clears them. The cost:
  a roaming mobile user, whose carrier hands out a new address or /64 on every cell change, may
  reach 64 in a day and is then refused until an AAL2 sign-in clears the list. The alternative:
  each remembered address expires 24 hours after the key was last used from it, so a roaming
  key never fills and the list bounds concurrent addresses, not addresses ever seen.
- Decision for Rahul, recommended: one address unit, IPv4 as the address and IPv6 as its /64,
  keys the per-address request limit and the remembered addresses; the before-sign-in limits
  add a second bucket per IPv6 /48. This changes the per-address bucket, which today
  `take_peer` keys on the full address, so one IPv6 host could today rotate through its /64 for
  free.
- Decision for Rahul, recommended: before-sign-in limits of 60 login submissions a minute per
  IPv4 address or IPv6 /64 and 600 a minute per IPv6 /48, and 10 registration or verification
  submissions a minute per IPv4 address or /64 and 100 a minute per /48; the per-identifier 5
  failures a minute stays the real bound, and it counts failures only, so a user who signs in
  correctly is never locked by their own traffic. The reasoning: an office or a carrier's NAT
  puts hundreds of people behind one IPv4 address, and a carrier hands one /48 to a whole
  region of /64s, so a tight address limit would lock out a building or a town while the
  per-identifier count already stops a guess at five a minute; the address limits only keep
  one source from flooding Kratos. The trade-off of counting failures only: an attacker who
  knows an email can still lock it for a minute with five failures; the per-address limits
  and Kratos's own answer bound what that costs. The alternative: 10 a minute per unit for
  login too, which a shared office address would hit at the start of a working day.
- Decision for Rahul, recommended: no session until the email address is verified
  (`require_verified_address` as the after-login hook of the password method, no session hook
  after registration; every later login method adds the hook); the verification email carries
  a code and no link, the code lives 45 minutes, and a code may be resent at any time while
  the identity exists. The cost: a new
  user cannot act until their email arrives.
- Decision for Rahul, recommended: an identity still unverified one hour after its creation is
  deleted by a sweep that re-reads it right before the delete and skips one verified meanwhile,
  so a squatted address is free again within the hour and no password set at registration
  survives it. The cost: an email that arrives after the hour sends its reader back to
  register.
- Decision for Rahul, recommended: when an identity's TOTP failures trip (5 a minute), the proxy
  ends every session of that identity through the admin API, so each lockout costs an attacker
  a fresh password login; the count is keyed by identity id and shares the 10,000-entry LRU.
  Ending the sessions touches Kratos sessions only: an API key is an `api_key` row admitted by
  the nonce statement, so no maker's trading stops; and reaching the TOTP step needs the
  identity's password. The cost: someone holding a stolen password can log the owner out every
  minute by failing TOTP five times. The alternative, counting per session, would let the
  attacker open a new session per five guesses and brute-force TOTP at the password limit's
  pace.
- Decision for Rahul, recommended: `op` journaling and `GET /v1/ops/{op}` are deferred to the
  record format that carries the `op` field, since adding a field is a format change under
  format 1, section 2; until then a request carrying `op` stays refused 400 `body`.

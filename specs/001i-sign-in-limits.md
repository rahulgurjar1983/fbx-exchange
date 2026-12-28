# Spec 1i: the sign-in limits on the `/auth/` proxy

Status: draft 5, 2026-11-10, for issue #66, after four Codex rounds (round 1: 10 findings, 8
taken, 2 answered below; round 2: 6 findings, all taken, the design made fail-closed; round 3:
1 finding, taken; round 4: 2, taken). It builds what spec 1 part 2 already decided ("Limits", the address unit and
"Before sign-in"; "Done when" 6), and pins how the proxy learns the identity behind a TOTP step,
which spec 1 part 2 assumed Kratos would say. No market rule changes.

## Why

The `/auth/` proxy (#56) forwards every login, registration and verification submission to Kratos
with no limit. Spec 1 part 2 limits them before any environment beyond `local` serves `/auth/`.

## What Kratos v26.2.0 answers (spike, 2026-11-10, against the pinned image)

Run with the local stack (`check/kratos_flows.py`'s set-up, then direct calls):

1. A wrong password answers 400 with message id 4000006 in `ui.messages` (already in
   `check/kratos_flows.py`); a wrong TOTP code on the AAL2 login flow answers 400 with 4000008.
2. A correct password for an identity without TOTP answers 200 with the session, its identity
   included. Once TOTP is enrolled, a correct password answers 422
   `browser_location_change_required` and sets the AAL1 session cookie, naming no identity.
3. With that AAL1 cookie, Kratos's own `GET /sessions/whoami` and `GET /sessions` answer 403
   `session_aal2_required`, naming no identity, and the AAL2 login flow (`GET
   /self-service/login/flows?id=`) carries only `csrf_token`, `totp_code` and the method: no
   identifier and no identity. So the proxy cannot learn the identity at the TOTP step.
4. The admin API's `GET /admin/identities?credentials_identifier=<email>` finds the identity
   whatever the email's case. `DELETE /admin/identities/{id}/sessions` answers 204; after it the
   AAL1 cookie's whoami is 401 and a TOTP submission on the flow is 401 `session_aal1_required`.

## 1. The address unit

- The unit of an address is an IPv4 address itself and an IPv6 address's /64; the wide unit is an
  IPv6 address's /48 (an IPv4 address has none). Addresses are canonical first, so an
  IPv4-mapped IPv6 address is its IPv4 address.
- `/v1`'s per-address bucket (`peers`, `take_peer`) keys on the unit, so one IPv6 host no longer
  rotates through its /64 for free.
- The proxy finds the client address with the same trusted-hop rule as `/v1` (the last
  `X-Forwarded-For` entry from the trusted hop, else the peer). One function serves both.

## 2. What the proxy counts

Every limit's time is read from the proxy's clock (`tokio::time::Instant`), which a test pauses
and advances.

- **A login submission** (`POST /auth/self-service/login`) names exactly one method, as a
  settings submission does: `password` with only `identifier`, `password` and `csrf_token`, or
  `totp` with only `totp_code` and `csrf_token`, every key in lower case. Anything else is 400
  `body` and reaches nothing, so no submission reaches Kratos unclassified.
- **Before a login submission is forwarded:**
  - The address buckets: 60 per unit and 600 per wide unit, as token buckets that refill that many
    a minute (the same model as `/v1`'s 100-a-second per-address bucket). Every submission takes
    one from each that applies; over either, 429 `rate`, and nothing reaches Kratos.
  - A password submission is keyed by HMAC-SHA256 of its lower-cased `identifier`, under a 32-byte
    key the proxy draws from the operating system at start. A TOTP submission is keyed by the
    identity id the proxy remembers for its `ory_kratos_session` cookie (below); with none
    remembered it is 401 `session` ("sign in again") and reaches nothing.
  - A key may have at most 5 failures plus submissions in flight. Below that, the submission is
    counted in flight and forwarded; at it, 429 `rate`, and nothing reaches Kratos. So five
    submissions sent at once all reach Kratos and get their answers, and a sixth, at once or
    later in the minute, is refused (spec 1 part 2), however long Kratos takes to answer.
  - A TOTP submission for an identity that is locked out (below) is 429 `rate` and reaches
    nothing, until its sessions are ended, whatever its failure count says.
  - The forwarded submission and its accounting run as their own task, which holds the in-flight
    slot until Kratos answers or the proxy's own `KRATOS_BOUND` on each call to Kratos ends it; a client that
    disconnects or times out does not end it. A call that ends with no answer counts as a
    failure, since Kratos may have checked the guess.
- **After Kratos answers a login submission**, its in-flight count ends, and:
  - A failure is exactly Kratos's 400 carrying 4000006 for a password submission, or 4000008 for
    a TOTP submission, in `ui.messages` or any node's messages. It adds one failure to its key and
    sets the key's expiry to one minute after it. Nothing else counts: not a 410 expired flow,
    not a 400 without those ids (a CSRF refusal), not 403 `session_verified_address_required`,
    not a 429 of these limits, not an accepted submission. With open sign-up, over an
    emailed-code limit (spec 1zu 10.6) a wrong password still counts, and is answered 429
    `sign_in_code_rate`.
  - A password submission answered 200 with a session and a new `ory_kratos_session` cookie: the
    proxy remembers HMAC-SHA256 of the cookie's value → the session's identity id from that
    answer. Answered 422 `browser_location_change_required` with a new cookie: one admin lookup,
    `GET /admin/identities?credentials_identifier=`, inside the same `KRATOS_BOUND`; exactly one
    identity is remembered for the cookie, and the 422 goes back. No identity, several, or no
    answer: 503 `unavailable`, and the client signs in again. These are the only answers that
    cause an admin call, so a failed sign-in makes none, for an email that exists and one that
    does not alike (spec 1 part 2, "Done when" 6).
  - The TOTP failure that brings an identity to 5, whether Kratos's 4000008 or a call with no
    answer, marks it **locked out**: its reserved pending slot becomes the lockout in the same
    step, and Kratos's answer (or 503 `unavailable`) goes back at once. Ending its sessions (`DELETE /admin/identities/{id}/sessions`) runs apart from
    the request: tried at once, then every `KRATOS_BOUND` until Kratos answers 204 (or 404: no such
    identity, so no session); only then does the lockout end. Until then every TOTP submission for that identity is refused, however long
    that takes and whatever happens to the failure count meanwhile.
- **Registration and verification submissions** (`POST /auth/self-service/registration`,
  `POST /auth/self-service/verification`): 10 per unit and 100 per wide unit, as token buckets
  refilling that many a minute, every submission counting. Over either: 429 `rate`, nothing
  forwarded.
- Every 429 of these limits is the same answer, `{"code":"rate","message":"too many sign-in
  attempts; wait a minute"}` with `Cache-Control: no-store`, for an email that exists and one that
  does not.

## 3. The tables

All in memory, empty after a restart (as the per-account bucket), each bounded, every number a
constant added to `crates/fbx-budget`.

- **Failures:** 100,000 keys, shared by identifier keys and identity ids; a key holds its
  failures, its in-flight count and its expiry. A key with an unexpired failure or a submission
  in flight is never evicted. When the table holds no expired key to replace, a submission for a
  new key is 429 `rate` and reaches nothing: the table fails closed. Filling it takes 100,000
  keys with a failure in the last minute or a submission in flight, past the address limits; the
  refusals last as long as the flood keeps it full.
- **Address buckets:** per unit and per wide unit, `governor`'s keyed GCRA buckets (a burst of
  the minute's limit, refilled over the minute), on tokio's clock; at most 100,000 keys each,
  idle ones swept. A table still full after its sweep refuses every address, known or new, until
  idle ones go: `governor` cannot tell a known address from a new one without adding it. This
  fails closed, as the other tables do. Every check and its insert run under the tables' one
  lock, so racing submissions cannot take a table past its bound. The unit is checked first; a
  submission the wide unit refuses has still spent its unit's token.
- **Remembered identities:** 100,000 cookie keys, each kept for the Kratos session's lifespan,
  24 hours, which `deploy/kratos/kratos.yml` states as `session.lifespan` and a test compares
  with the budget constant; at most 8 per identity (a ninth replaces that identity's oldest). When full, the
  oldest entry goes. To evict another user's entry, an attacker needs 100,000 sign-ins, at 8 per
  identity of their own: 12,500 accounts with verified email addresses.
- **Lockouts pending:** at most 10,000 slots, each an identity whose sessions are still to be
  ended or a TOTP submission in flight. Every TOTP submission takes a slot before it is
  forwarded; the slot becomes that identity's lockout if the answer locks it out, and is freed
  otherwise. With no free slot, a TOTP submission is 429 `rate`: the table fails closed and no
  lockout is ever dropped. It fills either through an admin API outage during thousands of
  lockouts, or with Kratos healthy through 10,000 TOTP submissions in flight at once; since a
  key admits at most 5 in flight and each needs a remembered session, that takes 2,000
  identities with verified email addresses and correct passwords, past the address limits.
- After a restart the tables are empty: a lockout whose delete had not yet succeeded is lost, and
  so is every remembered identity, so every AAL1 session waiting for its TOTP step signs in again
  with its password (401 `session`). A restart is the operator's act, not a client's.

## Build or buy

Searched 2026-11-10 (the Claude Doc's "Build or buy" tab has the links):

- **Address buckets: `governor`** (a widely used keyed rate limiter) replaces our own token
  buckets; the one change is that a full table refuses known addresses too (above). `/v1`'s
  per-address buckets stay ours: there a full table must keep serving known addresses, or a flood
  of new ones would stop all trading. Caddy's `caddy-ratelimit` was not used: the limits key on the address unit and
  answer with this API's own refusal.
- **Per-identifier failures: ours, for now.** Kratos's own brute-force protection
  (`selfservice.flows.login.brute_force_protection`, a delay per identifier and per address)
  shipped on Ory Network and the Enterprise License in v26.4.6 and is due in the next open-source
  release; we run the open-source v26.2.0. Once it is there, Kratos's protection replaces the
  password-step counter. It has no lockout and does not cover TOTP, so the TOTP lockout stays.
- **Remembered identities and the failure table: ours.** `moka` (a bounded cache with
  time-to-live) expires entries on its own clock, which a paused test cannot drive, and evicts
  by its own policy; the failure table must refuse new keys when full, which an evicting cache
  cannot do.

## Done when

All against an in-memory Kratos under a paused clock, except the last.

1. Five wrong passwords for one identifier sent at once, with Kratos holding every answer until
   all five arrive, all reach Kratos and get their answers; a sixth sent while they are held is
   429 and reaches nothing; a sixth sent after them in the minute is 429 too; after the clock
   moves past the minute, the next reaches Kratos. An unknown email is refused the same way.
   `A@x.test` and `a@x.test` share one count.
2. Five each of a 410, a 400 without 4000006 and a 403 `session_verified_address_required` count
   nothing: a sixth wrong password still reaches Kratos. After five failures and the limit's
   429s, moving the clock past one minute from the last failure lets the next submission reach
   Kratos, so a 429 does not extend the count.
3. A failed password submission causes no admin call. A 200 remembers the cookie with no admin
   call; a 422 causes one lookup and remembers the cookie; a lookup with no identity, two, or no
   answer within the bound is 503 `unavailable`. A login body with an unknown method, two
   methods' fields or an extra field is 400 `body` and reaches nothing.
4. Five wrong TOTP codes for one identity: the fifth's 400 comes back with no wait, the in-memory
   Kratos then gets `DELETE /admin/identities/{id}/sessions` and ends that identity's sessions
   (its whoami is 401 after); the sixth TOTP submission is 429 and reaches nothing. With the
   delete failing, it is retried every `KRATOS_BOUND` until it succeeds, past the failures'
   expiry, and every TOTP submission for that identity meanwhile is 429, even after the failures
   expire. A fifth TOTP call that Kratos never answers locks the identity out the same way. The proxy's only admin calls are the lookup and the delete. With the pending table
   full, every TOTP submission is 429; with one slot left and two TOTP submissions for two
   identities at once, the second is 429, and when the first ends without a lockout its slot is
   free again. A full failure table made only of submissions in flight refuses a new key too.
5. A TOTP submission with a cookie the proxy remembers no identity for is 401 `session` and
   reaches nothing. A session made by a 200 password login before TOTP was enrolled keeps its
   remembered identity for a later TOTP step, and a cookie remembered 23 hours ago still keeps
   its identity. A client that disconnects while its submission is with Kratos leaves the slot
   held until Kratos answers, and a submission Kratos never answers counts as a failure.
6. From one /64, 60 login submissions sent at once pass and the 61st is 429, and so is one from a
   second address in that /64; a third address in the same /48 but another /64 still passes, and
   the 601st at once from the /48 is 429. The 11th registration or verification submission at
   once from a unit and the 101st from a /48 are 429. In a full table no unexpired key is
   evicted, and a new key is 429 until one expires.
7. Through the real server over loopback with `X-Forwarded-For` (the trusted hop is loopback),
   two IPv6 addresses in one /64 share `/v1`'s per-address bucket and two in different /64s do
   not; and after a TOTP lockout through the proxy, a signed request on that identity's API key
   is still admitted.

## Answered, not changed (Codex round 1)

- "60 a minute" admits more than 60 in a rolling minute: as decided, the address limits are token
  buckets, the model `/v1`'s per-address limit already uses, so 60 at once and 60 a minute
  sustained; the per-identifier failures, not the address buckets, bound guessing (spec 1 part 2).
- (Round 2 asked for the API-key check after all; Done when 7 now has it.)

## Open

- Decision for Rahul, recommended: the tables fail closed. The failure table (100,000 keys)
  refuses new keys while it is full, where spec 1 part 2 said 10,000 keys evicting the least
  recently failed; submissions in flight count against a key's 5 and hold its entry; a call
  Kratos never answers counts as a failure; and the pending-lockout table refuses TOTP
  submissions while full. Eviction or not counting would let an attacker push a targeted key out,
  or hold guesses open, and guess more than 5 a minute. The cost is availability: a flood of
  100,000 keys, kept up, refuses every new sign-in for as long as it lasts; 2,000 attacker-owned
  verified accounts submitting TOTP together refuse every TOTP step meanwhile; a Kratos that stops
  answering costs a user one counted failure per lost call.

- Decision for Rahul, recommended: the proxy learns the identity at the password step (from a
  200's session, or by one admin lookup on a 422), because Kratos names no identity at the TOTP
  step (spike, item 3). The cost: a proxy restart between the password and TOTP steps makes the
  user sign in again with their password (401 `session`). The alternative, counting TOTP failures
  per session cookie, lets someone who holds the password open a new session per five guesses,
  which spec 1 part 2 already rejected.

## Verify

| Claim | Command | Pass |
|---|---|---|
| Done when 1 to 6 | `cargo test --locked -p fbx-api --test sign_in --lib` | `20 passed` and `6 passed`, exit 0 |
| Done when 7 | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test http -- two_addresses_in_one_64 api_key_is_admitted_after` | `2 passed`, exit 0 |

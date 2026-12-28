# Spec 1h: the web page

Status: draft 4, 2026-11-10, after Codex review rounds 1 (10 findings), 2 (9) and 3 (5), all
taken. It details spec 1's "Who uses it" (a retail trader signs up on the web page with email,
password and a second factor and trades there; a market maker creates a signed API key on the
same page) and the page that spec 1 part 2 (`001-api-and-accounts.md`) builds its `/auth/` proxy
and `GET /v1/session` for. It changes no market rule.

It is built in three phases, each when its routes exist:

- **Phase 1, sign up and trade:** routes built today, plus two small API changes it names.
- **Phase 2, API keys:** the `/v1/keys` routes spec 1 part 2 lists as "this part builds".
- **Phase 3, market data:** routes not yet specified (a next-seal status, batch discovery,
  `/v1/batches`, `/v1/trades`, `/v1/chain`); it gets its own spec, 1h part 2, with them.

The page is spec 1's page, and may leave the local stack, only when phase 3 is done (Open 4).

## What this adds

One page, served by the stack's front (Caddy) from `deploy/front/site/`. It talks only to its own
origin: `/auth/` for Kratos's flows and `/v1` for the exchange, both through the front. Until
phase 3 it runs in the local stack only, beside Kratos (spec 1 part 2, identity item 7).

- **Plain files, no build step.** `index.html`, `app.js` and `app.css`; no framework, package
  manager or third-party script.
- **Headers on the page's own files:** `Content-Security-Policy: default-src 'self';
  frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'`,
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` (three headers). The page has
  no inline script or style.
- **Text only.** Everything that comes from a server (Kratos's messages and field labels, error
  messages, order, history, key and market data) is put into the page as text (`textContent`),
  never as HTML or into an attribute that loads anything. A flow's `ui.action` is never followed:
  the page builds every request URL itself from a fixed list of routes and the flow id, after
  checking the id is a UUID.
- **Secrets in the browser.** The session cookie is `HttpOnly`; the page never reads it. Nothing
  is written to `localStorage`, `sessionStorage` or `IndexedDB`, and nothing secret is written to
  the console.
- **Writes carry the CSRF token.** The token from `GET /v1/session` lives in memory only, is
  fetched again after every sign-in and every page load, and is sent as `X-CSRF-Token` on every
  `/v1` write (`POST`, `PUT`, `PATCH`, `DELETE`). The browser sends the page's own `Origin`, which
  the API checks against the configured origin (spec 1 part 2, sessions). Kratos's own flow CSRF
  token is read from the flow's `csrf_token` node and sent in each flow submission.

## API changes phase 1 needs

1. **No caching of signed-in answers.** Every `/v1` answer to a request with a session or key,
   and every `/auth/` answer (already so, #56), carries `Cache-Control: no-store`. Today `/v1`
   sets it only on `GET /v1/session`.
2. **Where an account's history starts.** `GET /v1/session` also answers `opened`: `{gen, seq}`,
   the position of the account's `account_opened` record, so a page can read the account's whole
   history from its first record.

Both are tested in `crates/fbx-api/tests/` with the rest of the API, test first.

## Phase 1: screens

The page shows one screen at a time, chosen by its state, not by the URL. Kratos's browser flows
are requested with `Accept: application/json` and submitted as JSON, with the flow's CSRF field.

1. **Sign up.** Email and password: a registration flow, submitted. Kratos answers with no
   session (spec 1 part 2, identity item 2). The page asks for the emailed code and submits it to
   the verification flow named in the answer's `continue_with`. If none is named, or that flow has
   expired, it starts a new verification flow and submits it twice, as `check/kratos_flows.py`
   does: `{method: "code", email}` to send a code, then `{method: "code", code}`. "Send a new
   code" repeats the first submission. Then it goes to Sign in.
   - The proxy's 403 `invite` (an address the invite list does not hold, spec 1l): "Sign-up is by
     invitation, and this address cannot sign up. Check that you typed the exact address you were
     invited with. To ask for an invitation, use Send feedback on the sign-in page." It is the same words for any address the list does not hold, registered or
     not: the 403 says only that the list does not hold the address (spec 1l), and a registered
     address taken off the list gets the same 403. A listed address that is already registered
     still gets Kratos's own 400 message, as before. The outage words ("the exchange is not answering") stay for a
     503, a lost answer and a status the page does not expect.
2. **Sign in.** Email and password: a login flow, submitted.
   - Kratos 200 with an AAL1 session, for an identity with no second factor: go to Second factor.
   - Kratos 422 `browser_location_change_required` naming the AAL2 login: start that flow
     (`/auth/self-service/login/browser?aal=aal2`) and ask for the TOTP code.
   - The proxy's 403 `aal` with `flow` (from `whoami` or a settings read): fetch that flow by id and
     ask for the TOTP code.
   - 403 `session_verified_address_required`: go to the code screen with the flow Kratos names.
   - 400 with Kratos's messages: show them as text and stay.
3. **Second factor.** From an AAL1 session with no TOTP: a settings flow; the page shows the TOTP
   secret from its `totp_secret_key` node as text the user can type into an authenticator app,
   and beside it a QR code of the standard key URI,
   `otpauth://totp/FBX:<email>?secret=<secret>&issuer=FBX` (Kratos's issuer, `kratos.yml`
   `totp.config.issuer`; the email from the flow's identity), drawn as an SVG by the page itself
   with the vendored, hash-pinned `vendor/qrcode.js` (spec 1zc section 6; no new library). On a
   phone's width the same URI is also a link, "Open in my authenticator app", and a Copy key
   button copies the secret (changed 2026-12-29, Open 1). Kratos's own `totp_qr` image is not used (a `data:` image the CSP
   refuses). The secret stays in the page: no request carries it, and nothing stores it (Open 1).
   The user enrols with a first code; the session is then AAL2 and the page goes to Trading.
4. **Trading** (AAL2 only). On entry the page reads `GET /v1/session` (account, CSRF token,
   `opened`), `GET /v1/markets`, `GET /v1/balance`, `GET /v1/orders/open` and the history. It
   reads balance, open orders and history again after every write and every `seal_interval_ms`,
   so fills and released reserves show without a write.
   - **Market terms:** tick, lot, the flat fee, and "a seal every N seconds" with N the
     `seal_interval_ms` the server reports, in seconds (500 is "0.5 seconds", 1000 "1 second").
     The page reads at that interval, but never more often than once a second. No next-seal time
     and no sealed state until phase 3.
   - **Balances:** available and reserved, USDT to 6 decimal places and BTC to 8, by placing the
     decimal point in the decimal string the API returns.
   - **Order form:** side, price, size, GTC or IOC. Beside it, in words: "everyone in a batch gets
     one price; when resting orders fill, a buyer pays up to their limit, so treat your limit as
     the price you will pay" (spec 1 rule 9), and "arriving first in a batch earns no better
     price; speed still matters for getting in before the seal and for reacting to outside
     prices" (spec 1, the claim we test). Beside it, a price panel (plan 1zj section 5): the
     reference price and its time "as last published", or "none published"; for the chosen side
     the lowest sell or highest buy price accepted at the last published reference, from
     `/v1/markets` `accepted`, never a band the page computes; the available balance of the asset
     the order spends and the largest size every market limit allows at the typed price; and a
     note when a buy is below every sell the band accepts, or a sell above every buy. Before
     sending, a price outside the limits or `accepted`, a value over the limit or a size over the
     available balance, read under `BALANCE_FRESH_MS` ago, shows "not sent yet: " with the
     refusal's sentence and a "Send anyway" button that sends the order unchanged; the server
     stays the authority.
   - **Client order ids.** Each order the user submits gets a new `client_id`: a random integer
     from 1 to 2^53 − 1 from `crypto.getRandomValues`, kept in memory with the order's fields until
     its outcome is known. A retry of that order sends the same id and the same fields. A repeated
     id returns the first order's answer (spec 1 rule 2), and that answer (`{reply, order}`) does
     not say which order it was, so the page avoids repeats instead: it keeps every `client_id`
     named in the history it has read, and draws again while the id it drew is one of them. An id
     another client of the same account used and the page has not read yet can still repeat; at
     one in 2^53 per order, the page does not guard it further. After a reload the ids are gone,
     so the page offers no retry.
   - **Finding a place's outcome.** The page finds the history's acceptance or rejection record
     whose `client_id` it sent; an acceptance names the exchange's order id, which open orders,
     fills, cancels, expiries and replacements name, so the page follows the order from there.
     (Open orders carry no `client_id`: the engine keeps it only in each account's answers, and
     an index from order to client id would be a change to its state.)
   - **Open orders** (`GET /v1/orders/open`): each with its side, price, remaining size, time in
     force, `batch` and `seq` as the API returns them, its queued requests, and its fee reserve; a
     cancel button each, and cancel all. A cancel answered `queued` shows "cancel queued: it
     applies after this batch's outcome, unless the outcome fills the order".
   - **History** (`GET /v1/history`): the page reads from `opened` forward, page by page, and
     shows the entries newest first, at most the latest 1,000. It keeps the cursor: each page's
     `next` when it is not null; a page with `next` null leaves the cursor where it was, and the
     next poll reads from there. Entries are kept by position, so one read twice shows once.
     Fills show price, size and fee. A `409 off_chain` (a region-loss recovery; it cannot happen in
     the one-region local stack) makes the page drop every entry and every retry id and read
     session, balance, open orders and history again from `opened`.
   - **Faucet** where the market has one (local and certification).
5. **Lost answers.** A write whose answer is lost (a network error, a timeout, or 503
   `records_unavailable_pending`) is shown as "outcome unknown"; the page then reads open orders
   and history to learn what happened. For a place still unknown after that, it offers a retry,
   which resends the same client order id (spec 1 rule 2). It never resends a modify, cancel or
   cancel-all (spec 1 part 2, Endpoints item 3).
6. **Status and errors.** Each code is shown in words, never as a raw code:
   - 503 `records_unavailable`: "trading paused: records unavailable"; `clock`: "orders paused: the
     clock is not trusted; cancels still work"; `resuming`: "the exchange is catching up; try
     again in a moment"; `opening`: "your account is being opened"; `stopped` or `unavailable`:
     "the exchange is not answering; try again shortly".
   - 401 `session`: the session ended; go to Sign in. 403 `aal` from `/v1`: start the AAL2 login
     through `/auth/` (the `/v1` answer carries no flow). 403 `csrf`: fetch `GET /v1/session` again
     once, then retry the request once. Only a definite 403 `csrf` answer is retried this way: it
     is refused before any record. If the token read or the retried write loses its answer, the
     write is "outcome unknown" under Lost answers, never sent again blind.
   - 409 rejects: each engine reject name has a sentence (for example `funds` "not enough
     balance", `collar` "the price is too far from the reference", `self_trade`, `too_large`;
     on the order form `collar` and `funds` add the edge, as "; the lowest sell price accepted
     at the last published reference is 90000.00 USDT" or "; you can sell at most 0.1001 BTC by
     your last balance read", plan 1zj),
     and so does each typed refusal reason (`fbx_server::Reason`, as `crates/fbx-api/src/http.rs`
     names it in `From<Refusal> for ApiError`), on the order form, in the history and on the
     funds form. A code the page has no sentence for is shown as a plain sentence that the
     exchange refused the request, never as the code. The browser check takes the names from
     the Rust source itself (`reject_name` in `crates/fbx-journal/src/kinds.rs`, the typed match
     in `http.rs` and its `withdrawal_error` codes), so a new name with no sentence fails it.
   - 429 `rate`: the page doubles its polling interval, up to one minute, and resets on success.
7. **Sign out.** The page starts Kratos's logout flow and follows its token. Only when that
   answers success does it clear every screen and in-memory value (CSRF token, cursor, orders,
   balances, retry ids) and show Sign in. If it fails, the page says "sign-out failed: your session
   may still be active", keeps a "try again" button, and does not show Sign in. From the moment a
   sign-out starts the page sends nothing but the sign-out's own calls, and the answer to any
   request already in flight, a read or a write, is dropped before it changes anything, so a read
   that comes back 401 once Kratos has ended the session cannot replace that message; after a
   failure the page stays as it is until the user tries again or reloads.
8. **Page load.** The screen after a load or reload comes from the session as it is: the page
   asks `/auth/sessions/whoami` and `GET /v1/session`, and shows Sign in, Second factor or
   Trading by their answers, never by anything remembered.

## Amounts

No floating point. The page parses a typed price or size as a decimal string into whole ticks
(0.01 USDT) or whole lots (0.0001 BTC), with `BigInt`, and refuses before any request: a value
that is not a whole number of either, zero, negative, a size over the market's `max_lots`, any
number above 2^53 − 1, and anything that is not plain digits with at most one decimal point. It
formats integers back by placing the decimal point. Balances and fees arrive as decimal strings of
micro-USDT and satoshis and are shown the same way, however large.

## Phase 2: API keys (after `/v1/keys` is built)

An API keys section on the trading screen (so AAL2 only), on the routes spec 1 part 2 lists: create with a scope and optional
address ranges (the secret is shown once, as text, with "this is shown once; store it now"),
list with each key's state and remembered addresses, revoke, confirm a suspended key, and clear a
key's remembered addresses. A create whose answer is lost is shown as "outcome unknown: revoke
any key you do not recognise and create it again" (spec 1 part 2, Endpoints item 3). In
production, where create is 403 `environment`, the screen says keys are not offered there yet.

## Phase 3: market data (its own spec, 1h part 2)

Spec 1 requires the page to show, and spec 1h part 2 must specify with browser checks:

1. the next seal time, or "after batch N's outcome";
2. for each order, whether it is sealed, beside its batch and queued requests, from a field the
   API adds to open orders, checked in the browser from placement through seal to outcome;
3. each published batch's price, volume and curves once rule 13 makes them public ("batch N:
   confirming" until then), no-trade batches, and both reasons a batch is held;
4. reconciling (spec 1, "Reconciling"): keep each reply until the backup position passes its
   watermark; check the active chain and the backup position on reconnect, on an error or
   timeout, on a new generation, and at least once a minute; drop a reply that is off the active
   chain and read the affected orders and fills again; check the chain before retrying a place
   after a recovery; with a browser check of a delayed reply from the old region.

None of the routes this needs (a next-seal status, a way to find batch ids, the sealed field,
`/v1/batches`, `/v1/trades`, `/v1/chain`) is specified to that level yet; spec 1h part 2
specifies them with the API.

## Done when

### Phase 1

1. **End to end, in a real browser.** `check/page_e2e.py` runs Playwright 1.64.1 in
   `mcr.microsoft.com/playwright/python@sha256:330d401ae23c905896a0c26c66c36fc971b621519e7b11b435a8328d7bf6e031`
   (Python 3.12, Chromium 156; checked 2026-11-10: the image holds the browsers; the `playwright`
   wheel, `577b8d88…57e2`, is installed by hash into a test image built from it) on the stack's
   network, against the front. In one run, each step a `PASS` line:
   - sign up a new email; read the code from Mailpit; verify; sign in at AAL1; enrol TOTP;
   - in a second stack with the invite list and the pilot's 500 ms seal (`check/page_e2e.py`,
     `invite_browser.py`): an unlisted address is refused with the invitation words, not the outage
     words; the listed address signs up; its Second factor QR code decodes to the key URI whose
     secret is the shown key, the code made from the decoded secret enrols, and no request, URL or
     storage holds the secret; Trading says "a seal every 0.5 seconds";
   - every reject name and typed refusal reason named in the Rust source has its own sentence on
     the order and funds forms, and none is shown as its code;
   - sign out (the page shows Sign in, and a `/v1/balance` from the same browser is 401); sign in
     again with password and TOTP;
   - claim the faucet; place a GTC buy and see it under open orders; cancel it and see its reserve
     released;
   - place a buy that a second account's sell (placed through an API key) meets in the next batch,
     and see the fill in the history with its price, size and fee, with no write by the page
     after the buy;
   - reload: the history again holds the faucet credit, both orders and the fill.
2. **Failure paths**, each a `PASS` line in the same run:
   - a wrong password and a wrong TOTP code show Kratos's messages as text;
   - a price of `100000.005` and a size of `0` are refused with no request sent;
   - three lost places: the test lets each request reach the exchange and then drops the answer
     (Playwright `route.fetch` then `route.abort`). One rests, one fills against a resting sell,
     and one is rejected for funds. For each the page shows "outcome unknown" and then the real
     outcome found through its `client_id` in the history (resting under open orders, the fill in
     the history, the rejection with its reason); a retry of the resting one sends the same `client_id`, the
     exchange answers with the first order's id, and open orders hold that order once;
   - a forced id repeat: the test makes the page's random source return, first, an id this
     account's history already holds; the page draws again, places the new order under the next
     id, and both orders show;
   - a fresh registration whose `continue_with` is removed by the test still verifies through a
     new verification flow;
   - sign-out stopped before it reaches Kratos (`route.abort`) shows "sign-out failed" and not
     Sign in, and a reload shows Trading; sign-out whose answer is lost after Kratos ended the
     session (`route.fetch` then `route.abort`) shows "sign-out failed", a history read the test
     holds back until then comes back 401 and changes nothing, and a reload shows Sign in;
   - after a definite 403 `csrf` (the test rotates the token the page holds), a cancel is sent
     once more and succeeds; when that retry's answer is dropped, the cancel is "outcome
     unknown" and is not sent a third time;
   - writes sent by the test, not the page: no `X-CSRF-Token` is 403 `csrf`, a wrong one is 403
     `csrf`, and the right one with a wrong `Origin` is 403 `csrf`.
3. **Only its own origin, and text only.** The run records every request the browser makes, and
   each goes to the page's origin. A Kratos message and an order history field carrying
   `<img src=x onerror=...>` are shown as that text, and no request or script runs.
4. **Headers and caching.** The page's own files carry the three headers above, exactly; every
   signed-in `/v1` answer and every `/auth/` answer carries `Cache-Control: no-store`; after sign
   out, the browser's back button shows no account data.
5. **Amounts.** The run evaluates the page's own parse and format functions on a fixed table:
   `100000.00` is 10,000,000 ticks; `100000.005`, `0`, `-1`, `1e5`, `0x10`, `1.2.3`, and
   `90071992547409.92` (above 2^53 − 1 ticks) are refused; `0.0001` BTC is 1 lot, `0.00015` is
   refused; a size above `max_lots` is refused; `"9899996000"` micro-USDT shows as
   `9899.996000`; `"10100000"` satoshis as `0.10100000`; `"18446744073709551615"` satoshis shows
   all its digits.
6. **API changes.** `cargo test -p fbx-api` holds a test per change: a signed-in answer of each
   route carries `no-store`; `GET /v1/session`'s `opened` is the position of that account's
   `account_opened` record, and a history read from it returns that record first.
7. The Docker smoke and `check/kratos_flows.py` still pass; the README and `docs/` name the page.

### Phase 2

1. In the same browser run: create a key on the page; the test places an order with it; the
   page lists it with its remembered address; clear the addresses; revoke it; the test's next
   request with it is 401. The secret appears once and is not in any later answer or screen.
2. A creation whose answer is lost shows "outcome unknown: revoke any key you do not recognise
   and create it again"; a 403 `environment` shows "keys are not offered here yet"; a suspended
   key (a stand-in list, since the browser run makes no recovery) is confirmed with the
   session's token and is shown active after it.
3. A ranges field with an empty entry (only commas, or a trailing or doubled comma) is refused
   on the page and sends nothing, so it can never make an unrestricted key. A create the server
   made but whose answer was lost is sent once. Every key write carries the
   session's token. Key fields carrying markup are shown as text, and a key id that is not 32 hex
   digits is never shown or sent. The secret never reaches storage, cookies, the page's address,
   a request's URL or the console. A key made while the screen's first read is still running keeps
   its secret on screen. A 401 that ends the session clears the page's state with the screen, so
   a key read in flight from that session never reaches the next account to sign in. A create or
   key action still in flight at sign-out is dropped,
   so the next account to sign in never sees the last one's key or secret.

## Verify

| Claim | Command | Pass |
| --- | --- | --- |
| Phase 1, 1 to 5; phase 2 | `python3 -I check/page_e2e.py` (needs Docker) | its `PASS` lines, exit 0 |
| Phase 1, 6 | `cargo test -p fbx-api` | the named tests pass |
| Phase 1, 7 | `check/docker_smoke.sh` and `python3 -I check/kratos_flows.py` | their `PASS` lines |

## Open (recommended answer first)

1. **TOTP enrolment shows the secret as text and as a QR code (changed 2026-11-28, issue #213).**
   The first draft showed text only, since a QR code needed a library. Spec 1zc has since vendored
   `qrcode-generator` 2.0.4, pinned by SHA-256, for the deposit address, so the page reuses it and
   adds no library. Until 2026-12-29 no `otpauth://` link was offered, since it hands the seed to whatever app
   opens it. A person who signs up on the phone that holds the app cannot scan that phone's own
   screen, so at phone width the page now offers the link, opened only by the person's own press.
   The QR code is drawn in the page and no request, log or storage carries the secret.
2. **No framework.** Plain JavaScript keeps every dependency in this repository. Alternative: a
   framework with a build step and its supply chain.
3. **Client order ids live in page memory only.** A reload loses a pending retry, and the page
   then shows the outcome from history instead. Alternative: keep pending ids in
   `sessionStorage`, which survives a reload but is readable by any script on the origin.
4. **Phases 1 and 2 run in the local stack only; the page is spec 1's page only after phase 3.**
   It lets a person sign up and trade on their own machine now, while the market display waits
   for routes that need their own spec. Alternative: build phase 3's routes first and ship the
   page once, complete.

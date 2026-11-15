# Spec 1q: a phone key page on the certification host

Status: draft 3, 2026-11-16, after Codex review round 1 (7 findings: 5 taken, 2 taken in part) and
the PR's independent review (8 findings, all taken).
A tooling slice of spec 1b (the try host). It changes no market rule
and no API route.

## Why

Rahul wants to test `https://cert.fbatchex.com` from his phone's browser, with no access to any
server, playing each seat: retail A, retail B, a maker and an auditor. Today the host is API only.
`GET /v1/markets` is public; every other route needs a signed request (spec 1b, section 3). A phone
browser cannot sign one by hand. The API sends no CORS headers, so a page must be same-origin.
Spec 1h's page needs Kratos, which reaches the host only with spec 1l.

## What

A static "key page" at `/try/` on the certification host only. The operator makes keys with
`fbx-exchange key create` and hands each key line to the tester. The tester pastes it into the
page.

- **Files.** `deploy/aws/try/`: `index.html`, `try.css`, `try.js` (the screen) and `sign.js` (the
  signing and parsing, with no screen code, so node can load it). They are plain files with no
  build step, framework, package manager or third-party script, like spec 1h's page.
- **Served by the cert front alone.** `deploy/aws/Caddyfile.cert` serves `/try/` from `/srv/try`
  and redirects `/try` to `/try/`. Everything else still goes to the exchange. `compose.cert.yaml`
  mounts `./try` read-only at `/srv/try`, and the playbook copies the directory to the host with
  the other stack files. The local and production front (`deploy/front/Caddyfile`) has no `/try/`
  route, and the front image does not contain the files. The play syncs the directory: it removes
  a file there that the repo's `deploy/aws/try` does not have.
- **Headers on the page's files:** spec 1h's three headers, with `form-action 'none'`, plus
  `Cache-Control: no-cache` so a redeploy reaches the phone. Every answer from the cert host, the
  page and the API alike, has `Strict-Transport-Security: max-age=31536000`.
- **Seats.** Four seats: Retail A, Retail B, Maker and Auditor. Each holds one pasted key line, the
  JSON `fbx-exchange key create` prints (`account`, `id`, `scope`, `secret`). A line with other
  keys, or a field of the wrong form, is refused by name, and so is a key already in another seat.
  One tap switches the seat that signs.
  This lets one phone make two seats trade with each other. A refused key line replaces that
  seat's paste box with a new one, so its undo history does not keep the line. Taking, using or
  forgetting a key redraws that seat alone, so a half-pasted line in another seat stays.
- **Read keys.** While a seat with a `read` key signs, the trade actions (faucet, place, cancel
  and cancel all) are disabled, so the page never sends a read key to a trade route. Markets,
  balance, open orders and history stay.
- **Secrets stay in page memory.** Nothing is written to `localStorage`, `sessionStorage`,
  `IndexedDB` or cookies. The secret is never sent, logged or shown; it is used only for the
  signature. A reload forgets every seat. The paste box is cleared once a key is taken.
- **Signing.** WebCrypto HMAC-SHA256 over spec 1 part 2's message: the generation, timestamp (ms),
  nonce, method, target and the SHA-256 hex of the exact body bytes sent, joined by line feeds.
  The generation is the newest one from `GET /v1/markets`. A key's nonce is the larger of the
  signing timestamp (the phone's clock plus the offset below, in ms) times 1000 and the key's last
  nonce plus one. So it rises, after a reload too, while the phone's clock does not step back.
  Signed requests go one at a time, so they arrive in nonce order. A 401 `nonce` answer says that
  the key was used elsewhere with a later nonce or the key was revoked, so wait or use a fresh key.
  A signed request that fails (no answer, or the connection drops mid-answer) is logged as
  `failed` with its error, and the page says the error.
- **The phone's clock.** The server refuses a timestamp more than 5 s from its clock
  (`fbx_budget::SIGNED_REQUEST_WINDOW`, `crates/fbx-api/src/signing.rs` `precheck`). Each
  `/v1/markets` answer's `Date` header (whole seconds) gives an offset: the header plus half a
  second, less the middle of the request. Markets is fetched with `cache: "no-store"`. The page
  signs with the phone's clock plus that offset when the offset is over 1 s, else with the phone's
  clock. A missing or invalid `Date`, or a round trip over 2 s, gives no new offset. The page then
  keeps the last one, or shows "server time unknown" if it has none. The page shows the offset.
  On a 401 `timestamp` or `generation`, it reads markets again and retries the request once.
- **Actions.** Markets (market, generation, watermark, seal interval, and a countdown to the next
  seal, since seals follow a UTC-aligned schedule, spec 1 rule 1); balance; faucet; place an order
  (side, price in ticks or in USDT with up to two decimals, lots as a whole number, `gtc` or `ioc`,
  and a client id from the server time in milliseconds, rising); open orders; cancel one; cancel
  all; history from a position (`from_gen`, `from_seq`, `limit`). The next page uses the answer's
  `next` as given, and there is none when `next` is null.
- **Every answer shown raw.** Each request's method, target, HTTP status and the answer's JSON,
  as text (`textContent`), newest first. The tester is checking the API, not a polished screen.
- **Phone first.** Works at 360 px wide with no sideways scroll.

## Rules

- No comments in the files, and no inline script or style, so the CSP needs no exception.
- Every value from a server or from the tester is put in as text (`textContent`), never as HTML.
- The page builds every request target itself from a fixed list of routes. An order id must be
  decimal digits.
- Production never serves the page. It is not in the front image or in `deploy/front/Caddyfile`.

## Build or buy

Searched 2026-11-16: Hoppscotch, Postman, Bruno, the JetBrains HTTP Client and Swagger UI's
`requestInterceptor`. Every one would still need our signing written as a script. Postman, Bruno
and JetBrains are desktop apps, not phone browsers. A self-hosted Hoppscotch is another service
with its own backend and database. It keeps its environments, and so the secret, in browser
storage. It also needs a proxy to be same-origin. Swagger UI needs an OpenAPI document we do not
have, and it ships a third-party bundle. A small page with WebCrypto (a browser standard) is less
code and less trust than any of them. The signing is checked against `check/fbx_request.py`, the
existing reference.

## Done when

1. **Same signature as the reference.** `python3 -I check/try_page_selftest.py` loads `sign.js`
   in node, which it requires, and signs spec 1b's two published vectors and 64 seeded vectors
   (methods, targets and UTF-8 bodies). Each must equal `fbx_request.sign`. It also checks the
   key-line parser, the price and lot parsers, the rising nonce and the clock offset (an invalid
   `Date` and a slow sample included) against Python's own answers.
2. **The cert front serves the page and still proxies the API; production does not serve it.**
   `python3 -I check/try_page.py` runs the front's pinned Caddy with `deploy/aws/Caddyfile.cert`
   as deployed. Only `local_certs` and `skip_install_trust` are added to its global options, since
   a test box cannot get a real certificate. It mounts `deploy/aws/try` where `compose.cert.yaml` mounts it. Then:
   `/try/` and each file answer 200 with the headers above; `/try` redirects to `/try/`;
   `/v1/markets` reaches the upstream on `127.0.0.1:8080`. No page file is anywhere in
   `deploy/front`, the front image's whole build context. `deploy/front/Caddyfile`, with the
   front's own site, answers 404 for `/try/` and for each page file.
3. **A phone-sized browser signs what the server would take.** In the same run, the page test
   image (`check/page_e2e/Dockerfile`) opens the page in Chromium at 360 x 740. An upstream
   recorder in its network namespace checks each request against `fbx_request.sign` and the 5 s
   window. Its `Date` header runs 120 s ahead of the browser's clock, so the offset is exercised.
   The recorder is not the exchange: building the exchange image is a cargo build, and the live
   check (4) covers the real server. The browser pastes two keys and switches seats. It reads
   markets and balance, claims the faucet, places a buy given in USDT (sent in ticks) and cancels
   it. It reads open orders and two pages of history across a generation boundary, to an empty
   page, and cancels all. Each request must arrive signed by the right seat's key, with the
   expected target and body. The Maker seat places an order and the Auditor seat, with a `read`
   key, reads its balance and history while the trade actions are disabled. The recorder answers
   one request with 401 `timestamp` and the page reads markets and retries it once; it answers
   another with 401 `nonce` and the page shows the hint; it cuts one answer mid-body and the page
   shows the failure. Two quick taps arrive in nonce order. After a reload a key pasted again
   signs with a nonce above its last. A refused key line leaves a new paste box, and a take in one
   seat keeps another seat's unsent text. The front's answers carry the HSTS header.
   The checks: nonces rise; one key cannot sit in two seats; an HTML and
   script payload in an answer and in a refused key line shows as text and never runs; no secret
   appears in any URL, header or body; browser storage is empty; there is no sideways scroll; and
   nothing is logged to the console.
4. **Live.** `check/try_host.py` gains a key-page step. `/try/` and each file served by the host
   hash to the commit's files, with the headers above. The files in the host's
   `/opt/fbx/deploy/try` and in the front container's `/srv/try` are exactly the commit's
   `deploy/aws/try`. A key made on the host and signed by
   `sign.js` in node gets 200 from `POST /v1/faucet` and `GET /v1/balance`. The key is revoked in
   a `finally`, and is then refused. The key line is held in memory only.
5. **The play syncs the page.** `python3 -I check/try_page_sync_selftest.py` runs the play's
   key-page tasks with `ansible-playbook`, which it requires, on a local directory holding a
   stale file and an old copy of a page file. After the run the directory holds exactly
   `deploy/aws/try`'s files, byte for byte.
6. One README Verify row covers 1 to 3 and 5. Row "The try host" covers 4.

## Open

- A browser run against the real exchange, in `check/page_e2e.py`'s stack, once building the
  exchange image fits the box or CI runs it. Until then, the live step covers the real server.

- When spec 1l puts spec 1h's page and Kratos on the host, this page may be removed or kept as
  the maker's tool until fbx-ccxt exists.

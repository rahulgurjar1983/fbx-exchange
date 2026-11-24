# Plan 1zc: deposit and withdrawal on the web page

Status: draft plan, 2026-11-24, after Codex round 1 (section 13). Risk tier B: a page over existing
money routes, plus one read route. Measured on fbx-exchange `origin/main` f53e9212. Spikes are in
`~/claude/fbx-next/design-review-2026-11-18/plan1zc-spikes/`: `spike-answers.jsonl` (40 answers, no
custody service), `spike-r1-run2-answers.jsonl` (57, with a custody driver), `spike-r1-run1-lease-expired.jsonl`,
`qr-source-review-r1.txt`, `qr-browser-render.png`, and the scripts `spike1zc.py` and `spike1zc_r1.py`.

## 1. Goal

The first pilot is testnet only: BTC on testnet4, two invited testers, one of them not technical.
On the existing page, with no command line, a tester sees their deposit address with its network
and a QR code; sees a deposit pending with its confirmations, then credited; sees balances, with
what is held; asks for a withdrawal to a testnet4 address and follows its state; and sees recent
deposits and withdrawals.

Trading on the page already exists. This plan closes plan 1l section 3 for the testnet pilot. 1l's
pilot allowlist (spec 1m) is mainnet only and stays out (section 10).

## 2. What the spikes showed

Stack: page_e2e's Compose stack (real Kratos, the exchange image built from f53e9212), with
`FBX_LAUNCH_TERMS` set to plan 1z section 5's file. That file has one rail, `BTC/bitcoin-testnet4`,
with a minimum of 10,000 sat and day, exchange-day and net limits of 50,000 sat. The stack ran
`FBX_BACKUP_POSITION=primary`.

Probes for S1 to S11 and S15 are in `spike-answers.jsonl` (no custody service); the rest are in
`spike-r1-run2-answers.jsonl` (a driver playing custody over the real mTLS listener) unless marked run 1.

| # | Fact | Evidence (probe, or code) |
|---|---|---|
| S1 | A session at AAL1 gets 403 `aal` on `/v1/session` and `/v1/deposit-address`; the page already steps up on it | `aal1_*` |
| S2 | An AAL2 session withdraws with no key, scope or IP range: only CSRF and Origin (`http.rs:4594-4637`). Issue #190 does not block the page | `withdraw_insufficient`; `withdraw_no_csrf`, `withdraw_wrong_origin` (403 `csrf`) |
| S3 | `key create --scope withdraw` is refused | `key_create_withdraw_scope` |
| S4 | No user route lists the rails; `/v1/markets` has no `rails` field | `markets_keys` |
| S5 | With no custody service the address stays 200 `{"state":"pending"}` | `deposit_address_0..2` |
| S6 | With no custody service `/v1/deposits` is empty: a sent coin is invisible | `deposits` |
| S7 | A rail the journal lacks, a wrong case or a missing `network` is 400 `rail` | `deposit_address[...]` |
| S8 | A mainnet, regtest or bad-checksum address is 400 `address` | `withdraw_*_address`, `withdraw_bad_checksum` |
| S9 | Below the minimum, finer than 1 sat, or a JSON number is 400 `amount`; `client_id` 0 or 1.5 is 400 `client_id` | `withdraw_*` |
| S10 | The withdrawal limiter allows 5 calls at once, then 5 a minute, per account. Refused calls count, and cancel shares it; the 6th call is 429 `rate` | `withdraw_after_burst`, `cancel_unknown_id` |
| S11 | The faucet on a rails journal is 409 `faucet_empty`; the page shows the raw code | `faucet_on_rails_journal` |
| S12 | `btc_available` is satoshis as an integer string; `btc_held` is decimal BTC | `balance_after_request`: `"10000"`, `"0.0003"` |
| S13 | The exchange's withdrawal `fee` is `"0"`; the network fee comes from the house | `withdrawals_after_completed`: `fee` `"0"`; `balance_after_completed` 30000 = 40000 − 10000 |
| S14 | A withdrawal entry has no failure reason | `withdrawals_after_failed` |
| S15 | A cookie request that also carries `fbx-key` is 401 `header` | `withdrawals_with_key_header_and_cookie` |
| S16 | **A repeat is idempotent.** The same `client_id` and body answers 200 with the first id. It does so again after that withdrawal was cancelled, so it never makes a second one. The same `client_id` with another amount is 409 `client_id` | `withdraw_same_client_id_same_body`, `…_after_cancel`, `…_other_amount` |
| S17 | **Cancelled amounts still count toward the day limit.** 0.0003 was asked for and cancelled; a new 0.0003 is then 409 `limit` against 0.0005 a day | `withdraw_after_cancel_day_counts` (run 1) |
| S18 | Pending: driver `pending` makes a `pending` entry with `confirmations`, and `btc_available` stays 0. `credit` moves it to `credited` | `deposits_with_pending`, `balance_while_pending`, `deposits_after_…` |
| S19 | Suspense: 5,000 sat is `suspense` with reason `below_minimum`; a removed one shows `removed` | `driver credit 5000 …`, `driver removed` |
| S20 | Address: `address_requests` lists the account after its first read; `address` binds it; the next read is `ready` | `driver address`, `deposit_address_after_bind` |
| S21 | A withdrawal goes `requested` → `sending` (attempt with null txid) → `in_flight` (txid, confirmations from `pending`) → `completed`. The completed attempt carries `block` | `withdrawals_after_prepared/_sent/_completed` |
| S22 | A `failed` withdrawal still lists its attempt's txid. `btc_held` returns to 0 and available is unchanged | `withdrawals_after_failed`, `balance_after_failed` |
| S23 | Real refusals reached: 409 `insufficient` (over available), 409 `limit` (over the day), 503 `paused` (after a reconciliation shortage) | `withdraw_over_available`, `…_over_day_limit`, `withdraw_after_shortage` |
| S24 | `rail_pause` is refused on a test journal: "pilot records require a mainnet journal". So pausing is reachable only by a shortage | `driver rail_pause node` |
| S25 | Some writes made after a 12.5 s pause answered 503 `resuming` ("journaling the scheduled times missed while down"), 3 of 14 in run 2. The cause is not known. The page must treat it as "try again with the same id" | `cancel_after_prepared`, `withdraw_after_cancel_day_counts`, `withdraw_repeat_while_paused` (run 2) |
| S26 | The driver's lease lasts 30 s; a driver must renew it before each call. In run 1 every call made after the lease ran out was 409 `lease` | `driver lease` `lease_ms` 30000; run 1 |
| S27 | **Live limits are readable by no route.** `GET /internal/v1/journal` gives the launch's terms. `/v1/markets` `limits` are market limits. The live values are `Ledgers::limits` (`ledgers.rs:4310`, crate-private; no `Writer` accessor) and `daily` (`ledgers.rs:69`) | `internal_journal_limits`, `markets_limits`; code |

A driver note: its client must not trust the CA that signed its own certificate. OpenSSL then
sends that CA as an intermediate, and the exchange refuses any intermediate as `unknown ca`
(`internal_tls.rs:155-159`). The fix is two CAs, one for the server and one for clients (run 0).

Not reached for real: 409 `state` on cancel (the try got 503 `resuming`, S25; it is tested in
`tests/http.rs:8161`), 403 `frozen` (it needs a debt) and 503 `clock`.

## 3. Routes used

| Route | Use | Answers the page handles |
|---|---|---|
| `GET /v1/rails` (**new**, F2) | rails, minimum, live limits | 200 `{"rails":[{"asset","network","minimum","account_day_limit","exchange_day_limit"}]}`. Decimal strings in the asset's unit. The limits are the **asset's** limits in force: read from the writer's live `Ledgers::limits` (S27), shared by every rail of the asset, `null` when none. Gas rails are left out (`http.rs:5712`); a format-1 journal answers `[]` |
| `GET /v1/deposit-address?asset=&network=` | the address | 200 `ready`/`pending` (S5, S20), 400 `rail`, 503 `records` |
| `GET /v1/deposits`, `GET /v1/withdrawals` (`before`, `limit`) | history | 200; 400 `cursor`/`limit` |
| `POST /v1/withdrawals` | request | 201 `{"id"}`, 200 repeat (S16), the 1o table, 429 `rate`, 503 `resuming` (S25) |
| `DELETE /v1/withdrawals/{id}` | cancel | 200, 404 `withdrawal`, 409 `state`, 429, 503 |
| `GET /v1/balance` | balances | `btc_held` (S12) |

All calls go through `request`, `handleRead` and `guarded` (`app.js:128`, `:594`, `:766`). So 401,
403 `aal`, 429 back-off, the CSRF retry and stale-answer dropping are inherited.

## 4. Screens and their exact words

The Trading screen gains a **Funds** part, above Order, with three blocks: Deposit, Withdraw and
Funds history. Balances gain "BTC held for withdrawals" (`btc_held`, shown as given). Every server
value is set with `textContent`.

**One supported rail.** Funds work only for `BTC/bitcoin-testnet4`. Any other listed rail, BTC or
not, gets "<asset> on <network> is not supported on this page." and no address is asked for it.
Without testnet4: "Deposits and withdrawals are not open on this exchange." A failed rails read:
"Deposits and withdrawals could not be loaded; they will be tried again."

**Deposit block** ("Deposit BTC on Bitcoin testnet4"):
- First, always: "Testnet coins only. Testnet coins have no value. Send only BTC on the Bitcoin
  testnet4 network to this address. Real bitcoin sent here is lost."
- `pending`: "Your deposit address is being made." After 2 minutes: "Your deposit address is not
  ready yet. The deposit service may be stopped; tell the operator." Reads go on every 5 s (S5).
- `ready`: the label "Your deposit address", the address in a `code` element, "Copy address"
  ("Copied" for 2 s after), a QR code of exactly that text (section 6), and "Credited after the
  network confirms it. The time varies; it can take an hour or more."
- 400 `rail`: "This deposit route is closed."

**Funds history: deposits.** Pending entries come first, then the rest:

| Entry | Words |
|---|---|
| pending | "Pending: 0.0004 BTC, 2 confirmations. Not spendable yet." |
| credited | "Credited: 0.0004 BTC, in block 100." |
| suspense | "Needs operator review: 0.00005 BTC, not credited (below the minimum)." |
| removed | "Removed: 0.00003 BTC. The block was replaced; it may come back as pending." |

Each entry shows its txid as text. Suspense reasons: `below_minimum` "below the minimum",
`unassigned_address` "sent to an address that is not yours", `wrong_asset` "the wrong coin",
`over_limit` "over the deposit limit", `unknown_origin` "from an unknown sender", `rail_stopped`
"the route was closed"; any other is shown as its code. `pending_more` adds "More pending deposits
than shown." "Show older" follows `next`.

**Withdraw block** ("Withdraw BTC on Bitcoin testnet4"):
- Fields: "Address (Bitcoin testnet4)" and "Amount (BTC)".
- Under them: "At least 0.0001 BTC. Your BTC limit is 0.0005 a day (UTC), over all BTC routes.
  Cancelled withdrawals still count toward it. The exchange's own daily limit can refuse sooner.
  No exchange fee; the exchange pays the network fee." The numbers come from `/v1/rails` (S13, S17).
- "Review" runs section 5's checks; a failed one is shown at its field and nothing is sent: "This is
  not a Bitcoin testnet4 address." / "This is a real-bitcoin address. Only testnet4 addresses are
  taken here." / "The amount must be a number of BTC with at most 8 decimal places." / "The amount
  is below the minimum of 0.0001 BTC." / "The amount is more than your available 0.0001 BTC." /
  "Your balance is not current; wait for it to update." (rule 4)
- **Confirmation** replaces the form: "Send 0.0003 BTC on Bitcoin testnet4 to tb1p…? Fee: none.
  This cannot be undone once it is sent." Then: "This page cannot tell a testnet4 address from a
  testnet3 or signet one. Coins sent to the wrong test network are lost." A tick box, "This address
  is from my testnet4 wallet", must be ticked before "Send withdrawal" works. "Edit", or leaving the
  screen, returns to the form and sends nothing.
- 201 or 200: "Withdrawal requested (number 54)."
- **Unknown outcome.** A lost answer, or 503 `resuming` or `records`: "Your withdrawal may or may
  not have been taken: 0.0003 BTC to tb1p…." The only buttons are "Check" and, once history shows
  the `client_id`, "Done" (section 5, rule 5).

Refusal words:

| Code | Words |
|---|---|
| `address` | "The exchange refused this address for Bitcoin testnet4." |
| `amount` | "The exchange refused this amount: it must be at least the minimum and whole satoshis." |
| `insufficient` | "Not enough available BTC; your balance changed. Review again." |
| `limit` | "Over your BTC withdrawal limit for today (UTC), or the exchange's." |
| `paused` | "Withdrawals of BTC are paused by the exchange; try later." |
| `frozen` | "Your account is frozen; contact the operator." |
| `clock` | "Withdrawals are paused: the exchange's clock is not trusted." |
| `client_id` | "This request clashed with an earlier one; start again." The intent is cleared and a fresh id drawn |
| `rail` | "This withdrawal route is closed." |
| `rate` (429) | "Too many withdrawal requests; wait a minute." |

**Funds history: withdrawals** (newest first; "Show older"). One line each: number, amount,
destination, then:

| State | Words |
|---|---|
| `requested` | "Requested: waiting to be sent." A "Cancel" button shows in this state only |
| `sending` | "Being sent." |
| `in_flight` | "Sent: transaction <txid>, <n> confirmations" ("not yet confirmed" when null). The txid is the highest attempt with a non-null `txid` |
| `completed` | "Completed: transaction <txid>, in block <height>." The txid and block come from the attempt whose `block` is non-null: the live landing (`http.rs:4163`, S21) |
| `cancelled` | "Cancelled: the amount is back in your available balance." |
| `failed` | "Failed. The held amount is back in your available balance." No txid is claimed (S14, S22) |

Cancel answers: 200 "Withdrawal 54 cancelled."; 409 `state` "Too late to cancel: it is already
being sent."; 404 "No such withdrawal."; a lost answer or 503 "Outcome unknown: reading your
withdrawals; the cancel is not sent again."

The faucet gains `faucet_empty`: "The faucet is empty; ask the operator." (S11)

**Refresh.** Rails are read once at entry. The first pages of deposits and of withdrawals are read
every 5 s, the address every 5 s while `pending`; balances keep the trading refresh, once a seal
(`app.js:560`). Each read **replaces** the first page shown, so a changed or re-included entry shows
as the newest answer says. Pages from "Show older" are dropped when the first page changes. A
failed or 429 read keeps the last answer, adds "Funds last updated 14:02:31 UTC; retrying." and
backs off as `handleRead` does (doubling, up to 60 s). After 30 s with no good read: "Funds are not
current."

## 5. Safety rules

1. **Network on every address.** An address is never shown or asked for without its network's name
   and the "Testnet coins only. Testnet coins have no value." line.
2. **Only the supported rail.** No address is asked for, and no withdrawal is sent, on any rail but
   `BTC/bitcoin-testnet4` (section 4).
3. **Check before sending.** Review runs the address check for testnet4 (section 6). It checks the
   amount with `amount(text, 8)` (`app.js:88`), a `BigInt` of satoshis, against the minimum and
   against `BigInt(btc_available)`, also satoshis (S12). A failed check sends nothing. This spares
   the 5-a-minute limiter (S10).
4. **Fresh balance.** Review needs a balance read that succeeded in the last 10 s, or it says the
   balance is not current. Review also reads `/v1/balance` once more before showing the
   confirmation. A spend from another session can still win, and the server's `insufficient`
   (S23) then says so.
5. **One intent, kept until known.** Review draws a `client_id` (`drawId()`, `app.js:723`). Before
   sending, the page writes `{client_id, asset, network, to, amount}` to `localStorage` key
   `fbx-withdrawal-intent` (not a secret; `localStorage` so every tab of the page sees it). It is cleared only once history holds that `client_id`,
   or on a 4xx refusal. While it is stored there is no new Review, only "Check", which resends the
   identical body: the exchange answers a repeat with the first id, even after a cancel, and never
   makes a second withdrawal (S16). After a reload, and in any other
   tab, the intent is read back with "Check": tabs share `localStorage`, where they did not share
   `sessionStorage` (the spike's new tab read `null`, `browser` probe), and each tab reads the key
   again on a `storage` event and before Review. As a second guard, in every tab Review first reads
   `/v1/withdrawals`. If a `requested`, `sending` or `in_flight` one has
   the same `to` and `amount`, the confirmation adds "You already have withdrawal 54 of 0.0003 BTC to
   this address. Send another?" (question 1). Send and Check go through `once()` (`app.js:205`).
6. **Text only.** Every server value uses `textContent`. The QR code is an SVG of `rect` elements
   from `createElementNS`, with numeric `x`, `y`, `width`, `height` and fixed `fill` attributes. It
   has no `style` attribute, which the CSP's `default-src 'self'` would block. The CSP
   (`deploy/front/Caddyfile`) is unchanged, and `vendor/qrcode.js` is served from `'self'`.
7. **Never early.** "Completed" appears only when the API says `completed`. Pending and suspense
   deposits are never counted as available.
8. **Copy is exact.** Copy writes the address string as received, with
   `navigator.clipboard.writeText`. A failure says "Copy failed; select the address and copy it."
9. **Storage.** Nothing but the intent key goes to `localStorage`, `sessionStorage`, IndexedDB or cookies. Sign-out
   clears the intent key.

## 6. Build or buy (searched 2026-11-24)

**QR code: vendor `qrcode-generator` 2.0.4 (Kazuhiko Arase, MIT).**
- **Searched.** "QR code generator JavaScript library no dependencies SVG" found Nayuki's generator
  (MIT, but no shipped `.js` and no release tag), `qrcode-generator`, `qrcode-svg` (Node only),
  `qrcode.js` (canvas or table) and `uqr`/`lean-qr` (ES modules).
- **Provenance** (`qr-source-review-r1.txt`): `npm pack qrcode-generator@2.0.4`; tarball sha256
  `02e2e18a99a90b02dad940851f59b7c3c5fd1ab79cbdece8595cb06328878159`; npm integrity
  `sha512-mZSiP6Rn…Sr8Z9g==`; `dist/qrcode.js` (2,297 lines) sha256
  `79ec86f82856005b1c887905cfccfcfbec3821ca61c7fd5a952faa5f778f791c`.
- **Source review, one `grep -cE` per pattern.** No hits for `eval\(`, `new Function`,
  `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document\.`, `window\.`, timers, `fetch`/XHR,
  `import\(`, `require\(`, storage, `location`, `postMessage`, `createElement` or `on…=`.
- **The four hits, reviewed:** `Function\(` (1) is `QRUtil.getMaskFunction`, not a constructor;
  `src=` (1) and `style=` (2) are in `createImgTag`/`createTableTag`, HTML-string builders the page
  never calls (nor `createSvgTag` or `createDataURL`).
- **Load and API.** One global, `qrcode`, plus an AMD/CommonJS guard; the page uses
  `addData(text, 'Byte')`, `make()`, `getModuleCount()` and `isDark()`.
- **Decoded bytes** (run 2, `browser` and `qr_*` probes). In Chromium under the deployed CSP header
  (read back from the front), the SVG built as in rule 6 was screenshotted. `zxing-cpp` 3.1.1 and
  `zbarimg` 0.23.93 decoded it to `tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx`, byte for byte the
  lower-case shown address (hex equal).
  Round 0's upper-case result came from a script that up-cased into alphanumeric mode; the page
  never does. The spike injected the library with `page.evaluate`; F3 loads the served file.
- The file is committed as published, licence header kept, at `deploy/front/site/vendor/qrcode.js`.
  A check pins its full sha256. Hand-rolling (Reed-Solomon, masks, versions) is about 1,000 lines
  with no gain.

**Address check: the exchange's refusal decides; the page adds a pre-check ported from the BIP-350
reference decoder.**
- Searched "javascript bitcoin address validation library bech32 testnet browser". Found
  `bitcoin-address-validation` 4.0.0, `bitcoin-address-validator`, `wallet-address-validator` and
  `bitcoinjs-lib` with `bech32`.
- `bitcoin-address-validation` 4.0.0 is `type: module`, with three dependencies. Loading it needs
  an import map, which the CSP blocks inline, or rewritten imports, which are no longer the pinned
  file.
- No library, and not the server's `require_network` (S8), can tell testnet4 from testnet3 or
  signet: they share the `tb` prefix and versions 0x6f/0xc4. Section 4's confirmation says so.
- The JS port follows `check/bech32_bip350.py`: about 60 lines, plus base58check with WebCrypto
  SHA-256. It has hrp `tb` and versions 0x6f/0xc4 for testnet4, and refuses `bc`/`bcrt` with its
  own message. It is tested against the BIP-173 and BIP-350 vectors through `window.fbxAddress`.

**QR decoding in the check: `zxing-cpp` 3.1.1**, added to `check/page_e2e/requirements.txt` by
hash. The wheel is `zxing_cpp-3.1.1-cp312-abi3-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl`,
sha256 `9cf67341949946307d086b302cefd453fb47bc6d6ddc7d088839e9481982757b`. Pillow is pinned the
same way. The page-test image runs Python 3.12.3 (`page_test_python`). zbar was the alternative,
but it is an apt package, not a hashed wheel.

**The rails route** reads the writer's live limits through a new `Writer` accessor; there is
nothing to buy.

## 7. How the browser checks reach real states

`check/page_e2e.py` gains a second stack, `funds`, beside today's:
- `FBX_LAUNCH_TERMS` is plan 1z's file with `BTC/bitcoin-testnet4` and fresh operator keys per run.
- The custody listener is on: `FBX_CUSTODY_LISTEN`, `_CA` (the client CA) and `_LEAF_KEYS`, plus
  `FBX_INTERNAL_CERT` and `_KEY` signed by a separate server CA (section 2's driver note). All are
  made per run with `openssl`, as `feed_certificates` does.
- `check/page_e2e/custody_driver.py` is `spike1zc_r1.py`'s `Driver`, made a module; it renews the
  lease before every call (S26). Proven bodies, all real routes (`internal.rs:131-161`): `lease`,
  `address_requests`, `address` (S20); `pending` for deposits and attempts, `credit` with `identity`
  `{amount, k, network, to, token, txid}` and `block` (S18), `removed` (S19); `prepared` (`kind`
  `send`, `tx`, `txid`, `network_fee`, `change`, `expiry` null), `sent`, `completed`, and `failed`
  with a `proof` naming another spender (S21, S22); `cut` then `reconcile` with `holdings` `"0"`,
  which pauses the asset (S23).
- Every answer the browser sees is the real exchange's; the driver only plays custody.
- Today's stack keeps its format-1 journal, so the faucet-based trading checks stay (S11).

Each check falls into one of three kinds, and the slices name the kind:
- **Page, no request.** The page refuses before sending. The check asserts that no request left,
  using `page.on("request")`.
- **Page to server.** The real refusal comes through the form: `limit` by cancelling and asking
  again (S17), `paused` by a shortage (S23), `insufficient` by a second session spending between
  Review and Send, `rate` by six calls, and `resuming` wherever it occurs (S25).
- **Server only.** A test calls the API directly with the session: `address`, `amount` and `rail`
  (the page's pre-checks block them), and 409 `client_id` (the page never reuses an id). These test
  the server's answer, not the page.
- **Wording only.** `frozen` and `clock` cannot be driven. Their route is fulfilled with the exact
  server body (`http.rs:4431-4446`). This is recorded as a wording check, not a money check.

## 8. Slices, tests first

Each slice is a draft PR: plan, failing tests, code. Every touched test is red without its code.

| Slice | Builds |
|---|---|
| F1 | this plan |
| F2a | **the driver spike slice**: `custody_driver.py`, the funds stack, and a self-test that drives one deposit to credited and one withdrawal each to completed, to failed, and to a failure reversal (`failure_reversed`, not yet spiked). The page is not touched. F3 and F4 acceptance checks are fixed only after F2a's answers are saved |
| F2 | `GET /v1/rails` |
| F3 | deposit block, QR, held balance, deposit history, refresh |
| F4 | withdraw block, confirmation, intent, history, cancel, refusal words |
| F5 | pilot smoke (section 9) |

**F2a self-test** (`check/page_e2e/custody_driver_selftest.py`, red without the driver):
`a_driven_deposit_reaches_credited_and_a_withdrawal_reaches_completed_failed_and_reversed`.

**F2 tests** (`crates/fbx-api/tests/http.rs`), each red as a 404:
`rails_route_lists_each_user_rail_with_minimum_and_live_asset_limits`,
`rails_route_shows_a_changed_limit_after_limits_changed` (S27: `Ledgers::limits`, not launch terms),
`rails_route_gives_two_rails_of_one_asset_the_same_asset_limit`, `rails_route_leaves_out_gas_rails`,
`rails_route_is_empty_on_a_format_1_journal`, `rails_route_needs_an_aal2_session_or_a_read_key`.

**F3 browser checks** (funds stack). Each is red because there is no Funds part, address or QR:
- `deposit_block_says_testnet_coins_have_no_value_and_real_bitcoin_is_lost`, `the_vendored_qr_file_has_the_pinned_sha256`,
  `the_faucet_says_it_is_empty_in_words`, `held_btc_shows_as_given_and_nonzero_after_a_request`
- `other_btc_and_non_btc_rails_show_not_supported_and_ask_for_no_address` (a launch with
  `BTC/bitcoin-regtest` and `USDT/ethereum-sepolia` beside testnet4)
- `deposit_address_waits_as_pending_then_says_the_service_may_be_stopped` (page clock + 2 min)
- `the_served_qr_decodes_to_the_same_bytes_as_the_shown_and_copied_address` (zxing-cpp; exact
  bytes and case; under the deployed CSP with no CSP violation reported)
- `pending_then_credited_updates_without_navigation_and_raises_btc_available`
- `a_confirmation_count_change_shows_within_two_reads`
- `a_removed_then_reincluded_deposit_shows_removed_then_pending` (the first page is replaced)
- `suspense_shows_operator_review_and_is_not_available`, `deposit_history_follows_next_to_the_end`
- `a_failed_funds_read_shows_last_updated_then_not_current_after_30_s`

**F4 browser checks**, red with no form or history; the kind (section 7) in brackets:
- [page] `address_checks_pass_the_bip173_and_bip350_vectors`, `a_mainnet_regtest_or_mistyped_address_sends_nothing`,
  `below_minimum_finer_than_a_satoshi_or_above_available_sends_nothing`, `a_stale_or_failed_balance_read_disables_review`,
  `send_stays_disabled_until_the_testnet4_box_is_ticked`, `edit_or_leaving_the_confirmation_sends_nothing`,
  `a_double_click_on_send_sends_one_request`, `while_an_intent_is_unresolved_no_new_review_is_offered`
- `a_lost_send_survives_a_reload_and_check_makes_exactly_one_withdrawal` [page to server]
- `a_second_tab_warns_of_a_live_withdrawal_with_the_same_address_and_amount` [page to server]
- `requested_sending_sent_completed_update_without_navigation` (driver) [page to server]
- `completed_names_the_attempt_with_the_block_when_there_are_two_attempts` (driver: a `bump`)
  [page to server]
- `failed_says_failed_and_the_hold_returns_and_claims_no_txid` [page to server]
- `a_failure_reversal_shows_the_state_the_api_reports_and_the_hold_again` (F2a settles the state) [page to server]
- `cancel_returns_the_hold_and_a_lost_cancel_is_not_resent` [page to server]
- `limit_after_a_cancel_paused_after_a_shortage_and_rate_show_their_words` [page to server]
- `insufficient_after_another_session_spends_shows_review_again` [page to server]
- `resuming_is_treated_as_unknown_and_check_resolves_it` [page to server]
- `address_amount_rail_and_client_id_refusals_answer_as_spiked` [server only]
- `frozen_and_clock_show_their_words` [wording only]
- `hostile_values_render_as_text_only` [page]. For each input class it fulfils one value carrying
  markup and quotes: deposit address, destination `to`, txid, network id, asset, suspense reason,
  unknown state, refusal code. It asserts the literal text, no element created beyond the expected
  ones, no `on*`/`href`/`src` attribute, and an SVG holding only numeric `rect` elements.
- `sign_out_clears_the_funds_part_and_the_intent_key` [page]. The README's row "The web page in a
  browser" covers both stacks: no new row, no count.

## 9. What the deployed smoke gains (plan 1x, `check/pilot_smoke.py`)

These are direct API calls with a smoke session, not page checks. They move no coins; real coin
movement is 1zb's E.3 and E.4.

| # | Check |
|---|---|
| 5.14 | `rails_route_answers_exactly_the_pilot_rail_and_its_live_limits` |
| 5.15 | `a_smoke_session_gets_a_ready_testnet4_address_within_120_s` (the custody service runs, plan 1zb) |
| 5.16 | `session_withdrawals_refuse_a_mainnet_address_and_an_unfunded_amount` (400 `address`, 409 `insufficient`) |
| 5.17 | `the_page_serves_the_pinned_qr_file_under_the_same_csp` |

**Hand-off to plan 1zb (accepted, 2026-11-24):** E.4 makes its withdrawal with a smoke session, as
testers will (S2), not with a withdraw key (#190). The change belongs to plan 1zb, not this plan.

## 10. Out of scope

Mainnet (1m's allowlist, every mainnet rail); operator-verified destinations, since testnet coins
have no value (section 13, finding 2); rails other than `BTC/bitcoin-testnet4`; a failure-reason
field (S14), a confirmation target and email notices; tester funds (plan 1za); the React screen.

## 11. Owner questions, with defaults

1. Settled by the overseer after round 1: the intent is kept in `localStorage`, shared by tabs and
   cleared at sign-out, so a request still in flight in another tab also blocks a new Review. A
   browser check opens a second tab while the first tab's request is held.
2. Add `GET /v1/rails` with live asset limits (S4, S27)? Recommended default: yes.
3. Vendor `qrcode-generator` 2.0.4, pinned by sha256? Recommended default: yes.
4. Should cancelled withdrawals keep counting toward the day limit (S17), or should a cancel return
   the allowance? Recommended default: keep it as it is; the page says so.
5. Keep the limiter at 5 at once and 5 a minute, refusals counted (S10)? Recommended default: yes.
6. Investigate 503 `resuming` on writes after a pause (S25) as a separate issue? Recommended default:
   yes; the page already treats it as unknown.

## 12. Done when

- F2a to F5 are merged and CI is green:
  `cargo test --workspace --locked > test.log 2>&1 && python3 check/test_inventory.py test.log`
  prints `PASS`.
- `python3 -I check/page_e2e.py && python3 -I check/page_e2e/waits_selftest.py` prints only `PASS`,
  with every F2a, F3 and F4 check, in CI.
- On the certification host, `python3 -I check/pilot_smoke.py` passes 5.14 to 5.17.
- **Rehearsal.** A non-technical tester signs in, deposits testnet4 BTC by the QR code, and sees it
  pending, then credited. They make a small first withdrawal (the minimum) to their own testnet4
  wallet, as the runbook asks, then a second, and see both completed. All of it happens on the page
  alone; the operator records each screen's words against section 4.
- Plan 1l's Done-when items on deposits, suspense, confirmation, completion, cancellation,
  refusals, lost answers and rails are met for testnet, each citing its check by name.

## 13. Review round 1 (Codex, `plan1zc-review1-codex.txt`; rulings `plan1zc-answers.md`)

| # | Finding | Ruling | What changed |
|---|---|---|---|
| 1 | High: a reload forgets an in-flight withdrawal | accept | Rule 5: the intent is kept in `localStorage` (all tabs) until known; only "Check" while unresolved. S16 spiked the repeat. A second-tab warning as a second guard |
| 2 | High: test networks look alike | part accept | Confirmation states the limit and needs the testnet4 tick box; the rehearsal's small first withdrawal. Rebut: operator-verified destinations are out of scope (section 10) |
| 3 | High: rail scope | accept | Only `BTC/bitcoin-testnet4`; every other rail is "not supported"; F3 check with an unexpected BTC rail and a USDT rail |
| 4 | Medium: units, freshness | accept | Rule 3 compares `BigInt` satoshis; held is shown as given; rule 4 freshness; F4 stale-read check; S12 measured nonzero |
| 5 | Medium: history refresh | accept | Section 4 "Refresh": 5 s polling, replacement, stale lines, back-off; F3 update checks |
| 6 | Medium: failure wording, which txid | accept | Failed claims no reason and no txid; completed uses the attempt with `block` (S21, S22); two-attempt and reversal checks |
| 7 | Medium: live limits | accept | S27; the route reads `Ledgers::limits`, named as asset limits shared by rails; F2 changed-limit and shared-asset tests; the page names the exchange limit |
| 8 | Medium: testnet wording | accept | "Testnet coins have no value"; the timing line says it varies; old question 6 removed |
| 9 | Medium: QR integrity | accept | One `grep -cE` per pattern, hits reviewed, provenance pinned; browser render decoded to the exact lower-case bytes under the deployed CSP; rule 6 has no style attributes |
| 10 | Medium: unreachable refusals | accept | Section 7's four kinds; real `insufficient`, `limit`, `paused` paths spiked (S17, S23); `client_id` and 400s server-only; the smoke is marked as direct API calls |
| 11 | Low: driver feasibility | accept | Bodies spiked (S18 to S26); a new slice F2a before F3 and F4; the failure reversal stays to F2a |
| 12 | Low: injection coverage | accept | `hostile_values_render_as_text_only` covers each input class and the SVG |

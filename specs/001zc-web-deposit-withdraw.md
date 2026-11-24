# Plan 1zc: deposit and withdrawal on the web page

Status: draft plan, 2026-11-24. Risk tier B (a page over existing money routes, plus one read
route). Measured on fbx-exchange `origin/main` f53e9212. Spikes: `~/claude/fbx-next/design-review-2026-11-18/plan1zc-spikes/`
(`spike-answers.jsonl`, 40 real answers; `qr-and-address-spike.txt`; `spike1zc.py`).

## 1. Goal

The first pilot is testnet only: BTC on testnet4, two invited testers, one of them not technical.
On the existing page, with no command line, a tester sees their BTC deposit address, its network
and a QR code of it; sees a deposit pending with its confirmations, then credited; sees balances,
including what is held for withdrawals; asks for a withdrawal to a testnet4 address and sees its
state; and sees their recent deposits and withdrawals.

Trading on the page already exists. This plan closes plan 1l section 3 for the testnet pilot.
1l's pilot allowlist (spec 1m) is mainnet only and stays out (section 10).

## 2. What the spikes showed

The stack was page_e2e's Compose stack (real Kratos, the exchange image built from f53e9212),
with `FBX_LAUNCH_TERMS` set to plan 1z section 5's pilot file (one rail, `BTC/bitcoin-testnet4`,
minimum 10,000 sat, day limit 50,000 sat) and `FBX_BACKUP_POSITION=primary`. No custody service
ran. Probes are named as in `spike-answers.jsonl`; code is cited where the spike could not reach.

| # | Fact | Evidence |
|---|---|---|
| S1 | A session at AAL1 gets 403 `aal` on `/v1/session` and `/v1/deposit-address`. The page already steps up on this answer (`app.js` `handleRead`) | probes `aal1_*` |
| S2 | A session at AAL2 needs no key, scope or IP range to withdraw. `auth` takes the cookie path for any scope (`http.rs:4594-4613`). `signed_in` adds only CSRF and Origin for non-read scopes (`http.rs:4635-4637`). So issue #190 (no withdraw key outside sessions) does not block the page | probes `withdraw_insufficient` (409: auth passed, the writer refused), `withdraw_no_csrf` and `withdraw_wrong_origin` (403 `csrf`) |
| S3 | `fbx-exchange key create --scope withdraw` is refused: "--scope must be trade or read" | probe `key_create_withdraw_scope` |
| S4 | **No user route lists the rails.** `/v1/markets` has no `rails` field. The rails reach only the internal `GET /internal/v1/journal` (`internal_protocol.rs:1741`). The page cannot learn the network, the minimum or the day limit | probe `markets_keys` |
| S5 | With no custody service, `GET /v1/deposit-address` answers 200 `{"state":"pending"}` on every read. It never becomes `ready`: only the custody service's `POST /internal/v1/address` binds one | probes `deposit_address_0..2`; `http.rs:3003-3027` |
| S6 | With no custody service, `GET /v1/deposits` answers `{"pending":[],"deposits":[],"next":null}`. A sent coin is invisible until custody reports it | probe `deposits` |
| S7 | A wrong rail is 400 `rail`, case-sensitive (`btc` is refused). A rail the journal lacks is also 400 `rail`, mainnet `BTC/bitcoin` included. A missing `network` is 400 `rail` | probes `deposit_address[...]` |
| S8 | The server's address check refuses a mainnet `bc1…`, a regtest `bcrt1…` and a `tb1…` with a bad checksum, each 400 `address` | probes `withdraw_mainnet_address`, `withdraw_regtest_address`, `withdraw_bad_checksum` |
| S9 | Amounts: below the minimum, finer than 1 sat, or a JSON number are each 400 `amount`. A `client_id` of 0 or 1.5 is 400 `client_id`. USDT with no rail is 400 `rail` | probes `withdraw_*` |
| S10 | **The withdrawal limiter is 5 at once, then 5 a minute, per account** (`FBX_WITHDRAWAL_BURST`/`_PER_MINUTE` defaults, `main.rs:27`). Refused requests count, and `DELETE /v1/withdrawals/{id}` shares the limiter. The 6th call is 429 `rate` "over the withdrawal limit" | probes `withdraw_after_burst`, `cancel_unknown_id` (429, the 6th call of the second user) |
| S11 | The faucet on a rails journal is 409 `faucet_empty`. The page has no words for it and shows the raw code (`app.js` `faucet`, `REJECTS`) | probe `faucet_on_rails_journal` |
| S12 | `/v1/balance` mixes units: `btc_available` is satoshis as an integer string. `btc_held` and `usdt_held` are decimal strings in BTC and USDT (`http.rs:4126-4133`, `decimal(…, 8)`) | probe `balance_new`; code |
| S13 | The exchange's withdrawal `fee` is 0 under record format 2. The network fee is paid by the fee coin's house (`ledgers.rs:515`; 1c line 154) | code |
| S14 | A withdrawal list entry has no failure reason. `failed` carries only its state; the record holds a `proof` of the spenders (1c line 128) | `http.rs:4152-4166` |
| S15 | A cookie request that also carries `fbx-key` is 401 `header` | probe `withdrawals_with_key_header_and_cookie` |

Not spiked (they need a custody service): 201, a repeat, 409 `client_id`, `limit`, `paused`,
`frozen`, cancel 200 and 409 `state`. Their codes are in `http.rs:4431-4446` and 1o section 2;
section 7's stack drives them for real in F4.

## 3. Routes used

| Route | Use | Answers the page handles |
|---|---|---|
| `GET /v1/rails` (**new**, slice F2) | the rails to list, with minimum and day limit | 200 `{"rails":[{"asset":"BTC","network":"bitcoin-testnet4","minimum":"0.0001","day_limit":"0.0005"}]}`: gas rails are left out, as the withdrawal route leaves them out (`http.rs:5712`); decimal strings in the asset's unit; `day_limit` is the account day limit in force, or `null`. A format-1 journal answers `[]` |
| `GET /v1/deposit-address?asset=&network=` | the address | 200 `ready`+`address`, 200 `pending` (S5), 400 `rail` (S7), 503 `records` |
| `GET /v1/deposits?before=&limit=` | deposits | 200 (S6), 400 `cursor`/`limit` |
| `GET /v1/withdrawals?before=&limit=` | withdrawals | 200, 400 `cursor`/`limit` |
| `POST /v1/withdrawals` | request | 201 `{"id"}`, 200 repeat, the 1o table, 429 `rate` (S10), 403 `csrf` (S2) |
| `DELETE /v1/withdrawals/{id}` | cancel | 200 `cancelled`, 404 `withdrawal`, 409 `state`, 429 `rate` |
| `GET /v1/balance` | balances | adds `btc_held` (S12) |

All calls go through `request`, `handleRead` and `guarded` (`app.js:128`, `:594`, `:766`), so
401, 403 `aal`, 429 back-off, the CSRF retry and stale-answer dropping are inherited.

## 4. Screens and their exact words

The Trading screen gains a **Funds** part, above Order. It has three blocks: Deposit, Withdraw and
Funds history. The Balances list gains "BTC held for withdrawals" (`btc_held`, shown as given).
All server values are set with `textContent`. Network names come from a page table keyed by the
server's network id: `bitcoin-testnet4` → "Bitcoin testnet4". An id missing from the table is shown
as the id itself.

**Rails.** One deposit and one withdrawal block for each rail `/v1/rails` lists. No rails: "Deposits
and withdrawals are not open on this exchange." A failed read: "Deposits and withdrawals could not
be loaded; they will be tried again."

**Deposit block** (heading "Deposit BTC on Bitcoin testnet4"):
- Always first: "Testnet coins only. Send only BTC on the Bitcoin testnet4 network to this address.
  Real bitcoin sent here is lost."
- `pending`, read again every 5 s: "Your deposit address is being made." After 2 minutes still
  pending: "Your deposit address is not ready yet. The deposit service may be stopped; tell the
  operator." The page keeps reading. This is all the page can know with no custody service (S5).
- `ready`: the label "Your deposit address", the full address in a `code` element, a "Copy address"
  button ("Copied" for 2 s after it), and a QR code of exactly that text (section 6). The line
  "Credited after the network confirms it; this usually takes about an hour" follows.
- 400 `rail`: "This deposit route is closed."

**Funds history, deposits** (the `pending` list first, then `deposits`):
- pending: "Pending: 0.0002 BTC, 2 confirmations. Not spendable yet." The transaction id is shown
  as text.
- credited: "Credited: 0.0002 BTC, in block 123456." BTC available is read again.
- suspense: "Needs operator review: 0.00005 BTC, not credited (below the minimum)." The reason
  words come from a table: `below_minimum` "below the minimum", `unassigned_address` "sent to an
  address that is not yours", `wrong_asset` "the wrong coin", `over_limit` "over the deposit limit",
  `unknown_origin` "from an unknown sender", `rail_stopped` "the route was closed". An unknown
  reason is shown as its code.
- removed: "Removed: 0.0002 BTC. The block was replaced; it may come back as pending."
- `pending_more`: "More pending deposits than shown."
- A "Show older" button follows `next` until it is `null`.

**Withdraw block** (heading "Withdraw BTC on Bitcoin testnet4"):
- Fields: "Address (Bitcoin testnet4)" and "Amount (BTC)". Under them: "At least 0.0001 BTC. At
  most 0.0005 BTC a day (UTC). No exchange fee; the exchange pays the network fee." The numbers
  come from `/v1/rails` and S13.
- "Review" runs section 5's checks; a failed one is shown at its field and sends nothing:
  - "This is not a Bitcoin testnet4 address."
  - "This is a real-bitcoin address. Only testnet4 addresses are taken here."
  - "The amount must be a number of BTC with at most 8 decimal places."
  - "The amount is below the minimum of 0.0001 BTC."
  - "The amount is more than your available 0.0001 BTC."
- **Confirmation** replaces the form: "Send 0.0002 BTC on Bitcoin testnet4 to tb1q…? Fee: none.
  This cannot be undone once it is sent." The buttons are "Send withdrawal" and "Edit". Edit, or
  leaving the screen, returns to the form and sends nothing.
- 201 or 200: "Withdrawal requested (number 7)." A lost answer: "Outcome unknown: reading your
  withdrawals." If history still lacks the `client_id`: "Outcome unknown: your withdrawal may or
  may not be requested." with a "Retry" button, which sends the same body.
- Refusal words, by code:

  | Code | Words |
  |---|---|
  | `address` | "The exchange refused this address for Bitcoin testnet4." |
  | `amount` | "The exchange refused this amount: it must be at least the minimum and whole satoshis." |
  | `insufficient` | "Not enough available BTC." |
  | `limit` | "Over the withdrawal limit for today (UTC)." |
  | `paused` | "Withdrawals of BTC are paused by the exchange; try later." |
  | `frozen` | "Your account is frozen; contact the operator." |
  | `clock` | "Withdrawals are paused: the exchange's clock is not trusted." |
  | `client_id` | "This request clashed with an earlier one; start again." The form is cleared and a fresh id drawn |
  | `rail` | "This withdrawal route is closed." |
  | `rate` (429) | "Too many withdrawal requests; wait a minute." |
  | `records` (503) | "Withdrawals are paused: records unavailable." |

**Funds history, withdrawals** (newest first, "Show older" as above). One line each: number, amount,
address, then the state's words:

| State | Words |
|---|---|
| `requested` | "Requested: waiting to be sent." A "Cancel" button is shown in this state only |
| `sending` | "Being sent." |
| `in_flight` | "Sent: transaction <txid>, <n> confirmations" ("not yet confirmed" when `confirmations` is null) |
| `completed` | "Completed: transaction <txid>, in block <height>." |
| `cancelled` | "Cancelled: the amount is back in your available balance." |
| `failed` | "Failed: the network did not take it. The amount is back in your available balance." (S14: the API gives no reason; see owner question 3) |

The txid is the newest attempt's non-null `txid`. Cancel answers: 200 "Withdrawal 7 cancelled."; 409 `state` "Too late to cancel: it is already
being sent."; 404 "No such withdrawal."; a lost answer "Outcome unknown: reading your withdrawals;
the cancel is not sent again."

The faucet button gains `faucet_empty`: "The faucet is empty; ask the operator." (S11)

## 5. Safety rules

1. **Network on every address.** An address is never shown or asked for without its network's name
   and the "Testnet coins only" line.
2. **Check before sending.** Review checks the address with the page's address check for the rail's
   network (section 6). The amount is checked with `amount(text, 8)` (`app.js:88`), against the
   rail's minimum, and against `btc_available`. A failed check sends nothing. This matters more than
   usual: refusals use the 5-a-minute limiter (S10).
3. **Ask once more.** Only "Send withdrawal" on the confirmation sends. It shows the network, the
   whole address, the amount and the fee.
4. **One request per intent.** `drawId()` (`app.js:723`) draws a `client_id` per Review. The id and
   the exact body stay in memory until history shows that `client_id`. Send and Retry go through
   `once()` (`app.js:205`): a double click sends one request. A new Review is refused while an
   outcome is unknown, as orders are (`app.js:734`).
5. **No new storage.** Nothing goes to `localStorage`, `sessionStorage`, IndexedDB or cookies. A
   reload loses an unknown intent; history shows it by `client_id`.
6. **Text only.** Server values use `textContent`; the QR code is SVG from `createElementNS`. The
   CSP (`deploy/front/Caddyfile`, `default-src 'self'`) is unchanged; `qrcode.js` is `'self'`.
7. **Never early.** A withdrawal is "Completed" only when the API says `completed`. A pending or
   suspense deposit is never added to a balance shown as available.
8. **Copy is exact.** The Copy button writes the address string as received, using
   `navigator.clipboard.writeText`. A failure says "Copy failed; select the address and copy it."

## 6. Build or buy (searched 2026-11-24)

**QR code: vendor `qrcode-generator` 2.0.4 (Kazuhiko Arase, MIT).**
- Searched "QR code generator JavaScript library no dependencies SVG": Nayuki's generator (MIT, no
  shipped `.js`, no release tag), `qrcode-generator`, `qrcode-svg` (Node only), `qrcode.js` (canvas
  or table), `uqr` and `lean-qr` (ES modules).
- `qrcode-generator` fits a plain-script page. `dist/qrcode.js` defines one global, `qrcode`, with
  no dependencies (2,297 lines, 55.4 KiB). `grep -c 'eval|new Function|innerHTML|document.'` finds
  0. `isDark(row, col)` and `getModuleCount()` give the module grid; the page draws its own SVG.
- Spiked (`qr-and-address-spike.txt`): `npm pack qrcode-generator@2.0.4` (tarball sha256
  `02e2e18a…8159`, `dist/qrcode.js` `79ec86f8…791c`); a testnet address gave a 29×29 grid that
  `zbarimg` 0.23.93 and `zxing-cpp` 3.1.1 both decoded back to the address.
- The file goes to `deploy/front/site/vendor/qrcode.js` as published, licence header kept; a check
  pins its sha256. Hand-rolling (Reed-Solomon, masks, versions) is about 1000 lines with no gain.
  The page encodes the address exactly as shown (lower case, byte mode).

**Address check: the exchange's own refusal is the authority; the page adds a pre-check ported
from the BIP-173/BIP-350 reference decoder.**
- Searched: "javascript bitcoin address validation library bech32 testnet browser". Found:
  `bitcoin-address-validation` 4.0.0 (MIT), `bitcoin-address-validator`, `wallet-address-validator`,
  and `bitcoinjs-lib` with `bech32`.
- `npm view bitcoin-address-validation@4.0.0`: `type: module`, with three dependencies (`bech32`,
  `base58-js`, `sha256-uint8array`). Loading it needs an import map or rewritten import paths. An
  inline import map breaks the CSP. A rewritten copy is no longer the published, pinned file.
- No library can tell testnet4 from testnet3 or signet: they share the `tb` prefix and the base58
  versions 0x6f and 0xc4. The server's `require_network` is no stricter (S8).
- So the page ports the BIP-350 reference decoder. The repo already ports it once, in Python
  (`check/bech32_bip350.py`). The JS port is about 60 lines, plus base58check using WebCrypto
  SHA-256. Prefixes by network id: `bitcoin-testnet4` hrp `tb`, versions 0x6f/0xc4;
  `bitcoin-regtest` `bcrt`, 0x6f/0xc4; `bitcoin` `bc`, 0x00/0x05. A network missing from the table
  gets no withdraw block, only "Withdrawals on this network are not offered on this page yet."
- The port is tested in the browser against the BIP-173 and BIP-350 vectors. The check uses the
  `window.fbxAmounts` pattern, exposing `window.fbxAddress`.
- The withdraw block warns: "Testnet3 and signet addresses look the same as testnet4 ones. Check
  the address is a testnet4 wallet's."

**QR decoding in the check: `zxing-cpp` 3.1.1** is added to `check/page_e2e/requirements.txt` by
hash. The wheel is `zxing_cpp-3.1.1-cp312-abi3-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl`,
sha256 `9cf67341…757b`, and needs Python ≥ 3.12. Pillow is pinned the same way, to read the element
screenshot. zbar was the alternative; it is an apt package, not a hashed wheel.

**The rails route** reuses the server's `rails` (`http.rs:1194`) and limits: nothing to buy.

## 7. How the browser checks reach real states

No custody service runs in page_e2e (S5, S6). So `check/page_e2e.py` gains a second stack, `funds`,
beside today's.
- It is launched with `FBX_LAUNCH_TERMS`: plan 1z section 5's file with `BTC/bitcoin-testnet4`,
  fresh operator keys per run.
- Its custody listener is on (`FBX_CUSTODY_LISTEN`, `_CA`, `_LEAF_KEYS`, `FBX_INTERNAL_CERT`,
  `_KEY`). The certificates are made per run with `openssl`, as `feed_certificates` does
  (`page_e2e.py:35`).
- A driver, `check/page_e2e/custody_driver.py`, runs in the page-test container. It plays the
  custody service over the real mTLS internal routes (`internal.rs:131-161`): `lease`,
  `address_requests` and `address`; `pending`, `credit` and `removed`; `prepared`, `broadcast`,
  `sent`, `completed` and `failed`; `rail_pause`.
- The driver changes nothing the browser sees: every page answer is the real exchange's. The
  driver's request bodies are spiked against the stack at the start of slice F3 and saved next to
  this plan's spikes.
- Today's stack keeps its format-1 journal, so the faucet-based trading checks stay as they are
  (S11).

Two answers cannot be driven for real: 403 `frozen` (it needs a debt) and 503 `clock`. Their words
are checked by fulfilling the route with the exact server body (`http.rs:4431-4446`), recorded as a
wording check, not a money check. Lost answers are `page.route` aborts, as in `lost_places`
(`browser.py:479`).

## 8. Slices, tests first

Each slice is a draft PR with three commits: plan, failing tests, code. Every touched test is red
without its code.

| Slice | Builds |
|---|---|
| F1 | this plan |
| F2 | `GET /v1/rails` (server, fbx-api) |
| F3 | the deposit block, the QR code, balances held, deposit history, the funds stack and the driver |
| F4 | the withdraw block, its confirmation, history, cancel and the refusal words |
| F5 | the pilot smoke checks (section 9) |

**F2 tests** (`crates/fbx-api/tests/http.rs`, beside `deposit_address_refuses_unknown_and_gas_rails`, line 6196):

| Test | Red without the code because |
|---|---|
| `rails_route_lists_each_user_rail_with_minimum_and_day_limit` | 404: no route |
| `rails_route_leaves_out_gas_rails` (a terms file with ETH and USDT on sepolia lists only USDT) | 404 |
| `rails_route_is_empty_on_a_format_1_journal` | 404 |
| `rails_route_needs_an_aal2_session_or_a_read_key` (AAL1 is 403 `aal`; no cookie and no key is 401) | 404 |
| `rails_route_shows_a_changed_day_limit` (after a signed `limits_changed`) | 404 |

**F3 browser checks** (`check/page_e2e/browser.py`, funds stack):

| Check | Red on today's page because |
|---|---|
| `deposit_block_names_testnet4_and_says_testnet_coins_only` | no Funds part |
| `deposit_address_waits_as_pending_then_says_the_service_may_be_stopped` (page clock moved 2 min) | no Funds part |
| `deposit_address_shows_once_bound_and_its_qr_code_decodes_to_it` | no address, no QR |
| `copy_address_puts_the_exact_address_on_the_clipboard` | no button |
| `a_pending_deposit_shows_its_confirmations_and_is_not_spendable` | no history |
| `a_credited_deposit_shows_credited_and_raises_btc_available` | no history |
| `a_suspense_deposit_shows_operator_review_and_is_not_available` | no history |
| `a_removed_deposit_shows_removed` | no history |
| `deposit_history_follows_next_to_the_end` (more than 50 credits) | no history |
| `the_page_lists_the_rails_the_server_reports` (a second launch with two rails) | no Funds part |
| `the_vendored_qr_file_has_the_pinned_sha256` | no file |
| `the_faucet_says_it_is_empty_in_words` | shows `faucet_empty` |
| `held_btc_shows_in_balances` | no line |

**F4 browser checks:**

| Check | Red on today's page because |
|---|---|
| `address_checks_pass_the_bip173_and_bip350_vectors` | no `fbxAddress` |
| `a_mainnet_regtest_or_mistyped_address_is_refused_with_no_request_sent` | no form |
| `an_amount_below_minimum_finer_than_a_satoshi_or_above_available_is_refused_with_no_request_sent` | no form |
| `the_confirmation_shows_network_address_amount_and_fee_and_sends_only_on_confirm` | no form |
| `edit_or_leaving_the_confirmation_sends_nothing` | no form |
| `a_double_click_on_send_sends_one_request` | no form |
| `a_withdrawal_goes_requested_sending_sent_completed_with_its_txid` (driver) | no history |
| `a_failed_withdrawal_shows_failed_and_the_amount_back` (driver) | no history |
| `a_requested_withdrawal_cancels_and_its_hold_returns` | no cancel |
| `a_cancel_that_loses_to_sending_shows_too_late` (driver prepares first) | no cancel |
| `a_lost_send_shows_unknown_and_its_retry_makes_one_withdrawal` (answer aborted after the server took it; history has one entry with that `client_id`) | no form |
| `a_lost_cancel_is_not_sent_again` | no cancel |
| `insufficient_limit_paused_and_rate_refusals_show_their_words` (real answers: unfunded; over 0.0005 BTC a day; `rail_pause`; a 6th call) | no form |
| `frozen_and_clock_refusals_show_their_words` (wording check, section 7) | no form |
| `funds_values_with_markup_are_shown_as_text` (driver binds no markup, since the grammar refuses it; a txid field fulfilled with markup) | no history |
| `funds_leave_nothing_in_browser_storage` | no Funds part |
| `sign_out_clears_the_funds_part` | no Funds part |

The README's existing row "The web page in a browser" covers both stacks. No new row and no count.

## 9. What the deployed smoke gains (plan 1x, `check/pilot_smoke.py`)

Numbered after 5.13. They move no coins; real coin movement is plan 1zb's E.3 and E.4.

| # | Check |
|---|---|
| 5.14 | `rails_route_answers_exactly_the_pilot_rail` (`BTC`, `bitcoin-testnet4`, `0.0001`, `0.0005`) |
| 5.15 | `a_smoke_session_gets_a_ready_testnet4_address_within_120_s` (the custody service runs on the pilot, plan 1zb; the address passes the page's check and the same check `fbxAddress` uses) |
| 5.16 | `session_withdrawals_refuse_a_mainnet_address_and_an_unfunded_amount` (400 `address`; 409 `insufficient`; two of the five tokens) |
| 5.17 | `the_page_serves_the_pinned_qr_file_under_the_same_csp` |

Owner question 4 asks whether 1zb's E.4 should use a session instead of a withdraw key.

## 10. Out of scope

Mainnet (1m's destination allowlist, pending additions, every mainnet rail). USDT, ETH and Tron
rails beyond listing what `/v1/rails` reports. A failure reason field (S14), a required-confirmations
count (custody's setting) and email notices. Tester funds on a rails journal (plan 1za). The React
trading screen (owner's 2026-11-11 decision); the test page stays plain JS.

## 11. Owner questions, with defaults

1. Add the small `GET /v1/rails` route (S4) rather than hard-coding the rail in the page?
   Recommended default: yes; 1l already asks for "a server route".
2. Vendor `qrcode-generator` 2.0.4 into the page, pinned by sha256? Recommended default: yes.
3. Show failed withdrawals with the generic words of section 4 until the API carries a reason?
   Recommended default: yes; adding a reason is a later plan.
4. Should plan 1zb's E.4 make its withdrawal with a smoke session, as testers will, instead of a
   withdraw key (#190)? Recommended default: yes.
5. Keep the withdrawal limiter at 5 at once and 5 a minute, with refusals counted (S10)?
   Recommended default: yes; the page's own checks spare the tokens.
6. Show "Credited after about an hour" with no confirmation target, since the exchange does not know
   custody's 6 (1zb E.3)? Recommended default: yes.

## 12. Done when

- F2 to F5 are merged and fbx-exchange CI is green on that tree:
  `cargo test --workspace --locked > test.log 2>&1 && python3 check/test_inventory.py test.log`
  prints `PASS`.
- `python3 -I check/page_e2e.py && python3 -I check/page_e2e/waits_selftest.py` prints only `PASS`
  lines, every F3 and F4 check among them, run in CI.
- On the certification host, `python3 -I check/pilot_smoke.py` passes 5.14 to 5.17.
- A non-technical tester, at the rehearsal, signs in, deposits testnet4 BTC by the QR code, sees it
  pending then credited, withdraws to their own testnet4 wallet, and sees it completed. Each step
  is done on the page alone, and the operator records each screen's words against section 4.
- Plan 1l's Done-when items on deposits, suspense, confirmation, completion, cancellation,
  refusals, lost answers and rails are met for testnet, each citing its F3 or F4 check by name.

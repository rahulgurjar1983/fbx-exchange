# Plan 1zc: deposit and withdrawal on the web page

Status: draft plan, 2026-11-24, after Codex rounds 1 to 3 (sections 13 to 15). Risk tier B: a page over existing
money routes, plus one read route. Measured on fbx-exchange `origin/main` f53e9212. Spikes are in
`~/claude/fbx-next/design-review-2026-11-18/plan1zc-spikes/`: `spike-answers.jsonl` (40 answers, no
custody service), `spike-r1-run2-answers.jsonl` (57, with a custody driver), `spike-r1-run1-lease-expired.jsonl`,
`qr-source-review-r1.txt`, `qr-browser-render.png`, `lock-spike-answers.json` and `lock-spike-r3-answers.json` (with `lock-spike/`, `lock-spike-r3/`), and the scripts `spike1zc.py` and `spike1zc_r1.py`.

## 1. Goal

The first pilot is testnet only: BTC on testnet4, two invited testers, one of them not technical.
On the existing page, with no command line, a tester sees their deposit address with its network
and a QR code; sees a deposit pending with its confirmations, then credited; sees balances, with
what is held; asks for a withdrawal to a testnet4 address and follows its state; and sees recent
deposits and withdrawals. Trading on the page already exists. This plan closes plan 1l section 3
for the testnet pilot; 1l's pilot allowlist (spec 1m) is mainnet only and stays out (section 10).

## 2. What the spikes showed

Stack: page_e2e's Compose stack (real Kratos, exchange image from f53e9212), `FBX_BACKUP_POSITION=primary`,
`FBX_LAUNCH_TERMS` = plan 1z section 5's file: one rail, `BTC/bitcoin-testnet4`, minimum 10,000 sat,
day, exchange-day and net limits 50,000 sat.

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
| S28 | **Web Locks serialise tabs** (`lock-spike-answers.json`). Two tabs in Chromium 156, page script served from `'self'` under the front's real CSP, both secure contexts, no CSP violation. 20 rounds of two claims released at once: each time one stored an intent and the other waited until release, then saw that intent. A tab closed while holding releases the lock. A separate browser profile sees neither the lock nor the key | `all_rounds_one_stored_one_saw` true; `after_holder_tab_closed`; `other_context_sees_intent` null |
| S29 | **The counter stops the held-answer race** (`lock-spike-r3-answers.json`; same front, CSP and Chromium; the exchange is simulated in-page, so this tests the procedure, not the answers). Control, with clearing outside the lock and no counter: B sends a second withdrawal (2 sends). Clearing under the lock with B queued first: B sees the intent and shows Check. Clear queued first: B's counter is stale, so it returns to Review. Clearing outside the lock but with the counter: Review. Each is 1 send. A held answer with the session ended: the lock is released, the intent kept, and the waiting Check in tab B resends the same `client_id` | `control_clear_outside_lock_no_generation` sends 2; `rule_*` sends 1; `session_end_settles_lock` |
| S30 | **F2a settles the failure reversal** (`f2a-selftest-answers.txt`, the self-test's real answers). `POST /internal/v1/failure_reversed` `{id, occurrence: 1}` on a `failed` withdrawal answers 200; the withdrawal is `in_flight` again and its hold is taken again (available 30000 → 20000, held 0 → 0.0001). Pending deposits are listed in `/v1/deposits` under `pending` (txid, confirmations, amount), apart from `deposits` | `python3 -I check/page_e2e/custody_driver_selftest.py` |
| S31 | **F3's funds stack** (`f3-spike-answers.jsonl`). A launch with `BTC/bitcoin-regtest`, `BTC/bitcoin-testnet4` and `USDT/ethereum-sepolia` starts; `/v1/rails` lists all three. The operator listener needs its own CA: with the custody CA the exchange stops, "FBX_OPERATOR_CA and FBX_CUSTODY_CA contain the same public key". `POST /operator/v1/limits_change`, signed by both launch operators over `fbx-limits-changed-v1` and the canonical body, answers 200, and the next `/v1/rails` shows BTC `account_day_limit` `"0.0004"` | `rails_three`, `operator_limits_change`, `rails_after_change` |
| S32 | **A removed deposit re-included.** After `removed`, a `pending` report of the same identity lists it under `pending` while the `removed` entry stays; a second `credit` makes the one entry `credited` again in the new block. `limit=2` pages follow `next` | `deposits_after_removed`, `deposits_after_reincluded`, `deposits_after_credit_again`, `deposits_limit_2_next` |

Driver note: its client must not trust the CA that signed its own certificate. OpenSSL then
sends that CA as an intermediate, and the exchange refuses any intermediate as `unknown ca`
(`internal_tls.rs:155-159`). The fix is two CAs, one for the server and one for clients (run 0). Not reached for real: 409 `state` on cancel (the try got 503 `resuming`, S25; it is tested in
`tests/http.rs:8161`), 403 `frozen` (it needs a debt) and 503 `clock`.

## 3. Routes used

| Route | Use | Answers the page handles |
|---|---|---|
| `GET /v1/rails` (**new**, F2) | rails, minimum, live limits | 200 `{"rails":[{"asset","network","minimum","account_day_limit","exchange_day_limit"}]}`. Decimal strings in the asset's unit. The limits are the **asset's** limits in force: read from the writer's live `Ledgers::limits` (S27), shared by every rail of the asset, `null` when none. Gas rails are left out (`http.rs:5712`); a format-1 journal answers `[]` |
| `GET /v1/deposit-address?asset=&network=` | the address | 200 `ready`/`pending` (S5, S20), 400 `rail`, 503 `records`. Both 200 answers (**new**, build review 3b) carry `"account"`, the account the address is for, written as `/v1/session` writes it |
| `GET /v1/deposits`, `GET /v1/withdrawals` (`before`, `limit`) | history | 200; 400 `cursor`/`limit`. The withdrawals answer (**new**, build review 2) and the deposits answer, first and older pages (**new**, build review 3b), carry `"account"`, the account they list, as `/v1/session` writes it (32 lower-case hex digits) |
| `POST /v1/withdrawals` | request | 201 `{"id"}`, 200 repeat (S16), the 1o table, 429 `rate`, 503 `resuming` (S25). Optional `expect_account` (**new**, build review 2): 32 lower-case hex digits; 400 `expect_account` when malformed; 409 `account` when it is not the authenticated account, checked before the limiter and the writer, so nothing is written and no hold is made. Absent: as before (API-key clients) |
| `DELETE /v1/withdrawals/{id}` | cancel | 200, 404 `withdrawal`, 409 `state`, 429, 503. Optional JSON body `{"expect_account"}` with the same rules (**new**, build review 2); an empty body is absent |
| `GET /v1/balance` | balances | `btc_held` (S12) |

All calls go through `request`, `handleRead` and `guarded` (`app.js:128`, `:594`, `:766`). So 401,
403 `aal`, 429 back-off, the CSRF retry and stale-answer dropping are inherited. The CSRF retry
(`guarded`) resends only when the fresh `/v1/session` names the account the tab signed in as;
otherwise it shows the sign-in screen with "your session ended; sign in again" and resends
nothing (build review 2).

**Deposit answers are bound to their account** (build review 3b, the account audit). The session
cookie is shared by every tab, so another tab can switch it to account B while account A's page
is open. On every path that reads them (the first read, the 5 s funds poll, the wait for a
`pending` address, "Show older"), the page compares a deposit-address or deposits answer's
`account` with the account this tab signed in as before it uses the answer. Only an equal answer
is shown or kept: the address, its QR code and the deposit rows. Any other value, or none, is a
session change, the same state as for a withdrawals answer of another account: nothing from that
answer is shown or kept, the address and the QR code leave the screen with the rest of the Trading
screen, and the page shows the sign-in screen with "your session ended; sign in again". F4 checks
`another_accounts_deposit_address_never_shows_on_this_page` and
`another_accounts_deposit_rows_never_show_on_this_page`.

**Known limit: answers that carry no account.** `/v1/balance`, `/v1/orders/open`, `/v1/history`,
`/v1/keys` and `/v1/rails` (its `account_day_limit` is per account) name no account, so the page
cannot compare them. After another tab switches the session, they can show the other account's
values for at most one poll, until the next withdrawals or deposits read (the funds poll, every
5 s) ends the session. This plan does not
fix them; `/v1/markets` is not per account.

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
- An address answer of another account is never shown (section 3, deposit answers are bound to
  their account).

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

**Withdraw block** ("Withdraw BTC on Bitcoin testnet4"), fields "Address (Bitcoin testnet4)" and "Amount (BTC)":
- Under them: "At least 0.0001 BTC. Your BTC limit is 0.0005 a day (UTC), over all BTC routes, as
  of 14:02:31 UTC. Cancelled withdrawals still count toward it. The exchange's own daily limit can
  refuse sooner. No exchange fee; the exchange pays the network fee." The numbers come from
  `/v1/rails` (S13, S17). After a failed rails read the line ends "(not current)".
- "Review" runs section 5's checks; a failed one is shown at its field and nothing is sent: "This is
  not a Bitcoin testnet4 address." / "This is a real-bitcoin address. Only testnet4 addresses are
  taken here." / "The amount must be a number of BTC with at most 8 decimal places." / "The amount
  is below the minimum of 0.0001 BTC." / "The amount is more than your available 0.0001 BTC." /
  "Your balance is not current; wait for it to update." (rule 4). A failed read of `/v1/withdrawals` for rule 8
  sends nothing: "Your withdrawals could not be read; review again."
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

Cancel answers: 200 "Withdrawal 54 cancelled."; 409 `state` "Too late to cancel: it is already being
sent."; 404 "No such withdrawal."; lost or 503 "Outcome unknown: reading your withdrawals; the cancel is not sent again."

The faucet gains `faucet_empty`: "The faucet is empty; ask the operator." (S11)

**Refresh.** Rails with their limits and the first pages of deposits and of withdrawals are read
on one poll every 5 s (when the rails list has no `BTC/bitcoin-testnet4`, the page reads them once per load and stops), the address every 5 s while `pending`; pages hold 10 deposits; balances keep the trading refresh, once a seal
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
5. **One intent, kept until known.** Storage: `localStorage` holds, per account (id from
   `/v1/session`), the intent `fbx-withdrawal-intent:<account>` = `{client_id, asset, network, to,
   amount}` (not a secret) and the counter `fbx-withdrawal-gen:<account>`, an integer that starts
   at 0. Every tab of that account sees both; another account sees neither. Lock: the Web Lock
   `"fbx-withdrawal"` (S28). Only steps run under the lock change the key or the counter.
   1. **Confirmation opens** (no lock). Review records `g`, the counter's value, in the same step
      that finds no stored intent, before it reads `/v1/withdrawals`. The confirmation opens only
      if no intent is stored and the counter is still `g`; else Review shows "Your withdrawals
      changed; review again." The confirmation keeps that `g`.
   2. **Send** (under the lock). First, if this confirmation is no longer the open one (Edit, or
      another view) or its tick-box is cleared, send nothing. Then read `/v1/session` (step 2s).
      (a) If an intent is stored: send nothing; show it with "Check".
      (b) Else, if the counter is not `g`: send nothing; return to Review with "Your withdrawals
      changed; review again." (c) Else: draw a `client_id` (`drawId()`, `app.js:723`), store the
      intent, add 1 to the counter, send the body, and wait for step 5's settlement.
      Every withdrawal POST and cancel the page sends adds `expect_account`, the account this tab
      signed in as (not stored in the intent). A 409 `account` answer is a session change: the
      intent is kept, nothing is cleared, and the page shows the sign-in screen with "your session
      ended; sign in again". This closes the gap between step 2s's read and the request.
      **2s. Same account.** Under the lock, before a store or a resend, the page reads
      `/v1/session`. If its `account` is not the account this tab signed in as (another tab
      signed out and in as another account; the session cookie is shared), nothing is stored or
      sent, and the page shows the sign-in screen with "your session ended; sign in again". A
      401 does the same. A lost or failed read sends nothing and keeps the view.
   3. **Check** (under the lock). Read `/v1/session` (step 2s). Re-read the stored intent. If none, show "Nothing to check" and
      stop. Else resend exactly that body, the same `client_id` (S16), and wait for step 5.
   4. **Resolve** (under the lock; run by a history poll, a send's answer or a Check's answer). Add
      1 to the counter, then clear the intent, only when (a) history lists the intent's `client_id`
      and the history answer's `account` is the account this tab signed in as (any other account,
      or none, is a session change as in step 5: nothing is cleared), or
      (b) the answer is to the step 2(c) send itself and is a 4xx other than 429. A Check's
      refusal, a 429, any 5xx and a lost answer never clear. A poll that sees the `client_id` queues this step.
      The counter goes first, so a tab that dies between the two writes leaves a changed counter
      or the intent, never neither. A storage write that fails keeps the intent shown with
      "Check" and never reopens the form.
   5. **Settlement.** A locked step ends, releasing the lock, when the first of these happens: its
      answer arrives (then step 4's rules apply inside the same lock); the answer is lost; or the
      session changes (sign-out, 401, another account). On a session change the request is
      abandoned, the intent is kept, and the inherited `request` (`app.js:128`), which never
      settles then, is raced against a session-change promise so the lock is still released.
   6. **While an intent is stored** there is no Review, only "Check". Each tab re-reads the key on a
      `storage` event and after a reload. Sign-out keeps it; the same account then sees "Check". A
      confirmation already open in another tab stays open (a `storage` event can arrive after its
      click); its Send then meets 2(a) or 2(b). A 2xx answer to Send or Check reads the first page of
      `/v1/withdrawals` inside the same lock and clears by 4(a) when it lists the `client_id`; a tab
      whose shown intent is cleared elsewhere shows "Withdrawal requested (number 54)." and "Done" when
      its history lists it, else the form.
   7. **Fail closed.** Without `navigator.locks` there is no withdrawal form: "This browser cannot
      make withdrawals safely here; use a current Chrome, Edge, Firefox or Safari."
      A storage read that throws (the intent key or the counter) is its own failure, never "no
      intent" or 0. Review, Send, Check, the render, a `storage` event, a history resolution and a
      clear all stop on it: nothing is stored, sent, or cleared, and the block shows only "This
      page cannot read its saved withdrawal, so it cannot tell whether one is waiting; reload to try
      again." A clear whose read throws is not a clear.
   8. **Second guard.** Review first reads `/v1/withdrawals`. If a `requested`, `sending` or
      `in_flight` one has the same `to` and `amount`, the confirmation adds "You already have
      withdrawal 54 of 0.0003 BTC to this address. Send another?" This also covers a second
      browser profile, which shares neither key nor lock (S28). Send and Check also go through
      `once()` (`app.js:205`).

   The counter stops this: A's answer is held, history sees A's `client_id` and clears, and B's
   confirmation, opened before, waited for the lock. B's `g` is stale, so B sends nothing (2b); if B
   locks before the clear, it finds the intent (2a). S29 shows both orders, and the race without it.
6. **Text only.** Every server value uses `textContent`. The QR code is an SVG of `rect` elements
   from `createElementNS`, with numeric `x`, `y`, `width`, `height` and fixed `fill` attributes. It
   has no `style` attribute, which the CSP's `default-src 'self'` would block. The CSP
   (`deploy/front/Caddyfile`) is unchanged, and `vendor/qrcode.js` is served from `'self'`.
7. **Never early.** "Completed" appears only when the API says `completed`. Pending and suspense
   deposits are never counted as available.
8. **Copy is exact.** Copy writes the address string as received, with
   `navigator.clipboard.writeText`. A failure says "Copy failed; select the address and copy it."
9. **Storage.** Only rule 5's two keys go to browser storage. Sign-out clears the Funds part from the screen, never an unresolved intent.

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
- **Load and API.** One global, `qrcode` (plus an AMD/CommonJS guard); the page uses `addData(text,
  'Byte')`, `make()`, `getModuleCount()`, `isDark()`.
- **Decoded bytes** (run 2, `browser` and `qr_*` probes). In Chromium under the deployed CSP header
  (read back from the front), the SVG built as in rule 6 was screenshotted. `zxing-cpp` 3.1.1 and
  `zbarimg` 0.23.93 decoded it to `tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx`, byte for byte the
  lower-case shown address (hex equal). Round 0's upper case came from a script that up-cased into
  alphanumeric mode. The spike injected the library with `page.evaluate`; F3 loads the served file.
- Committed as published, licence kept, at `deploy/front/site/vendor/qrcode.js`, its sha256 pinned
  by a check. Hand-rolling (Reed-Solomon, masks, versions) is about 1,000 lines with no gain.

**Address check: the exchange's refusal decides; the page adds a pre-check ported from the BIP-350
reference decoder.**
Searched "javascript bitcoin address validation library bech32 testnet browser": found
`bitcoin-address-validation` 4.0.0, `bitcoin-address-validator`, `wallet-address-validator` and
`bitcoinjs-lib` with `bech32`. The first is `type: module` with three dependencies, so it needs an
import map (blocked inline by the CSP) or rewritten imports (no longer the pinned file). No library,
and not the server's `require_network` (S8), tells testnet4 from testnet3 or signet (shared `tb`,
0x6f/0xc4); section 4's confirmation says so. The JS port follows `check/bech32_bip350.py` (about 60
lines, plus base58check with WebCrypto SHA-256), refuses `bc`/`bcrt` with its own message, and is
tested against the BIP-173 and BIP-350 vectors through `window.fbxAddress`.

**Cross-tab lock: the Web Locks API (`navigator.locks`).** Searched "cross-tab mutex browser Web
Locks API navigator.locks vs BroadcastChannel vs localStorage storage event lock". Web Locks is a
W3C API, per origin, in every major browser since March 2022 (MDN). The browser releases the lock
when its holder ends or its tab closes (S28). BroadcastChannel only carries messages: a lock built
on it needs an election protocol by hand. A `storage`-event handshake is not atomic, and its
fallback in `web-locks-polyfill` needs a timeout lease for crashed tabs. Both are hand-rolled and
weaker, so neither is used, nor the polyfill: a browser without the API fails closed (rule 5).

**QR decoding in the check: `zxing-cpp` 3.1.1**, added to `check/page_e2e/requirements.txt` by
hash. The wheel is `zxing_cpp-3.1.1-cp312-abi3-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl`,
sha256 `9cf67341949946307d086b302cefd453fb47bc6d6ddc7d088839e9481982757b`; Pillow pinned the same way;
the page-test image runs Python 3.12.3 (`page_test_python`). zbar is an apt package, not a hashed wheel.

**The rails route** reads the writer's live limits through a new `Writer` accessor: nothing to buy.

## 7. How the browser checks reach real states

`check/page_e2e.py` gains a second stack, `funds`, beside today's:
- `FBX_LAUNCH_TERMS` is plan 1z's file with `BTC/bitcoin-testnet4` and fresh operator keys per run.
- The custody listener is on (`FBX_CUSTODY_LISTEN`, `_CA` the client CA, `_LEAF_KEYS`;
  `FBX_INTERNAL_CERT`/`_KEY` from a separate server CA, section 2), made per run with `openssl`.
- `check/page_e2e/custody_driver.py` is `spike1zc_r1.py`'s `Driver`, made a module; it renews the
  lease before every call (S26). Proven bodies, all real routes (`internal.rs:131-161`): `lease`,
  `address_requests`, `address` (S20); `pending` for deposits and attempts, `credit` with `identity`
  `{amount, k, network, to, token, txid}` and `block` (S18), `removed` (S19); `prepared` (`kind`
  `send`, `tx`, `txid`, `network_fee`, `change`, `expiry` null), `sent`, `completed`, and `failed`
  with a `proof` naming another spender (S21, S22); `cut` then `reconcile` with `holdings` `"0"`,
  which pauses the asset (S23).
- The launch also lists `BTC/bitcoin-regtest` and `USDT/ethereum-sepolia` (S31), and an operator listener
  with its own CA takes a limits change signed by the launch's two operator keys, kept per run (S31).
- Every answer the browser sees is the real exchange's; the driver only plays custody. Today's stack
  keeps its format-1 journal, so the faucet-based trading checks stay (S11).

Each check is one of these kinds, named in the slices:
- **Page, no request.** The page refuses before sending. The check asserts that no request left,
  using `page.on("request")`.
- **Page to server.** The real refusal comes through the form: `limit` by cancelling and asking
  again (S17), `paused` by a shortage (S23), `insufficient` by a second session spending between
  Review and Send, and `rate` by six calls.
- **Server only.** Direct API calls with the session test the server's answer: `address`, `amount`
  and `rail` (the pre-checks block them) and 409 `client_id` (the page never reuses an id).
- **Wording and control flow only.** The route is fulfilled with the server's exact body. 503
  `resuming` (S25) checks that it is unknown and that Check resolves it; its real trigger gets its
  own test once the cause is known (open, linked to the closed flake issue #147, "a write after a
  slow writer step is refused 503 resuming"). `frozen` and `clock` cannot be driven
  (`http.rs:4431-4446`); theirs are wording checks, not money checks.

## 8. Slices, tests first

Each slice is a draft PR: plan, failing tests, code. Every touched test is red without its code.

| Slice | Builds |
|---|---|
| F1 | this plan |
| F2a | **the driver spike slice**: `custody_driver.py`, the funds stack, and a self-test that drives one deposit to credited and one withdrawal each to completed, to failed, and to a failure reversal (`failure_reversed`; S30: `in_flight` again, hold retaken). The page is not touched. F3 and F4 acceptance checks are fixed only after F2a's answers are saved |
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
  `the_faucet_says_it_is_empty_in_words`, `held_btc_shows_at_8_decimals_and_nonzero_after_a_request`
- `other_btc_and_non_btc_rails_show_not_supported_and_ask_for_no_address` (a launch with
  `BTC/bitcoin-regtest` and `USDT/ethereum-sepolia` beside testnet4)
- `deposit_address_waits_as_pending_then_says_the_service_may_be_stopped` (page clock + 2 min)
- `the_served_qr_decodes_to_the_same_bytes_as_the_shown_and_copied_address` (zxing-cpp; exact
  bytes and case; under the deployed CSP with no CSP violation reported)
- `pending_then_credited_updates_without_navigation_and_raises_btc_available`, `a_confirmation_count_change_shows_within_two_reads`
- `a_removed_then_reincluded_deposit_shows_removed_then_pending` (the first page is replaced)
- `suspense_shows_operator_review_and_is_not_available`, `deposit_history_follows_next_to_the_end`
- `a_failed_funds_read_shows_last_updated_then_not_current_after_30_s`,
  `a_limit_change_shows_without_navigation_and_a_failed_rails_read_marks_it_not_current`

**F4 browser checks**, red with no form or history; the kind (section 7) in brackets:
- [page] `address_checks_pass_the_bip173_and_bip350_vectors`, `a_mainnet_regtest_or_mistyped_address_sends_nothing`,
  `below_minimum_finer_than_a_satoshi_or_above_available_sends_nothing`, `a_stale_or_failed_balance_read_disables_review`,
  `send_stays_disabled_until_the_testnet4_box_is_ticked`, `edit_or_leaving_the_confirmation_sends_nothing`,
  `a_double_click_on_send_sends_one_request`, `while_an_intent_is_unresolved_no_new_review_is_offered`
- `a_lost_send_survives_a_reload_and_check_makes_exactly_one_withdrawal` [page to server]
- `a_second_tab_warns_of_a_live_withdrawal_with_the_same_address_and_amount` [page to server]
- [page to server] `requested_sending_sent_completed_update_without_navigation` (driver),
  `failed_says_failed_and_the_hold_returns_and_claims_no_txid`
- `completed_names_the_attempt_with_the_block_when_there_are_two_attempts` (driver: a `bump`) [page to server]
- `a_failure_reversal_shows_the_state_the_api_reports_and_the_hold_again` (F2a settles the state) [page to server]
- [page to server] `cancel_returns_the_hold_and_a_lost_cancel_is_not_resent` (the lost cancel's real answer is
  200 and the state `cancelled`; a cancel answered 503 is unknown, stays `requested` and is not
  resent),
  `limit_after_a_cancel_paused_after_a_shortage_and_rate_show_their_words`, `insufficient_after_another_session_spends_shows_review_again`
- `resuming_is_treated_as_unknown_and_check_resolves_it` [wording and control flow]
- [page to server] **first check of F4**: `a_held_answer_then_history_clear_stops_a_waiting_confirmation`
  (A's answer held after the server took it; history lists it; B waits; one withdrawal; S29 as a
  real-exchange check), then `two_confirmations_released_at_once_in_two_tabs_make_one_request`,
  `check_waits_while_the_original_send_holds_the_lock`,
  `a_send_waiting_for_the_lock_then_unticked_or_edited_sends_nothing` (step 2's first line),
  `a_history_read_held_while_another_tab_sends_and_clears_sends_nothing` (step 1),
  `a_session_switched_to_another_account_in_another_tab_sends_nothing` (step 2s),
  `a_counter_write_that_fails_at_a_clear_stops_a_waiting_confirmation` (step 4's order),
  `after_the_original_is_abandoned_check_gets_429_or_5xx_and_the_intent_stays` (abandoned by step 5's
  lost-answer path), `sign_out_with_a_held_answer_releases_the_lock_for_other_tabs`, and
  `an_unresolved_intent_survives_sign_out_and_shows_only_to_its_account`
- `no_withdrawal_form_without_web_locks` (`navigator.locks` deleted by an init script) [page]
- `address_amount_rail_and_client_id_refusals_answer_as_spiked` [server only]
- `frozen_and_clock_show_their_words` [wording only]
- `hostile_values_render_as_text_only` [page]. For each input class it fulfils one value carrying
  markup and quotes: deposit address, destination `to`, txid, network id, asset, suspense reason,
  unknown state, refusal code. It asserts the literal text (for the refusal code, the plain
  sentence "The exchange refused this request.", since spec 1h never shows a code), no element
  created beyond the expected ones, no `on*`/`href`/`src` attribute, and an SVG holding only numeric `rect` elements.
- `sign_out_clears_the_funds_part_but_keeps_an_unresolved_intent` [page]. The README's row "The web page in a
  browser" covers both stacks: no new row, no count.

## 9. What the deployed smoke gains (plan 1x, `check/pilot_smoke.py`)

Direct API calls with a smoke session, not page checks; no coins move (that is 1zb's E.3, E.4).
5.14 to 5.16 run after 5.4 and before 5.5, with `a`'s session; the account is the one
`/v1/session` names. 5.5 takes faucet coins for `a` and `b` and trades, so after it no smoke
account is unfunded and 5.16 could not pass (amended 2026-11-27, issue #214 item 2: the first text
ran them after 5.13). 5.17 reads no account and runs after 5.13.

| # | Check | Red on (self-test, stub host) |
|---|---|---|
| 5.14 | `rails_route_answers_exactly_the_pilot_rail_and_its_live_limits`: `/v1/rails` equals the smoke's pins, `BTC/bitcoin-testnet4` alone with `minimum` `0.0001` (10,000 sat), `account_day_limit` and `exchange_day_limit` `0.0005` (50,000 sat): section 2 and plan 1z section 5. A separate line compares the host's terms file (`/opt/fbx/state/secrets/launch-terms.json`) with plan 1z section 5's `rails` and `BTC` limits | another rail listed; limits other than the pins; a terms file other than the pins, even when the route agrees with it; no terms file on the host |
| 5.15 | `a_smoke_session_gets_a_ready_testnet4_address_within_120_s` (the custody service runs, plan 1zb): one monotonic 120 s deadline, checked before each read and after each answer; each read's timeout and each 5 s sleep are cut to the time left; each answer's `account` is the session's; the `ready` address decodes as a `tb` segwit address | never `ready`; `ready` after the deadline; another account; a mainnet address |
| 5.16 | `session_withdrawals_refuse_a_mainnet_address_and_an_unfunded_amount`: first `/v1/balance` must show `btc_available` `"0"` and `btc_held` `"0"`, else the check fails by name and sends nothing, so no coin can move whatever the answers. Then 400 `address` and 409 `insufficient`, each for the minimum, each with `expect_account` and a `client_id` recorded before it is sent. Last, on every path (a timeout, an odd answer, a failed session read), the history is read to its end by `next`: it must be a list of well-formed records naming the session's account. A listed recorded `client_id` is cancelled and must reach `cancelled`, `failed` or `completed`; else it is reported unresolved by id | a funded account; either request accepted, or one that times out after it was taken; no `expect_account`; a malformed or other account's history |
| 5.17 | `the_page_serves_the_pinned_qr_file_under_the_same_csp`: `/vendor/qrcode.js` is 200 with section 6's SHA-256, and its CSP equals `/`'s and `deploy/aws/Caddyfile.pilot.j2`'s | another hash; another CSP |

**Pinned limits.** No route but `/v1/rails` reads the live limits (S27), and the host's file could
be wrong in the same way as the route, so the expected values are pinned in the smoke from this
plan. An approved limits change updates the pins, this section and plan 1z section 5 in the same
PR. Switching custody's withdrawal processing off for the smoke is not done: the smoke runs
against the host as testers use it, and an unfunded account with a mainnet address on the
testnet4 rail cannot be paid.

**A missing terms file (amended 2026-11-28, issue #214).** 5.14 is the one check that reads
`/opt/fbx/state/secrets/launch-terms.json`, and only plan 1zb's custody overlay writes it. If the
host's `cat` of it exits non-zero (the first live run: exit 1, `No such file or directory`), 5.14
fails with a line that names the file and the `cat` error. Every other check still runs and prints
its line, and the run exits 1. A failed SSH connection is not a missing file: ssh's own exit 255
stops the whole run with `FAIL: ssh could not reach the host`, and no check prints after it. The
self-test runs `smoke()` against a stub host whose read of the file exits 1, and against one whose
SSH stops answering at that read.

**Self-test.** `check/pilot_smoke_selftest.py` runs each check against a local stub host, and
also runs the whole `smoke()` against a stub of Kratos, the API, the page, SSH and AWS. That stub
keeps each account's balance as the exchange does: the faucet credits the session's account, a
fill moves both accounts' balances, and `/v1/balance` and the withdrawal refusals read the
session's account, so a run that reaches 5.16 after `a` took faucet coins fails 5.16. It must
print the sixteen numbered checks and exit 0, and exit 1 with one bad answer for each of 5.14 to
5.17. The smoke gives sixteen `PASS` (plan 1x Done-when 8 and the runbook say so).

**Hand-off to plan 1zb (accepted, 2026-11-24):** E.4 makes its withdrawal with a smoke session, as
testers will (S2), not with a withdraw key (#190). The change belongs to plan 1zb, not this plan.

## 10. Out of scope

Mainnet (1m's allowlist, every mainnet rail); operator-verified destinations, since testnet coins
have no value (section 13, finding 2); rails other than `BTC/bitcoin-testnet4`; a failure-reason
field (S14), a confirmation target and email notices; tester funds (plan 1za); the React screen.

## 11. Owner questions, with defaults

1. Settled in round 2: the intent is kept in `localStorage` per account under a Web Lock and survives
   sign-out (rule 5). Left open: a second browser profile shares neither, so only the history
   guard covers it, and only once the server has taken the request. Accept for two testers?
   Recommended default: yes.
2. Add `GET /v1/rails` with live asset limits (S4, S27)? Recommended default: yes.
3. Vendor `qrcode-generator` 2.0.4, pinned by sha256? Recommended default: yes.
4. Should cancelled withdrawals keep counting toward the day limit (S17), or should a cancel return
   the allowance? Recommended default: keep it as it is; the page says so.
5. Keep the limiter at 5 at once and 5 a minute, refusals counted (S10)? Recommended default: yes.
6. Reopen #147, or open a new issue, for 503 `resuming` on writes after a pause (S25)? Recommended
   default: a new issue citing #147 and this plan's spike.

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

## 14. Review round 2 (Codex, `plan1zc-review2-codex.txt`; rulings `plan1zc-answers.md`, Round 2)

Round 1: 11 of 12 fixed; finding 1 stayed open through sign-out (new finding 2). The intent moved
to `localStorage` in 73c47c05.

| # | Finding | Ruling | What changed |
|---|---|---|---|
| 1 | High: two tabs race to store and send | accept | Rule 5's Web Lock with a re-read under it; fail closed without the API; S28 spiked it; F4 two-tab check; section 6 lock line |
| 2 | High: sign-out drops an unresolved intent | accept | Account-scoped key that survives sign-out; rule 9; F4 sign-out check across two accounts |
| 3 | High: clearing on any 4xx | accept | Cleared only by history or the first send's non-429 4xx; a Check's refusal, 429 and 5xx never clear; F4 held-original check |
| 4 | Medium: limits shown stale | accept | Limits on the 5 s poll with an "as of" time and "(not current)"; F3 limit-change check |
| 5 | Medium: `resuming` test nondeterministic | accept | Wording and control-flow check on a fulfilled answer; the real trigger is open, linked to #147; question 6 |

## 15. Review round 3 (Codex, `plan1zc-review3-codex.txt`; rulings `plan1zc-answers.md`, Round 3)

Round 2: 5 of 6 fixed; its finding 1 stayed open through the history clear (new finding 1).

| # | Finding | Ruling | What changed |
|---|---|---|---|
| 1 | High: a clear races a waiting Send | accept | Rule 5 steps 1, 2(b) and 4: every clear runs under the lock, and the counter is bumped on each store and clear; a stale confirmation sends nothing. Spike S29; first F4 check |
| 2 | High: Check could not resend | accept | Two locked branches: step 2 (Send refuses a stored intent) and step 3 (Check re-reads and resends it exactly) |
| 3 | Medium: lock held after sign-out | accept | Step 5: the locked step settles on a session change (request abandoned, intent kept), raced against the never-settling `request`; S29's session case; F4 cross-tab sign-out check |
| 4 | Medium: held-original Check test unreachable | accept | Split into `check_waits_while_the_original_send_holds_the_lock` and `after_the_original_is_abandoned_check_gets_429_or_5xx_and_the_intent_stays` |

## 16. Build review 1 of F4 (Codex, `plan1zc-build-review2-codex.txt`; rulings `plan1zc-build-answers.md`)

| # | Finding | Ruling | What changed |
|---|---|---|---|
| 1 | High: a Send waiting for the lock still sends after Edit or an untick | accept | Rule 5 step 2's first line; F4 check `a_send_waiting_for_the_lock_then_unticked_or_edited_sends_nothing` |
| 2 | High: a withdrawal finished by another tab slips between the history read and `g` | accept | Rule 5 step 1: `g` is read before the history read and must hold at the confirmation and under the lock; F4 check `a_history_read_held_while_another_tab_sends_and_clears_sends_nothing` |
| 3 | High: another tab switches the shared session to another account | accept | Rule 5 step 2s: `/v1/session` under the lock before a store or resend; F4 check `a_session_switched_to_another_account_in_another_tab_sends_nothing`. Build review 3b (account audit): the same switch could show B's deposit address on A's page for one poll, so the deposit-address and deposits answers carry `account` and the page shows them only for its own account (section 3); fbx-api tests and the F4 checks `another_accounts_deposit_address_never_shows_on_this_page`, `another_accounts_deposit_rows_never_show_on_this_page` |
| 4 | High: the clear's two writes can be cut between | accept | Rule 5 step 4: the counter first, then the intent; a failed write keeps "Check"; F4 check `a_counter_write_that_fails_at_a_clear_stops_a_waiting_confirmation` |
| 5 | Medium: the lost-cancel check passes on a non-200 cancel | accept | The check needs the real answer 200 and `cancelled`; a separate 503 case is unknown and not resent |

## 17. Build review 2 of F4 (Codex, `plan1zc-build-review3-codex.txt`; rulings `plan1zc-build-answers.md`, Review round 2)

| # | Finding | Ruling | What changed |
|---|---|---|---|
| 1 | High: the session can switch after step 2s's read, and the CSRF retry resends under the new session | accept | Section 3: `expect_account` on the withdrawal POST and cancel, refused 409 `account` by the exchange before anything is written; the CSRF retry compares accounts; rule 5 step 2(c). fbx-api tests and the F4 check `a_session_switched_after_the_session_read_or_at_the_csrf_retry_makes_no_withdrawal` |
| 2 | High: a storage read failure reads as no intent and counter 0 | accept | Rule 5 step 7: a read failure is its own state on every path; F4 check `a_storage_read_failure_keeps_the_intent_and_opens_no_form` |
| 3 | High: a history answer of another account can clear the intent | accept | Section 3: the withdrawals answer carries `account`; rule 5 step 4(a) uses it only when it is the tab's account. fbx-api test and the F4 check `another_accounts_history_with_the_same_client_id_keeps_the_intent` |

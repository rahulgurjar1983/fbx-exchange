# Plan 1zp: the page in real-money mode

Status: draft plan, 2026-12-04. Risk class B (API, read models, the page), with every
money-facing string treated as class A text: each one is in this plan word for word and checked
in a browser. Gate G17 of the real-money pilot plan. Follows plan 1zn (#315).

## 1. Problem

On a mainnet journal the page says untrue things and hides real funds (measured on `main`,
`deploy/front/site`):

| Where | What it says or does | Why it is wrong on mainnet |
| --- | --- | --- |
| `index.html:13` | "TEST MONEY" pill, always | The money is real |
| `app.js:103`, `1529-1534` | "Testnet coins only ... no value ... Real bitcoin sent here is lost" | Real bitcoin is the only thing taken |
| `app.js:81` | `FUNDS_NETWORK = "bitcoin-testnet4"` | The mainnet rail `bitcoin` is "not supported on this page"; Funds is hidden |
| `app.js:110`, `2151` | A `bc1` address is refused: "This is a real-bitcoin address" | Every valid withdrawal address is refused |
| `app.js:1131` | "Claim faucet" always shown | A mainnet journal has no faucet (spec 1m section 1) |
| `/v1/markets` | No mode, no rails, no faucet flag | The page cannot tell the two instances apart |

## 2. The API (additive, tests first)

**`GET /v1/markets`** (public) gains, all derived from the journal's launch terms and journaled
rail flags; nothing about any account:

- `mode`: `"mainnet"` when the journal's rails are mainnet rails (`Writer::mainnet`), else
  `"certification"`.
- `faucet`: `true` only when the faucet route is mounted, the journal is not mainnet, and its
  houses cover the assets the terms let the faucet pay; an empty list or a house short of a
  claim closes it.
- `rails`: one entry per BTC or USDT rail of the journal: `asset`, `network`, `state` (the
  strictest of `paused`, `closing`, `funding_stop`, else `open`, spec 1m section 5), `minimum`
  (decimal), `finality` (`{"confirmations": 6}` on Bitcoin networks, fbx-custody spec 3a-1;
  `{"finalized": true}` on Ethereum networks, spec 1m section 4), and on a mainnet journal
  `owner_wallet_delay_hours: 24` (spec 1m section 2).

**`GET /v1/rails`** (signed in) gains for each rail, for the signed-in account: `state` and
`finality` as above, `account_day_left` and `exchange_day_left` (decimals, `null` when the limit
is `null`), and `day` (the UTC day they are for).

## 3. The page

The page reads `mode` from `/v1/markets` before it draws anything mode-specific. Until it is
read, the header shows no money label at all.

| Item | Certification (unchanged) | Mainnet |
| --- | --- | --- |
| Header pill | "TEST MONEY", current accent | "REAL MONEY", its own accent token (contrast checked in both themes) |
| Faucet button | shown when `faucet` | never |
| Funds rails | `BTC/bitcoin-testnet4` | `BTC/bitcoin` and `USDT/ethereum`, each by name |
| Rail name | "Bitcoin testnet4" | "Bitcoin mainnet", "USDT on Ethereum" |
| Deposit warning | today's testnet warning | "Send only BTC on the Bitcoin network to this address. Coins sent on another network are lost." (USDT: "Send only USDT on Ethereum to this address. Any other token or network is lost.") |
| Finality | "Credited after the network confirms it ..." | "Credited after 6 confirmations." / "Credited once the block is finalized on Ethereum." |
| Limits | today's line | "At least M BTC (8 decimals). On D (UTC) you can withdraw up to L BTC more; the exchange as a whole up to E BTC more. As of T UTC. Fee: 0 BTC. The exchange pays the network fee." (D is the server's UTC day of that read) |
| Inventory delay | none | "Withdrawals go only to a wallet on the owner's list. A wallet added to the list can be used 24 hours later." |
| Rail not in the journal or not open | "... not supported" | "USDT on Ethereum is not open on this exchange." / "Bitcoin mainnet is paused: deposits are not credited and withdrawals are not sent until it resumes." (closing: "Bitcoin mainnet is closing: no new deposits; withdrawals continue.") (funding stop: "Bitcoin mainnet is not taking new deposits right now; withdrawals continue.") |
| Withdrawal address | testnet4 only | BTC: bech32 or bech32m with `bc` (checksum checked, BIP-173/350); USDT: `0x` and 40 hex, EIP-55 checksum checked when mixed case, sent lower case |
| Fee before confirming | today's line | "Fee: 0 BTC. The exchange pays the network fee." on the review step |
| New address | none | one extra step (section 4) |
| Unknown sender deposit | "from an unknown sender" | "Received, not credited: it came from a wallet that is not on the owner's list. Contact us." |
| A deposit held in suspense (`below_minimum`, `over_limit`, `unassigned_address`, `wrong_asset`, `rail_stopped`) | "Needs operator review: A, not credited (R). The coins are held, not lost; contact us and the operators will credit them or send them back." | "Received, not credited (R); the operators review it. The coins are held, not lost; contact us and the operators will credit them or send them back." (`unknown_origin` keeps the row above) |
| Withdrawal state `ambiguous` | raw word | "Under review: custody reported this withdrawal as failed, but we could not confirm it. The amount stays held until the operators check the chain. It is not lost." (plan 1zo, PR #318) |

Funds in mainnet mode, after the owner's review of the first screenshots (2026-12-04):

- **No sideways overflow.** At 390 px no view is wider than the window. A transaction id or an
  address in a row shows its first 8 and last 8 characters; the full value opens below it and can
  be copied. Every text in the Funds card wraps anywhere, in both modes.
- **One precision per asset.** BTC always with 8 decimals, USDT with 6: the balances card (BTC
  held for withdrawals too, in both modes), the limit line, the confirmation and every row.
- **Rows, as in History.** Deposits and withdrawals are each a list of rows, newest first
  (deposits in the server's order: by block, newest first on each chain; the API gives no time
  that orders a Bitcoin block against an Ethereum one, so the two chains are not interleaved):
  kind,
  amount, status in words, block (or "pending"), the short id; a withdrawal also shows its short
  address, and a requested one its Cancel button on the row.
- **A paused rail** shows its pause line only: no deposit instruction, no address, no withdrawal
  form. A closing rail or a funding stop hides the deposit block and keeps withdrawals.
- **Funds history is account data.** Whenever the mode is known the page reads and shows deposits
  and withdrawals, even when it shows no deposit or withdrawal form for the rail (a rail the page
  does not support, a paused rail, or a journal with no such rail). A held arrival is never hidden
  with the form.
- **Recent activity and History** name every record in words; a record with no words of its own
  reads "Account record", never its record name. Recent activity leaves out balance records.
- **A withdrawal with no transaction yet** shows "No transaction yet" in its id cell.
- **An unknown mode fails closed.** When `/v1/markets` gives no `mode`, an empty one or one the
  page does not know (a mixed-version deploy), the page shows no money label, no faucet, no deposit
  or withdraw block and no mode-specific money words; Funds says: "This exchange did not say
  whether it holds real money, so deposits and withdrawals are not shown here. Reload later."
- **The stack's ambiguous withdrawal is real**: the harness journal adds a BTC withdrawal whose
  failure names a stranger's spend (plan 1zo), checked by the line checker before it is loaded,
  and the browser asserts its row. Each withdrawal request's body names exactly the address shown
  on review.

The phone tab bar, the one-screen layout rules and the 39-item checklist (plan 1zk) are kept.

## 4. A new withdrawal address

Before a withdrawal to an address the account has no completed withdrawal to (a requested,
cancelled or failed one does not count), the review step asks: "This is a new address. Type its last 4 characters to confirm." The request is sent
only when they match, checked again after the send waits for the browser lock and the account
check. One step, no new server state.

**Search, 2026-12-04.** Reputable exchanges protect a new address with an address book and a
delay: Coinbase International (24 h activation), Crypto.com (24 h lock), OKX and Bybit (new
address lock), Binance (whitelist). Spec 1m already gives the server-side half: an address is
usable 24 hours after it joins the owner inventory. The page adds the human check that the
address is the one meant, as hardware wallets ask the user to compare the address's characters.

## 5. Checks

- API: `crates/fbx-api/tests/http.rs` on the mainnet fixture and on a certification journal:
  each new field, its value, and that nothing about an account appears in `/v1/markets`.
- Page: a mainnet-mode stack (the 1zc funds stack with a mainnet journal) and the certification
  stack. In mainnet mode every string and state in section 3 is present, and no "TEST MONEY",
  "testnet", "Testnet", "faucet" or "Faucet" appears in any view. In certification mode the
  reverse: no "REAL MONEY", "Bitcoin mainnet" or "USDT on Ethereum".
- Screenshots of Funds, Trade and Account in mainnet mode, desktop and phone, light and dark,
  graded against the 39-item checklist.

## 6. Not in this plan

USDT custody (only BTC custody exists in code); the page shows USDT on Ethereum as not open
until the journal opens it. The operator's view of `ambiguous` withdrawals (G4).

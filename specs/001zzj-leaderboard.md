# Plan 1zzj: a leaderboard of profit and loss on test money

Status: plan, 2026-12-29. Class B: a read model over the journal and a small table in the identity database. No record, record field, replay rule or snapshot encoding changes. Owner's order: show each account's profit and loss on every non-production exchange, to make the pilot a game about who trades best.

## 1. Build or buy (searched 2026-12-29)

No exchange library gives a leaderboard of one venue's own test money. Trading platforms publish the same shape (rank, name, profit, return, volume) as a JSON list; this plan follows it. The numbers are a fold over journal records, so no database engine or service replaces it.

## 2. The number

Money is micro-USDT. A lot is 10,000 satoshis and a tick is 0.01 USDT, so a holding of `s` satoshis at `p` ticks is worth `s * p / 10,000` micro-USDT, and a fill of `l` lots at `p` ticks is `l * p` micro-USDT.

- Held: for each account and asset, the newest `balance` record's `available + reserved + held`. USDT counts as it is; BTC is valued at the reference price now (`/v1/markets` `reference`; before the first reference, the newest one the fold saw).
- Claimed: each `faucet_credit` adds its USDT plus its BTC valued at the reference price of that claim: the `reference` of the newest `order_accepted` record before it, or, when none came before, the first one after. Holding claimed BTC through a price move is therefore trading result.
- Profit and loss (pnl) = held value now minus claimed value.
- Return = pnl divided by claimed value, in percent.
- Fills, volume (sum of lots times price, in USDT), fees (sum of fill fees) and days active (distinct UTC days with a fill) come from the account's `fill` records.
- Periods: `day` and `week` are the pnl now minus the pnl one day or seven days ago, the last hourly sample before that time; fills and volume are those of the period. `all` starts at the first claim.
- Risk: the account's pnl is sampled at the end of each transaction (records sharing one time) and at each hour; the worst drawdown is the largest fall from the highest pnl so far, where the highest starts at 0 at the first claim. The risk score is pnl divided by the larger of that drawdown and 1% of the claimed value (and at least 1 USDT).
- Deposits and withdrawals are not netted. The faucet is the only money in on a certification exchange. A staging exchange with a deposit rail shows a deposit as profit; this plan leaves it.

## 3. Rules built and left

Built: an account is ranked only with at least 10 fills and fills on at least 2 distinct UTC days (`MIN_FILLS`, `MIN_DAYS`); on `day` and `week` it also needs a fill in the period. The main table is return on claimed funds; a second, `sort=risk`, is the risk score. An account with no fill is listed apart as `never_traded`; one with some fills but not enough is listed apart with its reason. Hidden accounts are not listed at all. The operator's bot is listed apart, marked, never ranked.

Left: seasons and resets, prizes (none: test money), anti-collusion detection, a minimum position size, and netting of deposits. Wash trading between two accounts the same person owns costs fees, which count against pnl, and is not detected.

## 4. Routes

Only where `POST /v1/faucet` exists (not production); elsewhere the paths answer 404.

| Route | Who | Answer |
| --- | --- | --- |
| `GET /v1/leaderboard?period=&limit=&sort=` | anyone | `period` `all` (default), `day`, `week`; `sort` `return` (default) or `risk`; `limit` 1 to 200 (default 50). `{period, sort, rules, reference, as_of, ranked: [{rank, name, pnl, return_percent, risk_score, fills, volume, fees, days}], unranked: [{name, pnl, fills, reason}], operator: [...], watermark, generation}`. Amounts are decimal strings in USDT with 6 places. No account id, key id, email or address. |
| `GET /v1/leaderboard/me?period=` | read | The caller's `{name, hidden, rank, ranked, reason, pnl, return_percent, fills, name_changeable_at}`; `rank` is `null` when unranked. |
| `POST /v1/leaderboard/me` | trade | `{name?, hidden?}`: a public name once (3 to 20 letters, digits or dashes; not starting with `trader-`; unique without regard to case; a short blocked-words list; changeable once a day, `name_changed_today`), and an opt-out from the board. A taken name is `name_taken`, an unfit one `name_unfit`. |

A name not chosen is `trader-` plus 6 hex digits of SHA-256 over a random per-database salt and the account, so a visitor cannot link it to an account id.

Read model: the leaderboard folds the journal's `account_opened`, `faucet_credit`, `balance`, `fill` and `order_accepted` records up to the public cap (the `/v1/trades` gate), in pages, from the last record it folded. It refreshes at most every 30 seconds, on the first read after that, under one lock; the writer is never asked. A failed read is 503.

Names, hidden and the operator mark live in the identity database table `leaderboard_profile` (migration V12) and the salt in `leaderboard_salt`. The operator marks a bot with `UPDATE leaderboard_profile SET operator = true`.

## 5. The page

A Leaderboard view reachable signed out: the periods, a table, the visitor's own row highlighted, a name and opt-out form when signed in, two sentences on how the score is counted, and a line that this is test money with no prizes. The trade view shows the signed-in user's rank and pnl in one small line. It fits a phone.

## 6. Checks (each red before its code)

| Id | Test |
| --- | --- |
| L1 | `the_worked_example_with_two_claims_and_a_price_move_gives_the_documented_number`: two claims at two prices, a trade, a price move; pnl, return, volume, fees, days |
| L2 | `a_claim_held_through_a_price_move_is_trading_result_and_a_never_traded_account_is_unranked` |
| L3 | `ranking_needs_fills_and_days_and_sorts_by_return_or_by_risk` |
| L4 | `periods_count_pnl_since_the_period_start` |
| L5 | `names_are_checked_and_the_default_name_cannot_be_linked_to_the_account` |
| L6 | `no_identifier_leaves_the_board` (unit) and `the_leaderboard_route_leaks_no_account_key_or_address` (HTTP) |
| L7 | `an_api_without_the_faucet_has_no_leaderboard_route` |
| L8 | `a_signed_account_names_itself_once_a_day_and_can_hide` |
| L9 | `mcp: get_leaderboard reads the public route` |

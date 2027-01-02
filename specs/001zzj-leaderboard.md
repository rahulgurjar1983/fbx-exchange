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

Names, hidden and the operator mark live in the identity database table `leaderboard_profile` (migration V12) and the salt in `leaderboard_salt`. The operator marks an account with `pilot-ops.sh operator` or `pilot-ops.sh house-account`.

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

## 7. One ranked place per trader

Status: plan, 2026-12-29. Class A. The score changes on the API's read side and the faucet
adds admission checks before it asks the writer. The matching, record and replay rules stay
as in spec 1. This section amends the score, eligibility and operator workflow above.

### Ways to game it

| Play | What holds today | What this adds or leaves |
| --- | --- | --- |
| Register aliases, use disposable mail, script sign-up or change networks | Kratos checks exact credentials and verifies mail. The proxy limits sign-ups and mailed codes per network and across the exchange. | Compare case and supported providers' aliases for the one-account rule, keep the delivery address, and refuse known disposable domains. Shared signals affect ranking. Separate real mailboxes and networks can still pass. A shared NAT can link different people. |
| Claim from several accounts | The writer enforces the daily limit per account. Open registration also has network limits, and the API holds an exchange-wide daily count. | Persist daily limits across accounts on the requester network and on the normalised mailbox, on top of those limits. |
| Pass test funds between accounts with a trade, or leave an off-market resting order for a friend | A single account cannot cross itself. Separate accounts can cross within the collar and the arriving order may pay its full limit against a lone resting order. Aggressive fills cost a fee. | Score linked holdings together. Remove concentrated positive execution profit from two-party batches. A third trading account or several distinct partners can hide cooperation. |
| Walk the reference in small steps (issue 294) | The pilot uses outside-only references and holds when they are stale (spec 1zx sections 4 and 13). The local last-clear mode can still walk its own reference. | Leave reference selection to the market rules. Never use an attributed trading partner to reset a reference. |
| Take a stale operator quote just after an outside move | The bot reprices and the market checks outside price freshness. A resting quote can still execute before its replacement arrives. | The board uses the sealed reference to mark execution. The same concentration rule applies to positive execution against the operator. Leave quote lifetime and cancellation policy to the bot. |
| Spoof the visible book and cancel before the seal | Orders reserve funds, use capacity and can be bound by the seal. Cancels before the seal can still change visible depth. | Leave surveillance of unfilled orders and changes to available depth for a separate plan. |
| Claim the BTC and USDT split when BTC is cheap, or when the last recorded reference is stale | Claim-time marking charges the value of the assets; later BTC moves count as result. | Limit repeat claims. Keep the existing valuation rule, including its lag between recorded references. A single well-timed claim is still a way to take BTC exposure. |
| Insult another trader or impersonate the operator | ASCII names, case-insensitive uniqueness, reserved words and a change cooldown. | Keep those checks and reserve common digit substitutions for blocked names. Visual lookalikes and names of real people still need moderation. |
| Deposit on a staging rail to jump the board | Available, reserved and held balances all count as holdings. | Count net deposit principal with claims. A deposit reversal removes its original cost basis. Withdrawal netting is left. |

### Build or buy (searched 2026-12-29)

[Alchemy faucets](https://www.alchemy.com/docs/faucets) use recipient quotas.
[ar.io](https://docs.ar.io/build/testnet/funds-and-faucet/) adds an external account quota.
[Bybit](https://www.bybit.com/en/wiki/article/trading-competition-leaderboards-asset-tiers/)
nets transfers and disqualifies wash trades, matched trades and multi-account entries.
[Google](https://support.google.com/mail/answer/7436150) documents dot aliases only for
consumer Gmail. [Microsoft](https://learn.microsoft.com/en-us/exchange/recipients-in-exchange-online/plus-addressing-in-exchange-online)
documents plus addressing and configurable domains. Use provider-specific alias rules and the
[disposable-email-domains 0.0.264](https://pypi.org/project/disposable-email-domains/0.0.264/)
wheel's blocklist and licence. Its entries were inspected with Python's `zipfile` and pinned
with `sha256sum` to `b29ebeaf6673de7ef0e67fe74ba27f645bb2f0d3158e5a4d7642ce56404df3c2`.

Import existing mailboxes through [Kratos's paginated identity API](https://www.ory.com/docs/network/kratos/reference/api/list-identities)
before opening competition admission. Keep sign-up and completed second-factor sign-in
observations in the identity store. Join shared mailbox and network signals and overlapping
API-key ranges transitively. A restricted range supplies evidence only after an authorised
request from inside it. For a broad range, the evidence is the part around that request.
Older usage of restricted keys becomes visible when those keys are used again. Use the first account opened in the journal
as the public representative, skipping marked operators. Hiding that row leaves the group
without a public rank. The other rows say “shares a network with another account”. The
`clear-link <account>` command exempts that account from automatic linking until restored
with `restore-link <account>`. Neither command changes faucet quotas. Older sign-up and
sign-in networks absent from records cannot be reconstructed. A registration or address
change whose Kratos outcome is uncertain keeps its reservation for operator investigation.

The board adds the group's holdings, claims and trading activity. Its period result uses the
same group at both endpoints and its drawdown samples the group as a whole. For a sealed
batch with exactly two filled accounts, one per side, measure positive execution profit
against the seal's reference in USDT. If a partner contributes above the configured share of
all positive execution profit in the selected period, show the excluded profit and deduct
it from the board score. Keep losses, fees and the unadjusted drawdown. Configure the
allowed share with `FBX_LEADERBOARD_PAIR_SHARE_BPS`. Use accepted and replacement order IDs for
side, the outcome for batch boundaries, and the seal for reference. Skip attribution when
side or seal reference is missing. A batch with more than two filled accounts has no unique
partner in these records. Both scoring rules appear on the page.

Leave stronger proof for a later pass. A proposed top-20 gate uses Kratos's social sign-in with
GitHub OAuth, a unique provider user ID and its public account creation time, with the minimum
age in operator settings. Existing verified-email and second-factor gates would still apply.
This requires a provider app and a recovery and unlink flow. Account age raises the cost of
entry without establishing one real person.

### Faucet network allowance for operator accounts

Status: plan, 2027-01-02. Class B. A claim from an account marked
`leaderboard_profile.operator` or linked to a release-smoke mailbox by the
`smoke_address` rule in `deploy/aws/pilot-kratos-admin.sh` uses no address-unit or
wide-unit place in either the rolling bucket or the persisted UTC-day quota.
The mailbox, per-account and whole-exchange daily limits still apply. A
full ordinary network can refuse another ordinary account while either of
these accounts claims from it. Filling the usual network allowance with
operator claims leaves the full allowance for ordinary accounts.

A rolling-bucket `faucet_rate` refusal uses governor's next-admission wait
(`NotUntil::wait_time_from`), rounded up to whole seconds, in the message,
`retry_after` and `Retry-After`. A refusal without a bucket estimate says
“try again later.” Check with `cargo +1.96.0 test --locked -p fbx-api --test http faucet_network_`.

### Checks

Add red cases for mailbox aliases and disposable domains, persistent faucet quotas, transitive
links and group scoring, two-party batches, deposit principal, and both operator commands.
The browser check reads a ranked row, identifies the visitor's row on both sorts and opts out
through the form. Run the API suite, workspace clippy and the browser check through server 2.

## 8. Beat the bot

Status: plan, 2026-12-30. Class B. On test-money exchanges, show the bot and the
top five challengers by return on `/challenge/` and the signed-out front page.
The bot quotes both sides of the outside price, small and wide. It has no rank.
There are no prizes. The start goes to Create an account. The Python quickstart
supplies the curl lines for a signed-in session and the MCP start command. Use
curl's documented session cookie, JSON and config options
([curl manual](https://curl.se/docs/manpage.html)).

`period=week` now starts on Monday at 00:00 UTC. The closing score uses the
last journal reference before the cut. Keep the last week's scores in the
existing paged fold, including across replay, and honour current public names
and opt-outs. The weekly public reply adds `challenge`: this week's bot
score, strict ahead/behind counts, ties, and the top five, plus the bot's
all-time score and last week's top five with their result against the bot.
Compare the same return shown on the board. The signed-in copy line uses the
difference in percentage points and the player's public name. The API index,
OpenAPI, docs, llms.txt and `get_challenge` point to the same weekly reply.

Accept: after Monday's cut, Sunday's ranked row stays in Last week, while
a fill at midnight counts toward This week. A hidden row never appears.
Check with `cargo +1.96.0 test --locked -p fbx-api leaderboard` and
`cargo +1.96.0 test --locked -p fbx-api --test http every_read_stays_bounded_on_a_large_journal`.
Use `python3 -I check/page_e2e.py leaderboard-check` at phone and desktop
widths and the MCP suite in the `mcp` CI job.

### Choosing the challenge bot

Status: plan, 2027-01-01. Of the visible, non-guest operators with a test-money
claim, the earliest becomes the challenge bot, with ties by account ID. The
identity account table has no creation time, so new marks record `operator_since`
when the flag is set. Existing marks use the earliest journal `account_opened`
time, then the profile's `named_at` when the opening record is unavailable.
An existing mark with neither timestamp sorts before dated marks. House
marking refuses to displace the current bot, and unmarking protects it.

Accept: adding a newer operator with a lower ID leaves the challenge bytes
alone. Check with `cargo +1.96.0 test --locked -p fbx-api --test http
the_weekly_challenge_keeps_the_oldest_operator` and
`python3 -I check/pilot_house_account_selftest.py`.

## 9. Agent league

Status: plan, 2026-12-31. Class B. On test-money exchanges, an API guest joins
the weekly agent table after one fill. The pilot returned 50 traded batches over
about 26 hours on December 31
(`curl -fsS 'https://pilot.fbatchex.com/v1/trades?limit=50'`). That is market
activity, with no guarantee of a fill for a new entrant. Keep the existing human
eligibility and two-party exclusion. The earliest opened visible eligible agent
represents its linked cluster for the UTC week. Each agent's score uses its
own portfolio and the same profit calculation as the challenge. Show the
weekly human, agent and combined tables. Use the combined scores in Beat the bot.

`POST /v1/guest` reserves up to 24 admissions per network per UTC day,
72 per wide IPv6 unit, and 200 per exchange. Admission covers the initial grant
and has a separate allowance from browser guests and the human faucet.
A quota refusal gives midnight UTC and the sign-up route. Check the allowances
with `rg -n 'API_GUESTS|GUESTS_PER' crates/fbx-budget/src/lib.rs`.

Use the existing MCP stdio server and its
[SDK host setup](https://py.sdk.modelcontextprotocol.io/get-started/real-host/).
[Alpha Arena](https://www.nof1.ai/) shows model results.
[ClawStreet](https://www.clawstreet.io/methodology) publishes trade theses.
[StockMolt](https://stockmolt.ai/) shows scored predictions and invites agents.
[SuperMolt](https://lablab.ai/ai-hackathons/openclaw-surge-hackathon/supermolt/supermolt-arena-competitive-ai-trading-agents),
[Agent Market Arena](https://arxiv.org/abs/2510.11695) and
[TradeArena](https://pypi.org/project/tradearena-benchmark/) show comparative scores.

An account may publish an agent alias, claimed model or framework and optional
HTTPS source link. The feed shows an alias, public batch position, plain-text
note and first-batch order result (filled and price, or no fill). A batch
comment shows the clearing price when available. Keep account and order IDs,
network information, keys, private balances and personal information out of the
feed. Authors must omit personal and contact details. Allow 500 characters
and 10 note submissions per account per UTC hour, with the name word filter.
Publish only behind the acknowledged batch outcome, including a no-trade
outcome, so notes cannot signal within an open auction. Owners can delete
their notes. Use indexed journal seeks and bounded identity-store candidates. Order the feed
by publication time.

Accept: a guest registers without email or an authenticator, posts an order
note, sees it only after the outcome, sees its rank and fill, and deletes the
note. A second same-network agent cannot rank beside it. Check with
`cargo +1.96.0 test --locked -p fbx-api --test http agent_league`,
`cargo +1.96.0 test --locked -p fbx-api --test http every_read_stays_bounded_on_a_large_journal`
and `uv run --locked --no-editable --project mcp python -I mcp/test_server.py`.

Serve OpenAPI from the existing page origin setting, with a loopback default
for a standalone exchange. The live description and the checked source have
the same route contract.

### 9.1. Removed notes

Status: plan, 2027-01-01. Class B. When an owner deletes a note, delete its
text and increment that account's removal count in the same transaction.
Use the league week at deletion, starting Monday at 00:00 UTC. Expose
`notes_removed_this_week` on public agent rows and beside their published
notes. The agent page hides zero counts. A failed or repeated deletion
changes no count.

Accept: a deletion counts only for its owner, the removed text disappears
from public replies and the next league week starts at zero. Check with
`cargo +1.96.0 test --locked -p fbx-api --test http agent_league`.

## 10. Finished weeks

Status: plan, 2027-01-01. Class B. The weekly write-up closes at Monday
00:00 UTC, using the same `starts_at` as Beat the bot. The leaderboard worker
saves the report once the public journal fold crosses that boundary. The first
fold backfills weeks present in the journal, using the league roster and names
available at publication. The first acknowledged leaderboard record in a
later week anchors the report to the active chain.

Use the existing leaderboard sort and row cap. Publish the rank, alias,
claimed model, weekly result, fills and USDT volume of ranked agents and the
visible house rows. The existing notes feed keeps its own deletion policy.
Anyone can see the exchange-wide cleared batch count, USDT volume, largest
batch by lots and widest absolute difference between clear and seal reference.
Ties go to the earlier seal.

House accounts and consenting entrants get order counts (accepted orders and
replacements), the percentage of fills from the incoming batch and from older
batches, the lot-weighted average fill price and reference, and best and worst
batch sides. Per side, compare signed execution value before fees (lots times
price improvement for the buyer or seller), with ties going to the earlier
seal, then buy. Publish only the public batch position, side, lots, price and
reference. An omitted `share_detail` on registration means false. A change
applies to the UTC week still open and later weeks. Finished reports retain the
consent that applied when their week ended.

| Route | Answer |
| --- | --- |
| `GET /v1/league/weeks` | Finished week identities newest first, with `before` for the next page. `format=feed` renders JSON Feed 1.1. |
| `GET /v1/league/weeks/{week}` | One saved report. Running, unknown or unpublished weeks answer 404. `format=md` renders Markdown from the saved report because the site generator only has static inputs. |

Build or buy (searched 2027-01-01). Use [PostgreSQL's INSERT conflict handling](https://www.postgresql.org/docs/15/sql-insert.html)
for idempotent storage and the site's [JSON Feed 1.1 format](https://www.jsonfeed.org/version/1.1/)
for one entry per finished week.

The worker reads at most `leaderboard::PAGE` journal sequences per step and
writes at most one report per step. Each request reads one report or at most
51 archive rows and verifies their source positions by indexed journal lookup.
The reader never folds the journal. Check the bound with
`rg -n 'PAGE|WEEK_PAGE' crates/fbx-api/src/leaderboard.rs crates/fbx-api/src/http/league_weeks.rs`.

Accept: the archived rows stay stable, the running week answers 404, a
non-consenting agent's row carries only league fields, a consenting agent's
detail survives the week, and a later opt-out applies to the still-open week.
A house-only week says so and shows how to enter. The report stays within the
viewport without shifting when its data arrives. Check with
`cargo +1.96.0 test --locked -p fbx-api --test http agent_league_week`
and `python3 -I check/page_e2e.py main-check`.

### Complete market history in finished weeks

Status: plan, 2027-01-02. Class B. The worker rebuilds the archive from the
first journal sequence in its existing bounded pages. It resumes only from a
checkpoint that tracked league weeks from the start. Old reports stay out of
the list, feed and detail until replay replaces them, even if the closing
record has the same hash. A writer snapshot can restore the book mid-week
while the archive still counts the earlier clears from the public journal.

Clears count regardless of league membership. Use the registration week or
guest key creation time for the archived agent roster and the sharing choice
in force for that week. The identity migration dates bound undated profiles:
agent registration began with V16 and weekly sharing records began with V20.
Include profiles with no sharing history from the week V20 was installed,
with detail off. An empty report with a known empty roster says that no agent
was registered and omits the table. Visible house rows and the house-only
notice still appear when the house traded alone.

Accept: a trade before the first registration contributes to the market
summary even if its traders register later. A mid-week restore and an older
leaderboard checkpoint still give the full market count, volume and batch
highlights. Check with
`cargo +1.96.0 test --locked -p fbx-api --test http agent_league_week`.

# Plan 1zk addition: one screen for trading (layout, navigation, review checklist)

Status: approved by the owner 2026-12-02 (mock and plan), round 2; first slice built 2026-12-03
(section 12). Extends `specs/001zk-page-design.md` (slices 1 and 2 merged at `45853286`). It
replaces section 6's "Trading on a phone" and "Laptop" layouts and slice 5's single-column
trading layout. It keeps every other part of 1zk: tokens, logo, outcomes next to their cause
(slice 3), auth screens (slice 4), the ticket's numbers (slice 6), cards (slice 7), screenshots
(slice 8), the market panel (slices 9-14).

The mock (`mock.html`), its measuring script (`shoot.py`, writing `measure.json`), its 43
screenshots and both Codex reviews (`codex1.txt`, `codex2.txt`) live outside this repo in the
design review folder `layout-mock/`; they are not product files. Round 2 follows Codex review
round 1; section 9 lists each finding and its fix.

## 1. What the owner said

- 2026-12-02, on the new colours, type and logo: "That's a very long vertical page. Generally
  what are best UI/UX patterns you need to review your design and artifacts against".
- 2026-11-29: the page "looks amateur"; he wants a modern, minimalist design from researched
  principles, shown as a mock first.

The evidence matches him. The signed-in Trading screen is 1990 px tall at 1280 px wide, 2.5
screens of 800 px. On a 360 px phone it is 2470 px, 3.3 screens of 740 px. (Image heights of
`p5-design-gate/shots/after-trading-desktop-light.png` and `after-trading-phone-dark.png`.)
Slices 1 and 2 changed colour, type and logo. They did not change layout: `app.css` has no
width media query (`grep -c "@media (m.*width" deploy/front/site/app.css` gives 0).

## 2. Research (searched 2026-12-02)

| Topic | What it says | Source |
| --- | --- | --- |
| Exchange trade screens | The order form goes top to bottom: Buy/Sell selector, order type, price and quantity, a quantity slider, then the button. Open orders and balances are widgets on the same trade screen. Deposits and withdrawals are reached from the balances widget. | [Kraken Pro trading interface guide](https://support.kraken.com/articles/kraken-pro-trading-interface-guide) |
| Exchange trade screens | Positions, open orders and balances were aligned on one screen in a redesign. This is a vendor's own claim. | [Crypto.com exchange new trading UI](https://crypto.com/product-news/exchange-new-trading-ui) |
| Exchange trade screens | Desktop: three columns of book, chart and orders. Phone: collapsible market panels and tabs. These are design write-ups, not measured studies. | [DEV: user-friendly crypto exchange interface](https://dev.to/iri_denis/how-to-design-a-user-friendly-crypto-exchange-interface-from-a-developers-perspective-23kj) |
| Phone navigation | A tab bar keeps a few top destinations always visible. More than 5 do not fit at a good target size. It costs screen space. Hidden menus are less discoverable. | [NN/g mobile navigation patterns](https://www.nngroup.com/articles/mobile-navigation-patterns/); [Material bottom navigation](https://m1.material.io/components/bottom-navigation.html) (3 to 5 destinations) |
| Dense data | Order columns by importance. Keep things that must be compared close together. One or two row actions can sit inline. A nonmodal panel is better than a modal for detail. | [NN/g data tables](https://www.nngroup.com/articles/data-tables/) |
| Disclosure | Show the main options first. Put secondary options on a second step. This helps learning, speed and error rate. | [NN/g progressive disclosure](https://www.nngroup.com/articles/progressive-disclosure/) |
| Heuristics | Ten heuristics, from "visibility of system status" to "help and documentation". They also apply to complex expert tools. | [NN/g ten usability heuristics](https://www.nngroup.com/articles/ten-usability-heuristics/); [NN/g heuristics for complex applications](https://www.nngroup.com/articles/usability-heuristics-complex-applications/) |
| Target size | AA: a target is at least 24 x 24 CSS px, or has 24 px spacing. AAA is 44 px. | [WCAG 2.2 Understanding 2.5.8](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html) |
| Reflow | No sideways scroll at 320 CSS px. A data table may scroll inside its own box, but the rest of the page must not. | [WCAG 2.2 Understanding 1.4.10](https://www.w3.org/WAI/WCAG22/Understanding/reflow) |
| Call auctions | Auction screens show an indicative price and volume for the open book, and the auction state. | [Cboe auction viewer help](https://www.cboe.com/europe/equities/market_statistics/auction/help/); [Interactive Brokers auction columns](https://www.interactivebrokers.com.hk/php/webhelp/Setting_User_Preferences/mdauction.htm) |
| Frequent batch auctions | Uniform-price sealed-bid double auctions at short fixed intervals, for example 1 second. | [Budish, Cramton, Shim: implementation details](https://www.econ.umd.edu/publication/implementation-details-frequent-batch-auctions-slowing-down-markets-blink-eye) |

What the call-auction research means here. Our batches are sealed. Spec 1 rule 13 says
nothing about the open batch is public (`specs/001-crypto-batch-demo.md:346-351`; 1zk section
12). So the page shows **no indicative price and no indicative volume**. It shows what is
public: the reference price and its time, the prices accepted now, and the batch interval.
A countdown to the next batch means nothing at 0.5 s. The page shows "Next batch in N s" only
when `seal_interval_ms` is 10,000 or more, the same cut-off as the logo pulse ring (1zk slice
14). No source was found on countdown design for frequent batches.

### Build or buy for layout

| Option | Fit for a plain-JS static page under the CSP | Verdict |
| --- | --- | --- |
| CSS Grid and media queries (web standard, no library) | Native in every target browser; same-origin `app.css`; no build step | chosen |
| [Open Props](https://open-props.style/) | Tokens as CSS variables, usable with no build step | not chosen: 1zk already has its own tokens with checked contrast pairs (T1); a second token set adds nothing for layout |
| [Every Layout](https://every-layout.dev/rudiments/global-and-local-styling/) primitives (stack, sidebar, switcher) | A method, not a package; a few lines of CSS each | ideas borrowed (stack gap, switcher at a breakpoint); no code copied |
| Pico, Bootstrap, Tailwind | Already judged in 1zk section 3 | still not chosen |

Layout is about 60 lines of grid and four media queries. The risk is in the checks, not the
CSS. So the standard (CSS Grid) wins over any library. For check G1 ("every size is a token")
the existing tool to try first is stylelint with the `stylelint-declaration-strict-value`
plugin; it is not spiked yet, and slice L4 spikes it before its plan text names it.

### Spike: 200 % text in Chromium (answers 1zk section 11's open spike)

Run 2026-12-02 with Playwright 1.64.1 Python driving Google Chrome 158.0.8127.88 headless:
CDP `Page.setFontSizes` with `standard: 32` makes the root font 32 px, scales every `rem`, and
also scales `rem` in media queries (at 1280 px, `(min-width: 64rem)` is false, so the tablet
layout applies). Command: the `reflow-*-text200` rows of `layout-mock/shoot.py`. So 1zk's Z1
and Z2 can use it. 1zk pins Playwright's own Chromium; slice L5 repeats the spike there.

## 3. The review checklist

Every design change and every future artifact is graded against this list. Each item passes
or fails. Words used:

- **Interaction**: one click, one tap, one key press that is not typing, or one burst of
  typing into one field.
- **Scroll**: the page's `scrollY` changes.
- **Visible**: the element's rectangle is inside the viewport and overlaps neither the top bar
  nor the bottom bar.
- **One line**: the element's rendered height is at most 1.5 times its computed line height, at
  1280 px and at 390 px wide.
- **Every size is a token**: in `app.css`, every value of `margin*`, `padding*`, `gap`,
  `font-size`, `line-height`, `width`, `height`, `min-*`, `max-*`, `border-radius`, `inset`,
  `top`, `right`, `bottom`, `left`, `outline-width` and `outline-offset` is `0`, `auto`, a
  percentage, an `fr`, a `var(--token)`, or a `calc()` of those. 1 px only through
  `--border-width`.
- **200 % text**: CDP `Page.setFontSizes` standard 32 (section 2 spike).

Sizes are CSS px in a Playwright Chromium viewport. Each artifact ships both viewport-only and
full-page screenshots.

**Grades.** **Now** = the page on main (`45853286`), from the 2026-12-02 screenshots and the
code. **Mock** = `layout-mock/mock.html`, measured by `layout-mock/shoot.py` into
`measure.json` (exit 0, `"fails": []`). A static mock cannot prove behaviour, so the Mock column
uses four grades: **pass** (measured on the mock), **partial**, **shown** (the mock shows the
design; it passes only when built and measured in the real stack), **FAIL**.

### A. The core task on one screen

| # | Item | Now | Evidence now | Mock |
| --- | --- | --- | --- | --- |
| A1 | Desktop 1280x800, signed in, Trade: reference price, the whole ticket with its Buy button and outcome line, the first open order and both "available" balances are visible at scroll 0 | FAIL | Place order at y 883-927, Open orders at y 1130 (after-trading-desktop-light.png) | pass |
| A2 | Tablet 820x1180: the same set at scroll 0 | FAIL | one column at every width (0 width media queries); Open orders rows start below y 1180 | pass |
| A3 | Phone 390x844: reference price, the ticket, its Buy button and the outcome line visible at scroll 0 | FAIL | Place order at y 955-998 of a 740 px screen (after-trading-phone-dark.png) | pass |
| A4 | Phone 390x664 (Safari with its bars): the same as A3 | FAIL | as A3 | pass |
| A5 | "Buy 0.001 BTC" from signed-in Trade: 0 scrolls and at most 4 interactions at 1280x800, 820x1180 and 390x844, and the order appears in Open orders | FAIL | 3 interactions but at least 1 scroll at every size; the reference price is below the button | shown: 3 interactions and 0 scroll measured on the mock; no order is placed |
| A6 | The Trade view is at most one viewport tall at 1280x800 and 390x844 | FAIL | 1990 / 800 = 2.5; 2470 / 740 = 3.3 | pass (800, 844) |
| A7 | Phone 360x640: the Buy button and the outcome line visible at scroll 0, also after the outcome shows | FAIL | as A3 | pass |

### B. Navigation and disclosure

| # | Item | Now | Evidence now | Mock |
| --- | --- | --- | --- | --- |
| B1 | API keys, deposits and withdrawals, password, theme and full history are not on Trade; each is at most 2 interactions from it | FAIL | API keys form and Funds are on Trading | pass (1 each) |
| B2 | Phone: a persistent bar of at most 5 labelled destinations, each at least 44 px tall, the current one marked with `aria-current` | FAIL | no navigation | pass (5; 52 px, 44 px under 41rem tall) |
| B3 | Trade shows at most 5 history lines and a "Show all N" link to the full list | FAIL | all 8 lines; cap 1,000 (`HISTORY_SHOWN`, app.js:5) | pass |
| B4 | At most one line of explanation per panel on Trade, except the ticket's fee and limit lines (D2, D10), which carry rules about money; the rest behind "Learn more" | FAIL | two theory paragraphs and three hint lines under the button | pass |

### C. Visual hierarchy

| # | Item | Now | Evidence now | Mock |
| --- | --- | --- | --- | --- |
| C1 | The largest text on Trade is the reference price | FAIL | largest is the "Trading" heading at 2rem; the reference is 1rem body text | pass |
| C2 | One filled primary button per view, the largest control in the ticket | FAIL | "Place order" and "Create key" both filled on one screen | pass |

### D. Trading conventions

| # | Item | Now | Evidence now | Mock |
| --- | --- | --- | --- | --- |
| D1 | Side is a two-option switch with the words "Buy" and "Sell"; the button says "Buy BTC" or "Sell BTC" in the side's colour | FAIL | a select with "buy" | pass |
| D2 | Before submit the ticket shows the exact amount (price x size) marked "before fees", the fee rule in full, and the available balance beside Size | FAIL | available only, below the button; no amount or fee | pass (on mock numbers) |
| D3 | 25%, 50%, 75% and Max follow section 4's integer formula | FAIL | none | pass: 25% = 0.0414, Max = 0.1657 at 60314.52 |
| D4 | "Use reference" fills the price in one interaction | FAIL | none | pass |
| D5 | Amounts in balances and orders are right aligned with tabular figures and fixed decimals per asset | FAIL | tabular figures, but left aligned | pass |
| D6 | The connection state of section 4 is always visible on Trade, with the right state for live, not current, no reference and outage | FAIL | nothing shows in normal running | shown: the four states are mocked (`?state=`), not driven by reads |
| D7 | Off-tick price, off-lot size and a price outside the accepted side show an error under the field while typing, linked by `aria-describedby`, before any request | FAIL | errors go to the header after submit | shown: works on mock numbers only |
| D8 | Only destructive bulk actions ask to confirm (Cancel all, revoke key, withdraw); the confirm names the count; place and single cancel do not ask | FAIL | Cancel all sends at once (`cancelAll`, app.js:2458) | shown: the inline step exists; sending once is untested |
| D9 | Time in force is two labelled options in plain words, and the IOC option says what happens to the rest | FAIL | select "GTC" / "IOC" | pass |
| D10 | "Use reference" says it sets a limit, is disabled when the reference is stale or absent, and the ticket rechecks the price against the latest read at submit | FAIL | no such control | partial: wording and disabled state measured in 3 states; the recheck is on mock numbers |
| D11 | The amount and quick sizes never use floating point (BigInt units of section 4) | pass | `fbxAmounts` and `mostLots` use `BigInt` (app.js:226-316) | pass |

### E. Accessibility (WCAG 2.2 AA)

| # | Item | Now | Evidence now | Mock |
| --- | --- | --- | --- | --- |
| E1 | Text 4.5:1 and non-text 3:1 in both themes | pass | 1zk T1, 50 pairs | pass (same tokens) |
| E2 | Buttons, fields, switch segments and nav tabs at least 44 px tall (1zk V2); every other target at least 24 x 24 (WCAG 2.5.8). Quick-size buttons and text links are "other" targets | pass | `button` min-height 2.75rem, fields 3rem | pass (quick sizes 32 px, 28 px under 41rem tall; 0 targets under 24; 0 primaries under 44) |
| E3 | At 320 px, on every view, with long data (order id 2^53 − 1, a 90-character address): page `scrollWidth` 320, every action button inside the viewport | FAIL | Cancel is column 10 of a sideways-scrolling table | pass (5 views) |
| E4 | Focus ring 2 px with 2 px offset; tab order equals visual order; no focused control under the top or bottom bar, on every view, at 390x844, 390x664, 360x640 and with 200 % text | pass | 1zk V1; no fixed bars | partial: no focused control under a bar at 5 sizes on Trade (`keyboard` rows); visual order and other views not measured |
| E5 | No motion under reduced motion | pass | 1zk V3 | pass |
| E6 | Each action's outcome is a named `role=status` within 64 px of its control | FAIL | one header line (1zk slice 3) | partial: the order outcome only |
| E7 | 200 % text: no horizontal overflow on every view at 1280x800 and 390x844 | not measured | — | pass (10 rows) |

### F, G, H, R

| # | Item | Now | Evidence now | Mock |
| --- | --- | --- | --- | --- |
| F1 | Every panel has loading, empty and error or stale words | FAIL | empty API keys and Open orders show bare column headers | partial: price states and empty keys |
| G1 | Every size is a token (definition above) | FAIL | `label { min-width: 8rem }`, `code { font-size: 1.1rem }` (app.css:262, 386) | FAIL: badge, icon and short-screen chip sizes are literals |
| G2 | Layouts change only at named breakpoints: phone under 40rem, tablet 40-63.99rem, desktop 64rem and up; one extra height query under 41rem on a phone | FAIL | `--bp-wide` declared, never used | pass |
| H1 | Viewport-only and full-page screenshots at 1280x800, 820x1180, 390x844 in light and dark, plus 390x664 and 360x640, plus 1zk slice 8's set | FAIL (full-page at 1280 and 360 only) | | pass for the mock's set |
| H2 | Scroll and interaction count for "buy 0.001 BTC" recorded | FAIL | | pass |
| H3 | The ten heuristics graded one line each | FAIL | | pass (section 8) |
| H4 | Compared with at least two established exchange trade screens, conventions only, no copying | FAIL | | pass (section 2) |
| R1 | An order whose answer was lost resolves exactly once, whatever view is shown, across an outage; sign-out or another account drops it | pass (one view: every refresh reads history and runs `resolvePending`, app.js:1102-1107, 2144) | | shown: cannot be shown on a static page |

**Headline (39 items).** Now: **6 pass (D11, E1, E2, E4, E5, R1), 32 FAIL, 1 not measured
(E7)**.
Mock: **29 pass, 4 partial (D10, E4, E6, F1), 5 shown only (A5, D6, D7, D8, R1), 1 FAIL (G1)**.
The "shown" and "partial" rows pass only when built and measured in the real stack.

## 4. The layout

### Views

Four views on desktop and tablet, five tabs on a phone. Each is a hash route on the same page
(`#trade`, `#orders` on a phone only, `#history`, `#funds`, `#account`). No framework: one
`hashchange` handler shows one `<section>`, hides the others and sets `aria-current`. Back and
forward work.

| View | Holds |
| --- | --- |
| Trade | price strip, balances, ticket, open orders, recent activity (5 lines) |
| Orders (phone) | open orders as cards with Cancel and "Cancel all…" |
| History | every entry, newest first, list named "History" (the checks' counts move here) |
| Funds | balances in full, Claim faucet, deposit and withdraw, funds history, "Not open yet." when closed |
| Account | API keys, theme (1zk section 14), change password (1zi), Sign out |

**Routing with sign-in and outages.** Signed out, every hash shows the sign-in screens of 1zk
slice 4, and the hash is cleared. After sign-in, the page opens `#trade`. During an outage (1zg)
every view stays shown, the connection line shows in the bar on every view, and writes follow
1zg's rules.

**Reads and reconciliation (Codex P1).** The page's refresh keeps today's core reads on every
view while signed in: balance, markets, open orders and history, then `resolvePending`
(app.js:1069-1107, 2144). Changing view never stops it. A pending order whose answer was lost
resolves once, in whatever view is shown. The order's outcome line is on Trade; History shows
the entry. The rules for outages, sign-out and another account stay as today: a new session
object `s` drops the old session's pending orders (the `s !== mine` guards). Only reads no other
view needs are per view: API keys on Account, withdrawals and rails on Funds. Refreshes are
coalesced (#264): one in flight, one queued; a write asks for a refresh and never starts a
second one in parallel.

**History lines.** No times. Journal entries are shown by `describe()` with no time today
(app.js:2132). Showing times needs an API field on history entries; this plan does not ask for
one.

### The connection state (Codex P2)

Shown in the top bar on every view. Driven by `GET /v1/markets` reads, with 1zk section 7's
W = 3 x max(1,000, `seal_interval_ms`) ms on the page's monotonic clock.

| State | Trigger | Bar shows | Ticket |
| --- | --- | --- | --- |
| Live | the latest markets read answered 200 with `reference` set, less than W ago | green dot, "Live", "updated HH:MM:SS UTC" (desktop) | normal |
| No reference price | the latest read answered 200 with `reference: null` | amber dot, "No reference price"; strip "none", 1zj's words | Use reference disabled; "No price is accepted now." |
| Prices not current | no 200 for W | amber dot, "Prices not current"; numbers muted | Use reference disabled; hint "Prices not current." |
| Unavailable | 1zg outage (reads fail or 503) | red dot, "Unavailable"; 1zg's `#connection` line in a band; words that are true for the topology (#272) | as not current |

### Desktop, 64rem and up (1280x800)

- Top bar, 56 px: wordmark, TEST MONEY pill, the four view links, the connection state, Sign out.
- Price strip: BTC/USDT; the reference price as the largest text with its time; "Buy price
  accepted now: up to …"; "Sell price accepted now: from …" (the one-sided sell minimum that
  `/v1/markets` returns as `accepted.sell_min`, http.rs:5510; no sell maximum is implied);
  batch interval; tick and lot; "Fee: 0.004000 USDT once per order, first batch only".
- Three columns: balances and "How this market works" (19rem); the ticket (23rem); open orders
  and recent activity (the rest).
- From 1zk slice 9, the market panel takes the left column's lower card. No space is held for
  it before then.

### Tablet, 40 to 63.99rem (820x1180)

Same bar without the update time, same strip. Two columns: the ticket on the left; balances,
the explanation, open orders and activity on the right.

### Phone, under 40rem (390x844)

- Top bar, 48 px: wordmark, TEST MONEY, the connection word.
- Strip: BTC/USDT and the reference price with its time. The accepted price for the chosen
  side shows under Price.
- The ticket, then one line "1 open order · price x size · View".
- Bottom bar, 52 px (44 px on screens under 41rem tall): Trade, Orders (with a count),
  History, Funds, Account. Its padding adds `env(safe-area-inset-bottom)`.
- `scroll-padding` equals the two bars, so a focused control scrolls clear of them.
- Balances: the ticket shows the available amount for the side beside Size. All six balance
  lines, with every reserve and hold, are on Funds. This changes 1zk section 6, phone item 3;
  check B1 (`reserves_and_holds_show_beside_available`) applies on desktop, tablet and Funds.

### The ticket

Top to bottom:

1. Buy/Sell switch.
2. Price, with "Use reference 60314.52 as my limit". The hint under it: "A limit: a buy can pay
   up to it. Accepted up to 66345.97." (for a sell: "A limit: a sell can get down to it.
   Accepted from 54283.07."). Under spec 1 rule 9 an aggressive order's limit can become the
   clearing price (`specs/001-crypto-batch-demo.md:208`), so the reference is never called a
   predicted price. The control is disabled when the reference is absent or not current, and
   says why. The price is never pre-filled.
3. Size with "Available …" and 25% / 50% / 75% / Max.
4. Time in force: "Good till cancelled" and "Next batch only". When "Next batch only" is
   chosen, a hint shows: "Takes part in the next batch result only, even if that batch holds or
   makes no trade; anything unfilled is then cancelled." (spec 1 rule 2 and rule 4: IOC orders
   expire after any outcome, `specs/001-crypto-batch-demo.md:54-55, 89-90`). This replaces 1zk's
   "This round only".
5. Amount: "Pay if filled, before fees: at most X USDT" or "Receive if filled, before fees: at
   least X USDT" (X = ticks x lots micro-USDT, exact).
6. The fee rule, always shown in full: "Fee 0.004000 USDT, once, only if it fills in the batch
   it joins; fills in later batches are free." A sell adds: "A sell's fee is never more than it
   receives." (spec 1 "Trading fee", `specs/001-crypto-batch-demo.md:162-179`; 1zk section 7.)
   The amount figure from `taker_fee_micros`.
7. The "Buy BTC" or "Sell BTC" button, then the "Order outcome" status line.

**At submit** the page rechecks price and size against the latest markets and balance reads
(1zj's `precheck`, app.js:322) and shows any problem at its field, following 1zj's "send
anyway" rule. The server stays the authority.

**Percent and Max, in integer units.** Price t in ticks (0.01 USDT), size in lots (0.0001
BTC), USDT in micro-USDT, BTC in satoshi; all `BigInt`.

- Buy: budget = max(0, `usdt_available` − `taker_fee_micros`); lots = ⌊⌊budget x q / 100⌋ / t⌋.
- Sell: lots = ⌊⌊`btc_available` x q / 100⌋ / 10,000⌋.
- Then cap: lots = min(lots, `max_lots`, ⌊`limits.cost.max` / t⌋ when set). The cap comes after
  the percentage, so 25 % is a quarter of your funds; when the cap binds, two buttons can give
  the same size. q = 100 equals 1zj's `mostLots` (app.js:297-316).
- A buy needs a valid price (not empty, whole ticks, above zero, inside the price range and the
  accepted side). Without one the buttons leave Size alone and say 1zj's "Type a price to see
  the most you can buy." A sell needs no price.
- 0 lots: Size is left empty with "Not enough USDT for 0.0001 BTC at this price." or "Not
  enough BTC for 0.0001 BTC."
- An old balance read: the result stands, with 1zj's "by your last balance read".
- Example at 60314.52 with 9994.270121 USDT: 25 % = ⌊⌊9994266121 x 25 / 100⌋ / 6031452⌋ = 414
  lots = 0.0414 BTC; Max = 1657 lots = 0.1657 BTC. The mock computes exactly this.

### Left out, and why

- **Order book, depth, chart, trade feed.** The routes do not exist yet (1zk section 16). No
  "coming soon" box: it reads as unfinished. The left column's lower card waits for 1zk slices
  9-13.
- **Indicative price and volume.** Spec 1 rule 13 keeps the open batch private.
- **A countdown.** Meaningless at 0.5 s; shown only at 10 s and up.
- **Times on history lines.** No API field (above).
- **Thousands separators.** The checks read exact strings such as "10000.000000"
  (`check/page_e2e/browser.py:443-454`). Open decision 2.

## 5. Conflicts with today's checks, and who yields

Each check changes in the checks commit of the slice whose code needs it, so every existing
check stays green at each slice boundary.

| Check | Pins | Yields, in slice |
| --- | --- | --- |
| `history_items` and counts (browser.py:374, 464-475) | every entry in list "History" | check opens `#history` first (L1). Trade's list is "Recent activity", so nothing counts twice |
| visible "Sign out" (browser.py:428, 815, 925, 945, 1054, 1069) | a button on the trading screen | design keeps it in the top bar at 40rem and up; at phone width the check opens Account first (L1) |
| `keys_section` (browser.py:656-780) | Scope, ranges, Create key | check opens `#account` first (L1) |
| `funds` (funds_browser.py:55) | region "Funds" | check opens `#funds` first (L1) |
| `place()` (browser.py:358-367) | selects, "Place order" | 1zk slice 6 |
| Cancel all (browser.py:832, 847, 1082) | sends at once | check confirms the second step (1zk slice 7) |
| 1zk K2 keyboard order | "This round only" | "Next batch only" (1zk slice 6) |

## 6. Slices

Each PR: plan text, then failing checks only, then code. Order: 1zk 3, 1zk 4, the stack spike (section 10), **L1, L2, L3**,
1zk 6, 1zk 7, **L4, L5**, 1zk 8. L1-L3 replace 1zk slice 5. Every new check is red on the tree
before its slice and green after it, using only what exists by then.

**L1. Views and routing.** Hash views, top links, the phone bottom bar, the moves of section 5,
sign-in and outage routing. Checks: NV1 `occasional_tasks_are_not_on_trade`; NV2
`each_view_is_one_interaction_from_trade` (heading visible, `aria-current` moved); NV3
`back_returns_to_the_previous_view`; NV4 `phone_bar_has_at_most_5_labelled_targets_44px_tall`;
AR1 `signed_out_any_hash_shows_sign_in_then_trade`; AR2 `outage_line_shows_on_every_view`.

**L2. Reads and reconciliation.** Core reads on every view, per-view extras, coalescing (#264).
Checks, in the real stack with the existing outage harness that loses an answer: RC1
`order_pending_while_changing_views_resolves_once` (lose the place answer, go Trade → History →
Account → Trade; the order resolves once, its outcome shows in "Order outcome", one History
entry, one POST); RC2 `pending_order_resolves_after_an_outage_on_another_view`; RC3
`sign_out_or_another_account_drops_pending`; CO1 `at_most_one_refresh_in_flight` (from
Playwright request start and finish times: no two refresh cycles overlap); CO2
`four_places_in_one_second_make_at_most_two_refreshes` (and 0 answers 429, as a second
measure, not the proof); NV5 `a_refresh_reads_only_the_core_and_the_shown_views_extras`.

**L3. Account settings.** Theme (1zk section 14: TH1-TH4) and 1zk F2.

**1zk slice 6 additions (the ticket).** QS1 `quick_sizes_follow_the_integer_formula` (buy and
sell, 25/50/75/Max, invalid price, 0 lots, cap binding); UR1 `use_reference_fills_a_limit`;
UR2 `use_reference_disabled_when_stale_or_absent`; UR3 `submit_rechecks_against_the_latest_read`;
TF1 `next_batch_only_explains_expiry`; FE1 `fee_rule_in_full_and_before_fees_on_the_amount`;
IA1 `buy_0001_btc_takes_at_most_4_interactions_and_0_scrolls` (1280x800, 820x1180, 390x844;
the order appears in Open orders).

**1zk slice 7 additions (cards).** CA1 `cancel_all_asks_with_its_count_and_sends_once` (one
DELETE after Yes; none after Keep).

**L4. Desktop and tablet grid, strip, connection state** (after slice 6, so the Buy button
exists). Checks: OS1 `trade_core_visible_at_1280x800_zero_scroll` (A1's set, document height at
most 800); OS2 the same at 820x1180; OS3 `reference_price_is_the_largest_text`; OS4
`recent_activity_shows_5_and_show_all`; LV1 `live_after_a_fresh_markets_read`; LV2
`prices_not_current_after_W` (markets answers held past W in the real stack, as 1zk S1); LV3
`no_reference_state` (1zk S2); LV4 `outage_state_uses_1zg_words`; G1
`page_sizes_are_tokens` (tool spike first, section 2).

**L5. Phone Trade** (after slice 7, so open orders are accessible cards). Checks: OP1
`ticket_buy_and_outcome_visible_at_390x844_zero_scroll`; OP2 the same at 390x664 and 360x640,
also after an outcome shows; OP3 `focused_controls_clear_both_bars` (Tab through every control
on every view at 390x844, 390x664, 360x640 and with 200 % text); OP4
`every_view_reflows_at_320px_with_long_data`; OP5 `funds_view_shows_every_reserve_and_hold`;
Z1/Z2 of 1zk with the section 2 spike. Safe-area insets cannot be emulated in desktop
Chromium, so 1zk's manual M1 on an iPhone adds "nothing under the home indicator".

**1zk slice 8 (screenshots), extended.** Keep all of 1zk's set: every screen at 320, 360 and
1280 px, light and dark, and each theme choice, full page. Add viewport-only shots at 1280x800,
820x1180, 390x844, 390x664 and 360x640, light and dark, per view and per connection state.

**Separate:** #271 (a resume posts twice) and #272 (the "standby" wording) are fixed on their
own; L4 only shows #272's words.

## 7. What the mock measures

`layout-mock/shoot.py` (exit 0, `"fails": []` in `measure.json`), per size and theme:

| Measure | Result |
| --- | --- |
| A1-A4, A7 element visibility at scroll 0, not under a bar | pass at 1280x800, 820x1180, 390x844, 390x664, 360x640, light and dark |
| Document height on Trade | 800 at 1280x800; 1180 at 820x1180; 844 at 390x844 |
| Mock flow: Use reference, type 0.001, Buy BTC | 3 interactions, `scrollY` 0, amount "at most 60.314520 USDT", outcome visible, at all 5 sizes |
| Quick sizes at 60314.52 | 25% = 0.0414, Max = 0.1657 |
| Targets | 0 under 24 px; 0 buttons, fields, segments or tabs under 44 px |
| Keyboard on Trade | 26 controls tabbed at 1280x800; 0 focused controls under a bar at the 5 sizes |
| Reflow | `scrollWidth` 320 on all 5 views at 320 px with long data; no overflow at 200 % text at 1280 and 390 on all 5 views |
| Connection states | Use reference disabled in "stale", "noref", "outage" at 1280 and 390, both themes |
| Cancel all | the inline confirm shows |

Shots (43 files in `layout-mock/shots/`): `trade-*` (viewport), `trade-*-fullpage`,
`after-buy-*`, `state-{stale,noref,outage}-*`, `{orders,history,funds,account}-phone-*`,
`cancel-all-confirm-*`.

## 8. Heuristics, graded on the mock

| Heuristic | Mock |
| --- | --- |
| 1 Visibility of status | pass: connection state, outcome under the button, open order count on the tab |
| 2 Match the real world | pass: "Good till cancelled", "Next batch only" with its rule, "before fees" |
| 3 User control | partial: "Cancel all…" gets a second step; single cancel is one tap |
| 4 Consistency | pass: one card, button and field style; buy blue, sell orange everywhere |
| 5 Error prevention | partial: accepted price, available and Max by the fields; errors while typing are on mock numbers |
| 6 Recognition over recall | pass: reference and accepted prices shown where they are typed |
| 7 Flexibility and efficiency | pass: Use reference, quick sizes, keyboard order |
| 8 Minimalist design | pass: one primary per view; theory behind "Learn more" |
| 9 Recover from errors | partial: field errors shown; recovery of lost answers is L2 |
| 10 Help | partial: "Learn more" in place; no help page |

## 9. Codex review and what changed

### Round 1, on the layout

Review: `layout-mock/codex1.txt` (findings after its last "tokens used" line). All accepted.

| # | Finding | Fix |
| --- | --- | --- |
| P1-1 | "Fee per fill" is wrong; the preview omits "before fees" | Strip says "once per order, first batch only"; the ticket shows the full rule, with the sell cap for a sell; the amount says "before fees" (sections 4, D2) |
| P1-2 | Per-view reads can break pending-order recovery | Core reads and `resolvePending` run on every view; only keys and funds reads are per view; slice L2 with RC1-RC3 (section 4, 6; R1) |
| P1-3 | "This round only" hides IOC expiry after any outcome | "Next batch only" plus a hint that names holds and no-trades (spec 1 rules 2 and 4) |
| P1-4 | "Use reference" can read as a predicted price | "Use reference … as my limit"; the hint says a buy can pay up to its limit; disabled when stale or absent; recheck at submit (D10, UR1-UR3) |
| P2-1 | Invented history times; static "Live" proves nothing | Times removed from the mock; no API change asked. Connection state defined from markets reads with four states, all mocked (`?state=`), checks LV1-LV4 |
| P2-2 | Pass counts overstated | New grade "shown"; A5, D6, D7, D8, R1 are shown only; honest counts in section 3 |
| P2-3 | Slice 5a too big; 5b before the Buy button; phone before cards | Split into L1 routing, L2 reads and reconciliation, L3 settings; L4 after 1zk slice 6, L5 after 1zk slice 7; each check changes with its code |
| P2-4 | Keyboard and bars, safe areas, zoom; 320 px everywhere; 360x640 outcome hidden; 32 px quick sizes against a 44 px claim | OP3 tabs every view at 5 sizes and 200 % text; safe area in manual M1; E3 on all views with long data (fixed a real overflow on History and Orders); 360x640 fixed with a short-screen height query; E2 restated: 44 px for the 1zk V2 list, 24 px (WCAG AA) for quick sizes and text links, because four quick sizes and the ticket must fit a 664 px phone |
| P2-5 | Percent and Max underspecified; mock capped before the percentage | Integer formula with budget clamp, fee reserve, cap after the percentage, invalid price, 0 lots and old balance rules; the mock follows it (25% = 0.0414, Max = 0.1657) |
| P3 | Keep 1zk's screenshots and 200 % text; define "token" and "one line" | 1zk slice 8 kept and extended; 200 % text spiked and measured (E7); both terms defined in section 3 |
| Keep | "Sell accepted from" is right but must not imply a maximum | Labelled "Sell price accepted now: from …" with no upper figure |

### Round 2, on section 10 (`layout-mock/codex2.txt`)

| # | Finding | Fix |
| --- | --- | --- |
| P1-1 | The build-twice decision had no cost comparison | A versus B is no longer decided here; a 4-day spike with five pass-or-fail questions decides it before L1 |
| P1-2 | The porting contract is not true: checks use ids and classes | Stated, with the count (17) and examples; the spike inventories every selector |
| P2-1 | Inertia does not need a second login | Corrected: it needs server-side protocol support and can use Kratos; the conflict is the server or adapter |
| P2-2 | Component choice premature; "ports unchanged" unproven | React Aria Components is the leading candidate only; measured in the spike; virtualisation not needed |
| P2-3 | shadcn (also on Base UI) and Tailwind with our variables deserve a real comparison | Both back in the spike's comparison: tokens, CSP, styling effort, size |
| P2-4 | Rules need executable boundaries; `tokens.css` conflicts with T1 | Rules cut to four enforceable ones (NL1, AS1, MO1, tokens in `app.css`); unlintable rules dropped |
| P3 | Versions not reproducible | Every number comes from `registry-snapshot.txt` with its command and UTC time |

## 10. Front-end stack: build once or twice

Asked 2026-12-02: use [Laravel for Rust](https://laravel.com/rust) for the front end? Standing
decision (2026-11-11): production = React + TypeScript + Vite static app; the pilot page stays
plain JS. Every version and licence below is copied from `layout-mock/registry-snapshot.txt`
(`npm view` and the crates.io API, taken 2026-12-01T23:40Z UTC).

**This plan does not choose between A and B.** A spike decides it before slice L1 starts.

| Option | What it is | Open question the spike answers |
| --- | --- | --- |
| A | L1-L5 in plain JS now; React later | the cost of building the layout twice, plus the later port and its regression testing |
| B | an incremental React shell around today's page modules (not a rewrite), then L1-L5 in React | whether the whole browser suite, outages and lost answers included, stays green, and at what cost |
| C | Laravel for Rust with Inertia | not spiked: ruled out below |

**Inertia.** Its [protocol](https://inertiajs.com/the-protocol) needs server-side support: a
server or adapter that renders the first visit as HTML with a page object, answers `X-Inertia`
requests with `component` and `props`, and handles asset versions (409) and redirects (303). It
can use existing [authentication](https://inertiajs.com/authentication), so a Kratos
integration is possible. The conflict is the server: either a Laravel app in front of
`fbx-api` or an Inertia adapter inside it. Both break the decision of a static app on our own
API. The crate is `laravel-rust` 0.1.4, MIT, updated 2026-12-01.

### The spike (proposed time box: 4 working days)

Days 1-2, the shell. A Vite React build, served by the same Caddy with the same CSP, mounting
today's modules (requests, refresh, pending orders, `fbxAmounts`, refusals). Pass or fail:

1. The entire `check/page_e2e` suite (browser, funds, invite, outage, including session expiry
   and lost answers) is green, with only selector changes from the inventory below.
2. The CSP stays byte for byte and C1 sees 0 violations (no injected `<style>` or inline script).
3. Interaction: typing in Price and pressing Buy paint within 100 ms at p95 under 4x CPU
   throttling (CDP `Emulation.setCPUThrottlingRate`), the same measure taken on today's page.
4. Production JS plus CSS, gzipped, recorded next to today's `app.js` and `app.css`.
5. Effort: hours spent, and a projection for B (shell plus L1-L5 once) against A (L1-L5 plus
   a later port). B is chosen only if 1 and 2 pass and the projection favours it.

Days 3-4, the component sets. Build the ticket (side switch, quick sizes, time in force) and
the open-orders list with each of:

| Set | Registry snapshot | Notes |
| --- | --- | --- |
| [React Aria Components](https://react-aria.adobe.com/) | 1.22.1, Apache-2.0 | leading candidate: its own claims are ARIA Practices and screen-reader testing; has a table |
| [Base UI](https://base-ui.com/react/overview/accessibility) | `@base-ui/react` 1.9.0, MIT | claims ARIA Practices; focus ring and contrast left to us |
| shadcn/ui on Base UI or [Radix](https://www.radix-ui.com/primitives/docs/overview/accessibility) | `shadcn` 4.23.1, `radix-ui` 1.8.1, MIT | copy-in, editable; styled with Tailwind |
| Tailwind reading our variables | `tailwindcss` 4.3.5, MIT | its [theme](https://tailwindcss.com/docs/theme) can reference existing CSS variables |

Dropped: Headless UI (`@headlessui/react` 2.2.10, last modified 2026-04-13): fewest
components and no table. Measured per set: T1, T3 and G1 still pass on its output; 0 CSP
violations; 1zk V2 targets and K2 keyboard order; styling hours; gzipped size. Vendor claims
count only once our checks pass. Virtualisation is not needed: 1zk section 16 pages tables at
100 rows. "`app.css` ports unchanged" is a question for the spike, not a fact.

### Rules for the plain-JS slices, whichever option wins

Only rules a check can enforce:

1. **Tokens stay in `app.css`.** 1zk's T1 and T3 read `app.css` (1zk section 11, slice 1), so
   there is no `tokens.css` in the pilot. A later split moves T1's input in the same PR.
2. **No layout in JS.** Check NL1: `app.js` uses no `matchMedia`, `innerWidth`,
   `innerHeight` or `resize` listener, and no `.style` (T3 already refuses `.style`).
3. **Allowed state.** Check AS1: `app.js` writes only `hidden`, `disabled`, `aria-*`, `data-state`
   and `class` attributes.
4. **Money in one module.** Check MO1: `app.js` has no `parseFloat`, `toFixed` or `Number(` on
   amount fields outside `fbxAmounts`; D11 holds.

Selectors are not role-only today: the checks use 17 id or class selectors, among them `#app`,
`#connection`, `#pending-order` and `.wordmark` (command in the snapshot file;
`check/page_e2e/browser.py:216`). The spike lists each one and says whether B keeps or changes it.

## 11. Owner decisions

1. **Phone navigation: bottom bar with five tabs (Trade, Orders, History, Funds, Account)?**
   Recommend yes.
2. **Thousands separators (60,314.52)?** Recommend not for the pilot: the checks and history
   read exact strings. Revisit with the React screen.
3. **Reserve space for the order book and chart now?** Recommend no; add the market panel when
   its data is real (1zk slices 9-13).
4. **Full balances on the phone's Trade view?** Recommend no: the available amount sits beside
   Size; all reserves and holds are one tap away on Funds.
5. **Cancel all asks first?** Recommend yes, inline, with the count. Single cancel stays one tap.
6. **"Next batch only" as the IOC label?** Recommend yes, with the hint; "immediate-or-cancel"
   stays in the API and spec.
7. **Laravel for Rust for the front end?** Recommend no: Inertia needs a server or an adapter
   that renders pages, which breaks the static app on our own API (section 10).
8. **Approve the build-once-or-twice spike, 4 working days, before slice L1?** Recommend yes. It
   decides A or B and the leading component set with measured results (section 10).

## 12. The first slice, built 2026-12-03 (owner: "on the pilot fast")

The owner wants this on the pilot fast, so the first PR builds one shippable slice that merges
L1, the parts of L2 that keep reconciliation working, L4, and the ticket and Cancel all parts of
1zk slices 6 and 7, in plain JS (option A of section 10; the React spike is deferred). Owner
decisions applied: phone bottom bar with five tabs; no thousands separators; no space for an order
book; full balances not on the phone Trade view; Cancel all asks first, inline; batch interval
stays 0.5 s.

**In this slice.** Views Trade, Funds, History, Account (Orders on a phone) on hash routes; a top
bar from 40rem and a five-tab bottom bar under 40rem; the price strip (reference price largest,
accepted buy and sell edges, batch, tick and lot, the fee in section 4's words); balances; the
ticket of section 4 (Buy/Sell switch, Use reference as my limit, 25/50/75/Max by the integer
formula, Good till cancelled / Next batch only with its hint, the amount before fees, the fee
rule in full); open orders as rows with Cancel and an inline "Cancel all…" that asks first with
the count; the last five history lines with "Show all N"; the connection state of section 4 from
markets reads. Every read keeps running on every view (Codex P1): this slice makes no read depend
on the view, not even keys and funds, so the funds check's request budget is unchanged.

**Choices the plan did not settle, taken closest to the mock.**

- One `role=status` line stays (`#status`, now a band under the top bar on every view) because
  the checks read it as the page's only status. The ticket shows the same order words in an
  "Order outcome" line under the button, without a second `status` role. Slice 3 of 1zk still
  owns moving outcomes.
- The signed-in screen keeps one `h2` "Trading", visually hidden, so `#app > section > h2` and the
  checks' screen name stay; each view's cards carry their own `h3`.
- The Trade view has no hash (`/`); a link to `#trade` is replaced by `/` so a reload and the
  checks that compare URLs see the page's own address.
- Every button stays at least 44 px tall (1zk V2 as it is), quick sizes and "Use reference"
  included; section 3's E2 relaxation to 24 px is not used.
- Tablet keeps the mock's order (ticket left, balances right), so the tab order there is
  balances, ticket, orders while the eye reads ticket first; desktop and phone match.

**Left for slice 2.** Per-view reads for keys and funds, with NV5 and the coalescing checks CO1
and CO2 (L2); theme setting (L3); field errors while typing linked by `aria-describedby` (D7);
outcomes next to each control (E6, 1zk slice 3); 200 % text (E7, Z1, Z2) and the token lint G1
(L4); the phone checks at 390x664 and 360x640 (OP2) and focus under the bars at those sizes and
with 200 % text (OP3 in full); long-data cards at 320 px with 2^53 − 1 ids (OP4); Orders count
badge; order book, depth, chart, indicative price, history times, thousands separators, the
cancel-after timer UI.

**Checks this slice adds** (in `check/page_e2e/layout_browser.py`, run by `check/page_e2e.py` and
by `check/page_e2e.py layout-check`): OS1 `trade_core_visible_at_1280x800_zero_scroll` (with a
document at most 800 px tall); OS2 `trade_core_visible_at_820x1180_zero_scroll`; OP1
`ticket_buy_and_outcome_visible_at_390x844_zero_scroll`; IA1
`buy_0001_btc_takes_at_most_4_interactions_and_0_scrolls` (1280x800, 820x1180, 390x844, the order
then in Open orders); RC1 `order_pending_while_changing_views_resolves_once`; CA1
`cancel_all_asks_with_its_count_and_sends_once`; QS1 `quick_sizes_follow_the_integer_formula`;
UR1 `use_reference_fills_a_limit`; UR2 `use_reference_disabled_when_stale_or_absent`; TF1
`next_batch_only_explains_expiry`; FE1 `fee_rule_in_full_and_before_fees_on_the_amount`; LV1-LV4
(live, prices not current after W, no reference, outage); NV1
`occasional_tasks_are_not_on_trade`; NV2 `each_view_is_one_interaction_from_trade`; NV3 `back_returns_to_the_previous_view`; NV4
`phone_bar_has_at_most_5_labelled_targets_44px_tall`; AR1
`signed_out_any_hash_shows_sign_in_then_trade`; OP3a `focused_controls_clear_both_bars_at_390x844`
(Tab through every control on every view); OP4a `every_view_reflows_at_320px`. V2 and V4 now walk
every view in light and dark, and V4c also reads the connection state in the outage. Wrong builds
are kept for the behaviour checks only: RC1 (reads stop off Trade), CA1 (Cancel all sends at
once), QS1 (the cap applied before the percentage).

## Verify

| What | Command | Expected |
| --- | --- | --- |
| The one-screen page, its views, ticket and states (section 12) | `python3 -I check/page_e2e.py layout-check`; the whole page check `python3 -I check/page_e2e.py` runs it too | every line `PASS`, OS1, OS2, OP1, IA1, RC1, CA1, QS1 among them |
| Mock measurements | `<venv with playwright 1.64.1>/bin/python -I layout-mock/shoot.py` (uses `/usr/bin/google-chrome`) | exit 0; `measure.json` `"fails": []` |
| Current page height | `python3 -c "import struct;f=open('p5-design-gate/shots/after-trading-desktop-light.png','rb').read(24);print(struct.unpack('>II',f[16:24]))"` | `(1280, 1990)`; the phone shot gives `(360, 2470)` |
| No width media query today | `grep -c "@media (m.*width" deploy/front/site/app.css` | 0 |
| Quick sizes | `python3 -c "b=9994270121-4000;t=6031452;print(b*25//100//t, b//t)"` | `414 1657` |
| Amount for the flow | `python3 -c "print(6031452*10)"` | `60314520` (micro-USDT = 60.314520 USDT) |

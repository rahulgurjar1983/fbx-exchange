# Plan 1zk: a calm, readable trading page (design only)

Status: draft plan, 2026-11-29. Risk tier B: the page's look, layout and where its messages
appear; no API, engine or record change. This PR is plan text only: `deploy/front/site/` is NOT
touched, and no CSS, page code, Docker or cargo work is in it. Source: the design brief in
`~/claude/fbx-next/pilot-guide/design/design-brief.md` (with `tokens.css` beside it), revised after
Codex review round 1 (last section). Code read at `0973c7c6` (main). A mock of this direction
exists on a design canvas (phone light, phone dark, sign-in, laptop); it is illustrative only,
and this plan is the authority where they differ.

Depends on: plan 1zj (branch `feat/page-price-hints`, the price panel's data) before slice 5;
plan 1zg slice 3 (#250, the page through an outage) before slice 2; plan 1zi (#245, password
change) is restyled by slice 3 if it has merged by then.

## 1. Problem, with today's evidence

The page (`deploy/front/site/`: `index.html` 20 lines, `app.css` 66, `app.js` 2,021; `wc -l`)
works and its checks are strict, but it is hard to use on a phone:

1. **No design layer.** `app.css` has four colour variables (`--fg --bg --muted --line`,
   app.css:1-15) and nothing else: no type or spacing scale, no component styles. Buttons and
   inputs are browser defaults, about 30 px tall (`shots/signin-phone-360.png` in the brief).
2. **Flat order.** "FBX" (`index.html:11`, `h1`) is the largest thing on every screen. Labels sit
   inline with an 8 rem minimum (app.css:31-34). Trading is one column of blocks in this order:
   market line, Balances, Claim faucet, Funds, Order, two theory paragraphs, Open orders, Cancel
   all, API keys, History, Sign out (app.js:653-691). The order form comes after Funds.
3. **Outcomes are far from their cause.** Every write's outcome goes to the one header line
   `p#status` (`index.html:12`, `say` app.js:174-182), so on a phone it is off screen after
   "Place order" or "Cancel". The checks read it as the only `role=status` (`status_line`,
   check/page_e2e/browser.py:378-379).
4. **The ticket hides what you need.** No reference price, no prices accepted now, no available
   balance next to Size, no Max, no amount. First use (2026-11-29) saw 5 `collar` refusals and a
   1 BTC sell against 0.1 BTC held (plan 1zj section 1; #213 item 3). Side and time in force are
   lower-case selects with `buy`/`sell` and `GTC`/`IOC` (app.js:661-662).
5. **Tables on phones.** Open orders has 10 columns, `nowrap`, in a scrolling block
   (app.css:39-50; app.js:678 and 1658-1668). Cancel is the last column, so a phone user swipes
   sideways to reach it.
6. **Field errors go to the header.** "the price must be a whole number of 0.01 USDT…" and the size
   sentence are `say()` calls (app.js:1786-1789), not messages at the field.
7. **One colour fails contrast.** `[role="alert"]` is hard-coded `#b3261e` (app.css:64-66): 2.75:1
   on the dark background `#15171a` (app.css:11), under the 4.5:1 of WCAG 1.4.3. (Computed with
   `check-contrast` in section 5; 6.54:1 in light.)
8. **No progressive disclosure.** API keys and the theory paragraphs sit at the same level as the
   ticket.

What already works, and stays:

- Price, Size and the withdrawal amount already use `type="text"` with `inputmode="decimal"`
  (app.js:671-672, 1316).
- Amounts are exact decimals from `BigInt` helpers (`fbxAmounts`, checked by `amounts()`,
  browser.py:1218-1233); values such as "10000.000000" are exact on purpose and the checks assert
  them (browser.py:443-454). The design keeps full precision.
- A lost order answer already says "outcome unknown: reading your orders and history", reads
  orders and history, and offers Retry only if the order is still unresolved (app.js:1800-1805);
  plan 1zg slice 3 (#250) adds `#pending-order` and resends on the same order number by itself.
- A withdrawal's outcome is already shown inside the withdraw box (app.js:1299).
- The sign-up note shows every recovery and session line above the form (app.js:351-363), as the
  check requires (browser.py:286-301).

## 2. The hard limit: the CSP

Header, served for the page's files (`deploy/front/Caddyfile:13`,
`deploy/aws/Caddyfile.pilot.j2:23`), and pinned byte for byte by the check (`CSP`,
browser.py:23; `headers()`, browser.py:1196-1203):

```
Content-Security-Policy "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'"
```

What it allows, exactly:

- `default-src 'self'` is the fallback for the fetch directives this header does not set:
  `script-src`, `style-src` (with `-elem` and `-attr`), `img-src`, `font-src`, `connect-src`,
  `media-src`, `worker-src`, `manifest-src`, `frame-src`. So scripts, style sheets, images, fonts
  and fetches load only from the page's own origin. Without `'unsafe-inline'`, inline `<script>`,
  `<style>` elements and `style=""` attributes are refused; without `'unsafe-eval'`, `eval` is
  refused; `data:` URLs for images and fonts are refused.
- It is not a fallback for `frame-ancestors`, `base-uri` or `form-action`; the header sets those
  itself (`'none'`, `'none'`, `'self'`). `object-src` is set to `'none'` explicitly.
- Writing one CSS property from script (`el.style.color = …`) is not refused; `setAttribute("style",
  …)` and `style.cssText` are (MDN, `style-src-attr`). The design uses neither: every state is a
  class or an attribute (`hidden`, `aria-*`, `data-*`) styled in `app.css`.
- The QR code is SVG built with `createElementNS`, coloured by `fill` attributes
  (app.js:978-1001), not by style; that is evidence only for SVG attributes, not for styling in
  general.

So the design needs no CSP change, and the CSP stays byte for byte. Each slice proves it in a real
browser under the deployed header: every browser context installs the `securitypolicyviolation`
listener that `funds_browser.py` already uses (`CSP_WATCH`, funds_browser.py:46-50) and the run
fails on any violation (check C1, section 8).

## 3. Build or buy (searched 2026-11-29)

| Option | Fit | Verdict |
| --- | --- | --- |
| Hand-written CSS on tokens (this plan) | one same-origin `app.css`, no build step, no inline style, any selector the checks need | chosen |
| Pico CSS (classless build, MIT, light and dark, CSS variables; picocss.com) | no build step, a plain style sheet that could be vendored under `vendor/` | not chosen: it restyles every bare element its own way (form controls, `article`, `nav`), so the page would carry its rules plus ours to override them; its contrast and target sizes are not the pairs in section 5; no source found on its behaviour under a strict CSP |
| Water.css, Simple.css, Sakura (classless) | same shape as Pico | same reasons; none has buy/sell or order-ticket parts |
| Bootstrap 5 (precompiled CSS) | vendorable, no build step | not chosen: about 230 KB for a page of six screens, and its tokens would have to be overridden to reach our pairs |
| Tailwind CSS | needs a build step (or the Play CDN, refused by the CSP and by "no external files") | refused |
| GOV.UK Frontend | strong form patterns, which section 4 cites | its brand (font, crown) is for UK government services only; patterns are borrowed, not code |

Why hand-written wins here: the page has no build step and must keep none (plan 1h), every file is
same-origin under the CSP above, and the risky part is not CSS volume but the pairs, sizes and
selectors the checks pin. Those are stated here as tokens and measured by checks, which a
framework would not remove. Tokens follow the shape of the W3C Design Tokens Community Group
format (name, value, type) so the React screen can reuse `tokens.css` later.

## 4. Principles, with sources

| Principle | Why here | Source |
| --- | --- | --- |
| One main action per screen; clear hierarchy | one column of equal blocks on Trading | NN/g, visual hierarchy |
| A small fixed type and spacing scale (8 px base) | no scale today | Refactoring UI; Atlassian spacing |
| Text 4.5:1 | the dark alert is 2.75:1 | WCAG 2.2 SC 1.4.3 |
| Borders, focus rings and icons 3:1 | fields must be visible | WCAG 2.2 SC 1.4.11 |
| Never colour alone; buy and sell always carry a word | colour-blind users | WCAG 2.2 SC 1.4.1 |
| Targets at least 24 px (AA), main controls 44 px | buttons are about 30 px | WCAG 2.2 SC 2.5.8; Apple 44 pt; Material 48 dp |
| No sideways scroll at 320 CSS px (= 1280 px at 400 % zoom) | Open orders scrolls | WCAG 2.2 SC 1.4.10 |
| Text resizes to 200 % without loss | rem sizes | WCAG 2.2 SC 1.4.4 |
| Labels above fields, hint and error linked to the field | errors go to the header | GOV.UK text input and error message |
| Show system status next to its cause | outcomes off screen | NN/g heuristic 1 |
| Prevent errors: balance, Max and accepted prices by the field | today's refusals | NN/g slips; plan 1zj |
| Hide advanced parts, never facts that explain money | keys, theory | NN/g progressive disclosure |
| Rows you act on become cards on phones | Open orders | NN/g mobile tables |
| Visible focus, never hidden by a sticky bar | keyboard users | WCAG 2.2 SC 2.4.7, 2.4.11 |
| Status messages reach assistive tech without focus moving | outcome boxes | WCAG 2.2 SC 4.1.3 |
| Little motion; none under reduced motion | calm finance UI | web.dev prefers-reduced-motion |
| Light and dark from the device | partly done | web.dev prefers-color-scheme |
| System fonts | zero bytes, fits the CSP | web.dev font best practices |

## 5. Direction and tokens

Direction (a description, not an acceptance test; the tests are in section 8): calm and neutral,
dense only where the numbers are. Ink on white, or light on near-black. The one accent is ink,
used for main buttons and focus. Colour carries meaning only: buy blue, sell orange, each always
with the word "Buy" or "Sell"; danger; success; and the amber TEST MONEY band. System fonts with
tabular figures. One main action per screen; each outcome next to the control that caused it.

Scales (`tokens.css`): type 12/14/16/20/24/32 px (in rem), weights 400/500/650; spacing
4/8/12/16/24/32/48/64; radius 4/8/12/pill; targets 44 px, fields 48 px; motion 120/200 ms, 0 under
reduced motion; one card shadow in light, none in dark; `system-ui` stack, `ui-monospace` for ids,
keys and addresses. A self-hosted web font would add about 100 KB and nothing for the task.

**Contrast.** Ratios are WCAG 2.2 contrast ratios, `(L1 + 0.05) / (L2 + 0.05)`, with relative
luminance `L = 0.2126 R + 0.7152 G + 0.0722 B` over linearised sRGB channels (`c/12.92` if
`c ≤ 0.04045`, else `((c + 0.055)/1.055)^2.4`), as defined in WCAG 2.2 "relative luminance" and
"contrast ratio". Every value below was recomputed for this plan from `tokens.css` by a script
that reads the file (none taken from the first draft); the same pairs become check T1. Need: 4.5
for text, 3.0 for non-text. Result: 50 pairs, 0 fail.

New tokens added in this round (none existed before): `accent-hover`, `buy-hover`, `sell-hover`,
`danger-hover`, `on-danger`, `on-success`, `field-bg`, `placeholder`, `disabled-bg`,
`disabled-text`, `disabled-border`. No existing token changed value: every existing pair already
met its need when recomputed.


| Kind | Foreground | Background | Use | Light | Ratio | Dark | Ratio | Need |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| text | text | bg | body text, numbers, headings | #14171C / #FFFFFF | 17.96 | #E9EBEF / #0E1014 | 15.95 | 4.5 pass |
| text | text | surface | body text, numbers, headings | #14171C / #F6F7F9 | 16.76 | #E9EBEF / #16191F | 14.75 | 4.5 pass |
| text | text | surface-2 | body text, numbers, headings | #14171C / #ECEEF2 | 15.46 | #E9EBEF / #1E222A | 13.35 | 4.5 pass |
| text | text-muted | bg | hints, labels of secondary values, times | #596270 / #FFFFFF | 6.17 | #9BA3B0 / #0E1014 | 7.49 | 4.5 pass |
| text | text-muted | surface | hints, labels of secondary values, times | #596270 / #F6F7F9 | 5.75 | #9BA3B0 / #16191F | 6.92 | 4.5 pass |
| text | text-muted | surface-2 | hints, labels of secondary values, times | #596270 / #ECEEF2 | 5.31 | #9BA3B0 / #1E222A | 6.27 | 4.5 pass |
| text | buy | bg | Buy word and arrow | #1F5FC4 / #FFFFFF | 6.01 | #78AEFF / #0E1014 | 8.43 | 4.5 pass |
| text | buy | surface | Buy word and arrow | #1F5FC4 / #F6F7F9 | 5.61 | #78AEFF / #16191F | 7.79 | 4.5 pass |
| text | buy | surface-2 | Buy word and arrow | #1F5FC4 / #ECEEF2 | 5.18 | #78AEFF / #1E222A | 7.06 | 4.5 pass |
| text | sell | bg | Sell word and arrow | #B54708 / #FFFFFF | 5.43 | #FF9F5A / #0E1014 | 9.39 | 4.5 pass |
| text | sell | surface | Sell word and arrow | #B54708 / #F6F7F9 | 5.06 | #FF9F5A / #16191F | 8.68 | 4.5 pass |
| text | sell | surface-2 | Sell word and arrow | #B54708 / #ECEEF2 | 4.67 | #FF9F5A / #1E222A | 7.86 | 4.5 pass |
| text | danger | bg | field error message, Rejected | #B42318 / #FFFFFF | 6.57 | #FF7A6E / #0E1014 | 7.49 | 4.5 pass |
| text | danger | surface | field error message, Rejected | #B42318 / #F6F7F9 | 6.13 | #FF7A6E / #16191F | 6.92 | 4.5 pass |
| text | danger | surface-2 | field error message, Rejected | #B42318 / #ECEEF2 | 5.66 | #FF7A6E / #1E222A | 6.27 | 4.5 pass |
| text | success | bg | Accepted, Filled | #067647 / #FFFFFF | 5.69 | #4CC38A / #0E1014 | 8.60 | 4.5 pass |
| text | success | surface | Accepted, Filled | #067647 / #F6F7F9 | 5.31 | #4CC38A / #16191F | 7.95 | 4.5 pass |
| text | success | surface-2 | Accepted, Filled | #067647 / #ECEEF2 | 4.90 | #4CC38A / #1E222A | 7.20 | 4.5 pass |
| text | on-accent | accent | primary button | #FFFFFF / #14171C | 17.96 | #0E1014 / #E9EBEF | 15.95 | 4.5 pass |
| text | on-accent | accent-hover | primary button, hover | #FFFFFF / #343A44 | 11.45 | #0E1014 / #FFFFFF | 19.04 | 4.5 pass |
| text | on-buy | buy | Buy button, checked Buy, buy tag | #FFFFFF / #1F5FC4 | 6.01 | #0E1014 / #78AEFF | 8.43 | 4.5 pass |
| text | on-buy | buy-hover | Buy button, hover | #FFFFFF / #1A4FA3 | 7.80 | #0E1014 / #9CC4FF | 10.66 | 4.5 pass |
| text | on-sell | sell | Sell button, checked Sell, sell tag | #FFFFFF / #B54708 | 5.43 | #0E1014 / #FF9F5A | 9.39 | 4.5 pass |
| text | on-sell | sell-hover | Sell button, hover | #FFFFFF / #963B07 | 7.18 | #0E1014 / #FFB57F | 11.03 | 4.5 pass |
| text | on-danger | danger | danger button (Revoke), Rejected badge | #FFFFFF / #B42318 | 6.57 | #0E1014 / #FF7A6E | 7.49 | 4.5 pass |
| text | on-danger | danger-hover | danger button, hover | #FFFFFF / #951D13 | 8.53 | #0E1014 / #FF9A90 | 9.32 | 4.5 pass |
| text | on-success | success | Accepted / Filled badge | #FFFFFF / #067647 | 5.69 | #0E1014 / #4CC38A | 8.60 | 4.5 pass |
| text | warning-text | warning-bg | TEST MONEY band, warning banner | #5C4200 / #FFF1C7 | 8.35 | #F7D27A / #3A2C06 | 9.37 | 4.5 pass |
| text | disabled-text | disabled-bg | disabled control label | #596270 / #ECEEF2 | 5.31 | #9BA3B0 / #1E222A | 6.27 | 4.5 pass |
| text | placeholder | field-bg | placeholder | #596270 / #FFFFFF | 6.17 | #9BA3B0 / #0E1014 | 7.49 | 4.5 pass |
| text | text | field-bg | typed value | #14171C / #FFFFFF | 17.96 | #E9EBEF / #0E1014 | 15.95 | 4.5 pass |
| text | qr-dark | qr-light | QR on its plate | #000000 / #FFFFFF | 21.00 | #000000 / #FFFFFF | 21.00 | 4.5 pass |
| non-text | focus | bg | focus ring (2 px offset: the ring touches only the background) | #14171C / #FFFFFF | 17.96 | #E9EBEF / #0E1014 | 15.95 | 3.0 pass |
| non-text | focus | surface | focus ring (2 px offset: the ring touches only the background) | #14171C / #F6F7F9 | 16.76 | #E9EBEF / #16191F | 14.75 | 3.0 pass |
| non-text | focus | surface-2 | focus ring (2 px offset: the ring touches only the background) | #14171C / #ECEEF2 | 15.46 | #E9EBEF / #1E222A | 13.35 | 3.0 pass |
| non-text | focus | warning-bg | focus ring (2 px offset: the ring touches only the background) | #14171C / #FFF1C7 | 15.96 | #E9EBEF / #3A2C06 | 11.40 | 3.0 pass |
| non-text | border-strong | bg | field, switch and checkbox border | #757D89 / #FFFFFF | 4.16 | #6E7684 / #0E1014 | 4.16 | 3.0 pass |
| non-text | border-strong | surface | field, switch and checkbox border | #757D89 / #F6F7F9 | 3.88 | #6E7684 / #16191F | 3.85 | 3.0 pass |
| non-text | border-strong | surface-2 | field, switch and checkbox border | #757D89 / #ECEEF2 | 3.58 | #6E7684 / #1E222A | 3.48 | 3.0 pass |
| non-text | disabled-border | disabled-bg | disabled field border | #757D89 / #ECEEF2 | 3.58 | #6E7684 / #1E222A | 3.48 | 3.0 pass |
| non-text | danger | bg | field error border and icon | #B42318 / #FFFFFF | 6.57 | #FF7A6E / #0E1014 | 7.49 | 3.0 pass |
| non-text | danger | surface | field error border and icon | #B42318 / #F6F7F9 | 6.13 | #FF7A6E / #16191F | 6.92 | 3.0 pass |
| non-text | danger | surface-2 | field error border and icon | #B42318 / #ECEEF2 | 5.66 | #FF7A6E / #1E222A | 6.27 | 3.0 pass |
| non-text | buy | surface | checked buy segment against the ticket | #1F5FC4 / #F6F7F9 | 5.61 | #78AEFF / #16191F | 7.79 | 3.0 pass |
| non-text | buy | bg | checked buy segment against the ticket | #1F5FC4 / #FFFFFF | 6.01 | #78AEFF / #0E1014 | 8.43 | 3.0 pass |
| non-text | sell | surface | checked sell segment against the ticket | #B54708 / #F6F7F9 | 5.06 | #FF9F5A / #16191F | 8.68 | 3.0 pass |
| non-text | sell | bg | checked sell segment against the ticket | #B54708 / #FFFFFF | 5.43 | #FF9F5A / #0E1014 | 9.39 | 3.0 pass |
| non-text | success | surface | outcome box edge and icon | #067647 / #F6F7F9 | 5.31 | #4CC38A / #16191F | 7.95 | 3.0 pass |
| non-text | danger | surface | outcome box edge and icon | #B42318 / #F6F7F9 | 6.13 | #FF7A6E / #16191F | 6.92 | 3.0 pass |
| non-text | warning-text | surface | outcome box edge and icon | #5C4200 / #F6F7F9 | 8.77 | #F7D27A / #16191F | 12.12 | 3.0 pass |

Rules the pairs rely on, each a check (T2):

- A fill colour is only ever under its own `on-` colour. Normal text on a fill is a fail the table
  rules out: for example `text` `#E9EBEF` on dark `buy` `#78AEFF` is 1.89:1.
- The focus ring is 2 px with a 2 px offset, so it touches only the background it sits on (the
  four `focus` rows), never a fill.
- `border` (`#DCE0E6` / `#2B3039`) is decoration only (card edges); nothing needs it to be seen.
- Disabled controls are held to 4.5:1 too, although WCAG exempts them, and they also carry the
  `disabled` attribute.
- Skeleton blocks during boot are decoration and carry no text.

Colour blindness: blue and orange are a common choice for users who cannot tell red from green,
but no simulation proves every user can tell them apart, so side is never shown by colour alone:
the word "Buy" or "Sell", an arrow, and for the switch a checked state with a ✓. The pilot's
testers are asked once whether they can tell the sides apart (section 8, M1).

## 6. Layouts

### Sign in, sign up, verify, second factor, authenticator code, password change

- One centred card, 24 rem wide, 16 px gutters on a phone; the wordmark "FBX" with "Pilot" and a
  TEST MONEY pill; the screen's heading ("Sign in", "Sign up", "Verify your email", "Second
  factor", and 1zi's screens) as today; stacked labels; 48 px fields; one full-width main button;
  the other path as a text button; `#alert` (`role=alert`, app.js:282) right above the main
  button.
- **Sign up:** the note "Before you sign up" keeps all five lines visible, in full, above the
  form, in a quiet surface box. Nothing about recovery is collapsed.
- **Second factor:** the key stays one uninterrupted Base32 string in mono inside the
  `aria-label="Authenticator secret"` element (it may wrap on screen; it gains no spaces or
  breaks in its text), with a "Copy key" button whose outcome "Copied" shows next to it for
  `COPIED_MS` (2,000 ms, app.js:57). The QR stays an SVG `role=img` on a white plate.
- **Boot:** while `/sessions/whoami` has not answered, a card with the heading area held and the
  line "Connecting…"; `#app` keeps `aria-busy`.
- **Outage:** the states plan 1zg slice 3 (#250) defines (`#connection` "temporarily unavailable",
  "you stay signed in"), restyled, words unchanged.

### Trading on a phone, top to bottom

1. **Sticky bar:** "FBX Pilot", the amber TEST MONEY band, the page status (`#status`, for
   messages no control caused: session ended, signed out, records recovered), `#connection`, and a
   visible "Sign out" button (no menu, so the checks' `get_by_role("button", name="Sign out")`
   keeps working). `scroll-padding-top` equals the bar's height so focus is never under it.
2. **Price panel** (section 7).
3. **Balances:** "USDT available" and "BTC available" in bold; directly under each, the amounts
   that explain why the rest is not available: "USDT reserved", "Fee reserved", "BTC reserved",
   "BTC held for withdrawals", all visible, all with today's labels and exact values; the
   freshness line under them. Nothing in a Details box.
4. **Get test funds:** the "Claim faucet" button (name unchanged) with its outcome line.
5. **Ticket:** a Buy/Sell switch (a radio group named "Side": "Buy", "Sell"); Price with the
   accepted price as its hint and "Use reference"; Size with "Available …" and "Max"; the amount
   line and fee line (section 7); time in force as a radio group named "Time in force": "Good till
   cancelled", "This round only"; one full-width button "Buy BTC" or "Sell BTC" in the side's
   colour; the order outcome box right under it.
6. **Open orders:** a list of cards (section 9).
7. **History:** every entry as today (newest first, up to `HISTORY_SHOWN` 1,000, app.js:5 and
   1745), fills marked with a "Fill" tag; no "Show more" cap, because the checks count entries.
8. **Funds:** the region "Funds" stays visible. With a rail open it shows deposit and withdraw as
   today. With none it shows one line, "Deposits and withdrawals: not open yet.", instead of
   today's "…are not open on this exchange." (app.js:917), and no controls.
9. **Collapsed** (`<details>`): "API keys (advanced)" and "How batch pricing works" (today's two
   theory paragraphs).

### Laptop (at least 1024 px)

Three columns inside 72 rem: price panel and balances; ticket and its outcome; open orders. History
spans below as a list in rows; Funds and the collapsed parts come last.

## 7. The price panel and the ticket's numbers

**Data.** No new route. The panel reads the fields plan 1zj adds to `GET /v1/markets`
(`specs/001zj-price-hints.md` section 4 on `feat/page-price-hints`; `markets` in
`crates/fbx-api/src/http.rs`), all decimal strings rounded by the server, no float:

| Field | Meaning | No reference |
| --- | --- | --- |
| `reference.price` | the reference the engine would use for a place now (spec 1 rule 3) | `reference` is `null` |
| `reference.time` | the time that price is from (last clear, or the feed quote), RFC 3339 UTC | — |
| `accepted.buy_max` | highest buy price the collar accepts now, already rounded inwards to a tick | `accepted` is `null` |
| `accepted.sell_min` | lowest sell price the collar accepts now, rounded inwards | `accepted` is `null` |
| `collar_percent` | the collar in force, `"10"` | present |
| `taker_fee_micros`, `seal_interval_ms`, `tick`, `lot`, `max_lots` | already served | present |

The server already withholds a reference that is too old: none when the last clear is 10 minutes
old or more and the feed quote is 10 seconds old or more (`reference`,
`crates/fbx-api/src/reference.rs`; `LAST_CLEAR_AGE`, `QUOTE_AGE`, `crates/fbx-budget/src/lib.rs:19-23`).

**States**, each with its trigger and words. The words are plan 1zj's (section 5 there); this
plan styles them and does not change them.

| State | Trigger | Shows |
| --- | --- | --- |
| current | the latest `/v1/markets` read answered 200 with `reference` set, within the window W | reference price and "from HH:MM:SS UTC"; the accepted price for the side chosen |
| no reference | the latest read answered 200 with `reference: null` | "Reference price: none now; orders are refused until the exchange has one." and "No price is accepted now." |
| stale | the latest read did not answer 200, or no read has answered 200 for longer than W | the last values, muted, with "Prices not current." |
| outage | reads fail or answer 503 (plan 1zg) | as stale, plus 1zg's `#connection` line |

W = 3 × max(1,000, `seal_interval_ms`) ms: three of the page's refresh intervals (app.js:617 and
727), with `seal_interval_ms` from `/v1/markets`. The ticket still sends in every state; the
server is the authority and refuses with the fresh edge (1zj P7).

**Amounts, exact.** Price is in ticks of 0.01 USDT and size in lots of 0.0001 BTC, so price × size
is a whole number of micro-USDT (0.01 × 0.0001 = 0.000001): `ticks × lots`, in `BigInt`, shown
with `fbxAmounts.usdt` (6 decimals). No fee is folded into it.

- Buy: "You pay if filled: at most X USDT, before fees." Everyone in a batch gets one price, so a
  buy pays its limit or less.
- Sell: "You receive if filled: at least X USDT, before fees."
- Fee line, from `taker_fee_micros` (4,000, `EngineConfig::spec1`,
  `crates/fbx-core/src/engine.rs:46`), in words from spec 1's fee rule
  (`specs/001-crypto-batch-demo.md`, "Trading fee"): "Fee: 0.004000 USDT once if this order fills
  in the batch it joins; nothing if it fills later while resting. A sell's fee is never more than
  it receives."
- Max: plan 1zj's numbers. Buy: ⌊(`usdt_available` − fee) / price⌋ lots, at most `max_lots`; sell:
  ⌊`btc_available` / lot⌋, at most `max_lots`. Max writes that size into Size; with no valid price
  a buy's Max is disabled with 1zj's hint "Type a price to see the most you can buy."

## 8. Outcomes next to their cause, per action

Each outcome region is a `role=status` element with an accessible name, present (empty) from the
moment its screen renders, so a change is announced without moving focus (SC 4.1.3). It holds the
same sentences as today; only where they appear changes. "Next to" is measured: at 360 × 740, after
the action, the region is inside the viewport and its rectangle is within 64 px of the control's.

| Action | Region (accessible name) | Where | Unknown outcome |
| --- | --- | --- | --- |
| Place order | "Order outcome" (holds 1zg's `#pending-order` and the Retry button) | under the Buy/Sell button | "outcome unknown: reading your orders and history", then Retry; 1zg's "not confirmed yet" lines |
| Price or size not valid | the field's own error, linked by `aria-describedby` | under the field | — |
| Cancel one order | the card's state line, and "Open orders outcome" | in the card; under the Open orders heading | "outcome unknown: reading your orders; the cancel is not sent again" |
| Cancel all | "Open orders outcome" | beside Cancel all | "…cancel all is not sent again" |
| Claim faucet | "Faucet outcome" | beside the button | "outcome unknown: reading your balance" |
| Create, confirm, revoke key | "API keys outcome" (the new key stays in `#new-key`) | under the key form | "outcome unknown: revoke any key you do not recognise and create it again" |
| Withdraw, Check | the withdraw box, as today (app.js:1299) | in the withdraw box | "may or may not have been taken" + Check |
| Copy key, Copy address | "Copied" beside the button | beside the button | — |
| Sign in, sign up, verify, enrol | `#alert` (`role=alert`) | above the main button | — |
| Sign out | page status in the sticky bar ("signed out", "sign-out failed…") | the bar holds the button | — |

"wait for your last request's answer" and "too many requests; wait a moment" go to the region of
the control that was pressed. Sentence case is drawn by CSS (`::first-letter`), so the text in the
page, which the checks read, does not change.

## 9. Order and key cards

A card per open order, in a list named "Open orders": a side tag ("Buy" or "Sell", filled, with
its on- colour), price × size, "order N · seq N" (lower case, as the checks read it,
browser.py:448), batch ("in the open batch" or "batch N"), queued requests, fee reserve, and a
44 px "Cancel" button always inside the card. Nothing is truncated: long values wrap. "Cancel all"
is always shown, as today (the checks press it at browser.py:832, 847 and 1082).
Keys become a list named "API keys" of the same shape. A refresh updates cards in place by order
id, so a focused Cancel keeps focus.

## 10. Checks a restyle would break, and who yields

From `grep -n "get_by_\|status_line\|open_rows\|select_option" check/page_e2e/*.py`:

| Check (file:line) | Pins | Yields |
| --- | --- | --- |
| `disclosure_before_the_form`, browser.py:286-301 | five recovery lines visible, exact text, above Email | design |
| main flow, browser.py:411-416 | secret matches `[A-Z2-7]{16,64}`; no `img` or `otpauth:` link; QR `role=img` | design |
| `headers()`, browser.py:23, 1196-1203 | the CSP byte for byte | design |
| `settled`, browser.py:382-383; funds_browser.py:787 | `#app[aria-busy]` | design |
| `heading()` calls | headings "Sign in", "Sign up", "Second factor", "Trading" | design |
| browser.py:421; invite_browser.py:112 | "a seal every N second(s)" | design |
| browser.py:443-454 and others | balance labels and exact values | design |
| `history_items`, browser.py:374 and counts at 464-475 | list "History", every entry | design (no cap) |
| browser.py:832, 847, 1082 | "Cancel all" always present | design |
| browser.py:428, 815, 925, 945, 1054, 1069 | a visible "Sign out" button | design (no menu) |
| browser.py:441; funds_browser.py | "Claim faucet" | design |
| browser.py:1040, 1046, 1161; invite_browser.py:41 | one `role=alert` per form | design |
| `funds`, funds_browser.py:55 and its texts | region "Funds" and its lists | design |
| browser.py:448; 1zg outage_browser.py:258 | "seq N", "order N" in the order's row | design |
| `status_line`, browser.py:378-379, with every `status_line(page)` call (browser.py:501-1141; funds_browser.py:160, 2177-2237; outage_browser.py on #250) and browser.py:881 | one `role=status` | check, slice 2: `outcome(page, name)` |
| `keys_section`, browser.py:656-780 | Scope, ranges, Create key visible | check, slice 4: open "API keys (advanced)" first |
| `place()`, browser.py:358-367 | `select_option` on Side and Time in force; "Place order" | check, slice 5: radios and "Buy BTC"/"Sell BTC" |
| `refusals()`, browser.py:958-966 | "price" and "size" in the status line | check, slice 5: the field's description |
| 1zj P3, P4 | "not sent: …" sentences in the status line | check, slice 5, if those move to the field |
| `open_rows`, browser.py:370-371 | table "Open orders" → row | check, slice 6: list → listitem |
| keys rows, browser.py:751, 773, 824 | `row` in "API keys" | check, slice 6: listitem |

## 11. Slices (each PR: plan text, then failing checks only, then code)

Each slice changes a check only in the PR whose code needs it, in its checks commit, so no check is
stale on main between PRs. All browser checks run in the existing `check/page_e2e.py` stack; ids
below are the names the checks print.

1. **Tokens and base styles** (`app.css` only; no DOM or text change).
   New: T1 `page_colour_pairs_meet_wcag` (`check/page_contrast.py` reads `app.css`, computes the
   section 5 pairs in both schemes; a self-test feeds the dark text-on-buy pair, 1.89, and must
   fail); T2 `every_fill_sits_under_its_on_colour`; C1 `no_csp_violation_in_any_browser_context`;
   V1 `focus_ring_is_2px_focus_colour_with_2px_offset`; V2 `targets_are_at_least_44px` (Buy/Sell
   button, switch segments, Cancel, Claim faucet, Sign out, auth main buttons) and at least 24 px
   for every other control, at 360 px; V3 `reduced_motion_sets_every_transition_to_0s`, with its
   pair "without it the main button's transition is 120 ms". Red today: no tokens (T1, T2), browser
   default focus (V1), 30 px buttons (V2), no transition (V3). C1 is green today; its wrong build
   (a `style=""` attribute added) must turn it red, recorded with the slice.
2. **Outcomes next to their cause** (after #250). Moves the messages of section 8; no text changes.
   Changed: `status_line` → `outcome(page, name)` everywhere in section 10. New: O1
   `each_outcome_shows_within_64px_of_its_control`; O2 `outcome_regions_exist_before_the_action`
   (same node before and after); O3 `every_outcome_region_has_a_name`. Red today: one header line.
3. **Auth screens, boot and outage** (restyles 1zi's screens if merged). Kept: section 10 rows 1-3
   and the alerts. New: R1 `auth_screens_reflow_at_320px` (`scrollWidth ≤ 320` on each); Z1
   `auth_text_at_200_percent_loses_nothing`; N1 `every_control_has_an_accessible_name`
   (`to_have_accessible_name`); K1 `sign_in_keyboard_order` (Email → Password → Sign in → Create an
   account); P1 `copy_key_copies_the_whole_secret` (clipboard equals the Base32 text; "Copied"
   beside it). Red today: fixed `min-width` labels and no Copy key.
4. **Trading layout and disclosures.** Sticky bar, balances with every reserve and hold visible,
   Funds "not open yet", collapsed keys and theory. Changed: `keys_section` opens its disclosure.
   New: F1 `focus_is_never_under_the_sticky_bar` (Tab through every control at 360 × 740; each
   focused rectangle's top is below the bar's bottom and its bottom inside the viewport); F2
   `closing_a_disclosure_returns_focus_to_its_summary`; R2 `trading_reflows_at_320px`; Z2
   `trading_text_at_200_percent_loses_nothing`; B1 `reserves_and_holds_show_beside_available`;
   U1 `closed_funds_say_not_open_yet`.
5. **Ticket and price panel** (after 1zj merges). Changed: `place()`, `refusals()`, 1zj P3/P4 if
   moved. New: K2 `ticket_keyboard_order` (Buy → Sell → Price → Use reference → Size → Max → Good
   till cancelled → This round only → Buy BTC); A1 `amount_line_is_ticks_times_lots_exactly`
   (e.g. 95000.00 × 0.0001 → "at most 9.500000 USDT"); A2 `fee_line_states_the_markets_fee`;
   A3 `max_fills_the_size_1zj_computes`; S1 `panel_says_not_current_after_W` (markets answers held
   longer than W, then "Prices not current." visible within 1 s); S2 `panel_no_reference_state`;
   E1 `field_errors_are_linked_to_their_field` (`to_have_accessible_description`).
6. **Orders and keys as cards.** Changed: `open_rows`, key rows. New: G1
   `cancel_is_inside_the_viewport_at_320px`; G2 `cards_truncate_nothing` (every element in a card,
   with an order id of 2^53 − 1 and two queued requests, has `scrollWidth ≤ clientWidth` and no
   `text-overflow: ellipsis`); G3 `focused_cancel_keeps_focus_across_two_refreshes`.
7. **Screens in both schemes and the manual pass.** CI uploads screenshots of every screen at 320,
   360 and 1280 px in light and dark (`emulate_media(color_scheme=…)`) as job artifacts; then M1
   and M2 below.

Z1 and Z2 rest on a third-party behaviour not yet run: making Chromium's default font size 32 px
(CDP `Page.setFontSizes`) to stand for 200 % text. Slice 3 runs that spike first and pins its
answer in its plan text; if it does not scale `rem` sizes in the pinned Playwright 1.64.1 Chromium,
slice 3 stops and this plan is revised. Nothing is skipped silently.

Manual, once, after slice 6 (again only if a later slice changes a screen's structure):

- **M1 screen reader pass:** VoiceOver on an iPhone (Safari) and Orca on Firefox (Linux). Steps:
  sign in; hear the TEST MONEY band; place a buy and hear "Order outcome"; cancel it and hear the
  card's state; open and close API keys; hear a field error. Recorded as a table (date, device,
  OS, browser and reader versions, each step pass or fail with a note) in a comment on the slice 7
  PR and copied into this plan's record section by that PR.
- **M2 colour check with the testers:** each tester says whether they can tell Buy from Sell in
  the open orders without reading the words; recorded the same way.

## 12. Out of scope

Frameworks, build steps, new dependencies; web fonts, icon libraries (a few inline SVGs built with
`createElementNS`), charts; logo work beyond the wordmark; the React screen (it will reuse
`tokens.css`); any API change (plan 1zj owns the price fields).

## 13. Owner decisions (recommendations)

1. **Theme.** Follow the device's light or dark setting, with no toggle in the pilot.
2. **Accent.** Ink only; blue and orange stay for buy and sell (a brand blue would push buy off
   blue).
3. **Order book.** None in the pilot: show the reference, the prices accepted now and the amount.
   A batch auction clears at one price, and a book needs a public market-data route (spec 1r).
4. **Wordmark.** "FBX" in the system font at weight 650, then "Pilot", with the TEST MONEY band.
   No logo.

## Verify

| What | Command | Expected |
| --- | --- | --- |
| Repo docs still hold | `python3 check/repodocs.py check` | exit 0 |
| This PR touches no page file | `git diff --name-only origin/main -- deploy/front/site` | no output |
| Contrast table (section 5) | `python3 -I ~/claude/fbx-next/pilot-guide/design/pairs.py` (reads `tokens.css` beside it) | `pairs 50 fails 0`, exit 0 |

## Codex review round 1 and rulings

1. Market data and fees (P1): accepted; no `/v1/ticker`; the panel uses 1zj's fields on
   `/v1/markets`; "incl. fee" dropped for "You pay/receive if filled", exact, with the fee rule in
   words (section 7).
2. Recovery disclosure and secret (P1): accepted; all five lines stay visible; the secret stays one
   Base32 string with Copy key; every check a restyle would break is listed (section 10).
3. Trading information and feedback (P1): accepted; reserves and holds visible, closed funds "not
   open yet", cards truncate nothing, an outcome region per action (sections 6, 8, 9).
4. Contrast coverage (P2): accepted; 50 pairs recomputed in both schemes with the formula; 11 state
   tokens added; no value failed (section 5).
5. Accessibility acceptance (P2): accepted; named automated checks for keyboard order, names, live
   regions, focus restore, focus under the bar, 320 px reflow, 200 % text, reduced motion; a
   recorded manual pass (section 11).
6. Slice order (P2): accepted; outcomes move first with their assertions, each check changes in
   the PR that needs it, Cancel all and the full history stay (section 11).
7. Audit and CSP claims (P2): accepted; `inputmode`, the unknown-order refresh and the
   `default-src` fallback restated; the header quoted (sections 1, 2).
8. Measurable acceptance (P3): accepted; stale is W = 3 × max(1,000, `seal_interval_ms`) ms; every
   check has a threshold; no-reference and outage states defined (sections 7, 8, 11).

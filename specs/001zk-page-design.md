# Plan 1zk: a calm, readable trading page (design only)

Status: draft plan, 2026-11-29, round 2. Risk tier B: the page's look, layout, name and logo,
where its messages appear, and a market panel that reads public routes other specs define; no
API, engine or record change in this plan. This PR is plan text only: `deploy/front/site/` is
NOT touched, and no CSS, page code, Docker or cargo work is in it. Sources: the design brief in
`~/claude/fbx-next/pilot-guide/design/design-brief.md` (with `tokens.css` beside it), revised
after Codex review round 1; the market data brief `market-data-brief.md` beside it (revision 2),
revised after Codex review round 2; the owner's decisions of 2026-11-29 (section 13). Code read
at `0973c7c6` (main). A mock of this direction exists on a design canvas (phone light, phone
dark, sign-in, laptop); it is illustrative only, and this plan is the authority where they
differ.

Depends on: plan 1zj (branch `feat/page-price-hints`, the price panel's data) before slice 6;
plan 1zg slice 3 (#250, the page through an outage) before slice 3; plan 1zi (#245, password
change) is restyled by slice 4 if it has merged by then. The market panel's slices 10-13 wait
for public routes this plan does not build (section 16): spec 1 part 2
(`specs/001-api-and-accounts.md:392-394`) and draft plan 1r slices A-C (PR #141). Slices 1-9
need none of them.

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
| Chart libraries: uPlot 1.6.32, lightweight-charts 5.3.0 (market panel) | measured from npm tarballs, not run in a browser | hand-drawn SVG chosen, uPlot the fallback; section 16, "Tools" |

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
| Light and dark from the device, with a choice that overrides it | partly done | web.dev prefers-color-scheme |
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

The trading layouts below (phone and laptop) are replaced by `specs/001zk-page-design-layout.md`, the one-screen plan the owner approved on 2026-12-02; the sign-in layouts stay.

### Sign in, sign up, verify, second factor, authenticator code, password change

- One centred card, 24 rem wide, 16 px gutters on a phone; the "FbatchEx" wordmark (section 15)
  with "Pilot" and a TEST MONEY pill; the screen's heading ("Sign in", "Sign up", "Verify your email", "Second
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
  "you stay signed in"), restyled; before `/sessions/whoami` answers a failure at start-up the
  session is not yet known, so the restart words drop "you stay signed in".

### Trading on a phone, top to bottom

1. **Sticky bar:** the "FbatchEx" wordmark (section 15) and "Pilot", the amber TEST MONEY
   band, the page status (`#status`, for messages no control caused: session ended, signed out,
   records recovered), `#connection`, and a visible "Sign out" button (no menu, so the checks'
   `get_by_role("button", name="Sign out")` keeps working). `scroll-padding-top` equals the bar's height so focus is never under it.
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
7. **Market** (from slice 9): a closed `<details>` "Market: batches, depth, chart" (section 16).
   It comes after the ticket and open orders, so the ticket is always first.
8. **History:** every entry as today (newest first, up to `HISTORY_SHOWN` 1,000, app.js:5 and
   1745), fills marked with a "Fill" tag; no "Show more" cap, because the checks count entries.
9. **Funds:** the region "Funds" stays visible. With a rail open it shows deposit and withdraw as
   today. With none it shows one line, "Deposits and withdrawals: not open yet.", instead of
   today's "…are not open on this exchange." (app.js:917), and no controls.
10. **Collapsed** (`<details>`): "API keys (advanced)", "How batch pricing works" (today's two
   theory paragraphs) and "Settings" (the theme choice, section 14).

### Laptop (at least 1024 px)

Before the market panel (slices 1-8): three columns inside 72 rem: price panel and balances;
ticket and its outcome; open orders. From slice 9: a full-width strip with the price panel and
(from slices 12 and 13) the 24 h line and the liveness line, then three columns: market panel
(30 rem), balances and ticket (21 rem), open orders (21 rem). History spans below as a list in
rows; Funds and the collapsed parts come last.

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
| Cancel one order | the card's state line, and "Open orders outcome" | in the card; under the Open orders heading | "order <id> cancel: outcome unknown; reading your orders; the cancel is not sent again" |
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

A single order's cancel owns its status line: `order <id> cancelled`, `cancel queued: …`,
`not cancelled: …`, the unknown-outcome line and a refusal such as `too many requests; wait a
moment` all carry the order, and a redraw that drops the order never replaces that line with
`order <id> is no longer open` (`orderGone` in app.js). A status set by anything else is replaced
as before.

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
| main flow, browser.py:411-416 | secret matches `[A-Z2-7]{16,64}`; no `img`; QR `role=img` | design |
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
| funds deposit limits and held-deposit lines, funds_browser.py (`the_deposit_limits_show_before_any_deposit`, `a_held_deposit_shows_amount_reason_and_next_step_and_no_faucet`, `a_held_btc_deposit_hides_the_faucet_with_a_usdt_balance`, `two_holds_with_the_same_txid_on_different_networks_are_two_rows`, `a_credited_hold_is_no_longer_listed_and_the_faucet_returns`, `the_older_pages_line_shows_when_history_has_more_pages`, `a_hold_on_an_older_page_is_not_listed_as_held_or_hiding_the_faucet`) | the deposit limits line beside the deposit address, showing the rail's minimum deposit and saying a deposit that would put the day's credited total over the exchange's daily cap is held (no cap number invented, no promise to credit or return); the list "Held by the exchange" (heading "Held deposits") built only from the first history page the screen loads (older pages loaded with Show older add no held rows), keyed by network, asset, transaction id and output or event index together, with each held deposit's amount, reason and the next step "Held by the exchange, not lost. An operator reviews held deposits."; the line "Older deposits are not checked here; see History." under the list when the loaded history has more pages (`next` is not null) or older pages have been loaded, with no background scan of older pages; no "Claim faucet" with a held deposit on a rail whose balance is zero, even when another asset has a balance | design |
| browser.py:448; 1zg outage_browser.py:258 | "seq N", "order N" in the order's row | design |
| `status_line`, browser.py:378-379, with every `status_line(page)` call (browser.py:501-1141; funds_browser.py:160, 2177-2237; outage_browser.py on #250) and browser.py:881 | one `role=status` | check, slice 3: `outcome(page, name)` |
| `keys_section`, browser.py:656-780 | Scope, ranges, Create key visible | check, slice 5: open "API keys (advanced)" first |
| `place()`, browser.py:358-367 | `select_option` on Side and Time in force; "Place order" | check, slice 6: radios and "Buy BTC"/"Sell BTC" |
| `refusals()`, browser.py:958-966 | "price" and "size" in the status line | check, slice 6: the field's description |
| 1zj P3, P4 | "not sent: …" sentences in the status line | check, slice 6, if those move to the field |
| `open_rows`, browser.py:370-371 | table "Open orders" → row | check, slice 7: list → listitem |
| keys rows, browser.py:751, 773, 824 | `row` in "API keys" | check, slice 7: listitem |

## 11. Slices (each PR: plan text, then failing checks only, then code)

Each slice changes a check only in the PR whose code needs it, in its checks commit, so no check is
stale on main between PRs. All browser checks run in the existing `check/page_e2e.py` stack; ids
below are the names the checks print. Slices 1-9 are the look and need no new API route; slices
10-13 are the market panel and each names the route it waits for. Every check in a slice is red
on the tree before that slice's code and green after it, with only what exists then.

1. **Tokens and base styles** (`app.css` only; no DOM or text change). Includes the theme
   selectors of section 14 (the `data-theme` overrides do nothing until slice 5 sets the
   attribute; the device setting works from slice 1).
   New: T1 `page_colour_pairs_meet_wcag` (`check/page_contrast.py` reads `app.css`, computes the
   section 5 pairs in both schemes; a self-test feeds the dark text-on-buy pair, 1.89, and must
   fail); T2 `every_fill_sits_under_its_on_colour`; C1 `no_csp_violation_in_any_browser_context`;
   V1 `focus_ring_is_2px_focus_colour_with_2px_offset`; V2 `targets_are_at_least_44px` (Buy/Sell
   button, switch segments, Cancel, Claim faucet, Sign out, auth main buttons) and at least 24 px
   for every other control, at 360 px; V3 `reduced_motion_sets_every_transition_to_0s`, with its
   pair "without it the main button's transition is 120 ms". Red today: no tokens (T1, T2), browser
   default focus (V1), 30 px buttons (V2), no transition (V3). C1 is green today; its wrong build
   (a `style=""` attribute added) must turn it red, recorded with the slice.
2. **Logo and wordmark** (section 15). New: L1 `logo_svgs_are_outlines_with_no_external_reference`
   (every logo and favicon SVG has no `<text>`, `<image>`, `<style>`, `<script>`,
   `<foreignObject>`, `style` attribute, or `href` other than a same-file `#id`); L2
   `logo_colours_meet_their_contrast` (each fill against its background, section 15's pairs, need
   3.0); L3 `wordmark_accessible_name_is_FbatchEx` (`to_have_accessible_name("FbatchEx")` on
   every screen's wordmark); L4 `page_shows_FbatchEx_never_FBX` (the document title is
   "FbatchEx" and no visible text node on any screen contains "FBX"); L5
   `favicon_is_served_same_origin` (each icon link answers 200 from the page's origin); C1 holds.
   Red today: the title and `h1` are "FBX" (`index.html:6`, `:11`), and no logo or favicon
   exists.
3. **Outcomes next to their cause** (after #250). Moves the messages of section 8; no text changes.
   Changed: `status_line` → `outcome(page, name)` everywhere in section 10. New: O1
   `each_outcome_shows_within_64px_of_its_control`; O2 `outcome_regions_exist_before_the_action`
   (same node before and after); O3 `every_outcome_region_has_a_name`. Red today: one header line.
4. **Auth screens, boot and outage** (restyles 1zi's screens if merged). Kept: section 10 rows 1-3
   and the alerts. New: R1 `auth_screens_reflow_at_320px` (`scrollWidth ≤ 320` on each); Z1
   `auth_text_at_200_percent_loses_nothing`; N1 `every_control_has_an_accessible_name`
   (`to_have_accessible_name`); K1 `sign_in_keyboard_order` (Email → Password → Sign in → Create an
   account); P1 `copy_key_copies_the_whole_secret` (clipboard equals the Base32 text; "Copied"
   beside it). Red today: fixed `min-width` labels and no Copy key.
5. **Trading layout, disclosures and the theme setting.** Sticky bar, balances with every reserve
   and hold visible, Funds "not open yet", collapsed keys, theory and Settings. Changed:
   `keys_section` opens its disclosure. New: F1 `focus_is_never_under_the_sticky_bar` (Tab
   through every control at 360 × 740; each focused rectangle's top is below the bar's bottom and
   its bottom inside the viewport); F2 `closing_a_disclosure_returns_focus_to_its_summary`; R2
   `trading_reflows_at_320px`; Z2 `trading_text_at_200_percent_loses_nothing`; B1
   `reserves_and_holds_show_beside_available`; U1 `closed_funds_say_not_open_yet`; and section
   14's TH1-TH4.
6. **Ticket and price panel** (after 1zj merges). Changed: `place()`, `refusals()`, 1zj P3/P4 if
   moved. New: K2 `ticket_keyboard_order` (Buy → Sell → Price → Use reference → Size → Max → Good
   till cancelled → This round only → Buy BTC); A1 `amount_line_is_ticks_times_lots_exactly`
   (e.g. 95000.00 × 0.0001 → "at most 9.500000 USDT"); A2 `fee_line_states_the_markets_fee`;
   A3 `max_fills_the_size_1zj_computes`; S1 `panel_says_not_current_after_W` (markets answers held
   longer than W, then "Prices not current." visible within 1 s); S2 `panel_no_reference_state`;
   E1 `field_errors_are_linked_to_their_field` (`to_have_accessible_description`).
7. **Orders and keys as cards.** Changed: `open_rows`, key rows. New: G1
   `cancel_is_inside_the_viewport_at_320px`; G2 `cards_truncate_nothing` (every element in a card,
   with an order id of 2^53 − 1 and two queued requests, has `scrollWidth ≤ clientWidth` and no
   `text-overflow: ellipsis`); G3 `focused_cancel_keeps_focus_across_two_refreshes`.
8. **Screens in both schemes and the manual pass.** CI uploads screenshots of every screen at 320,
   360 and 1280 px in light and dark (`emulate_media(color_scheme=…)`), and with each theme
   choice, as job artifacts; then M1 and M2 below.
9. **Market panel shell** (needs nothing new; section 16). The closed `<details>`, its three
   tabs, and the states reachable from today's `GET /v1/markets`: loading, transport stale,
   outage, and "not available yet" while the routes answer 404. New: MK1
   `market_tabs_keyboard` (Tab reaches the selected tab; Left and Right move; Enter or Space
   selects); MK2 `closed_market_details_makes_no_market_reads` (no request to a market route
   while closed, over 3 intervals); MK3 `market_states_have_their_words`; R2 and C1 hold. Red
   today: no panel.
10. **Batches feed** (waits for `GET /v1/batches?cursor=&limit=` and `GET /v1/markets` `seal`,
    draft plan 1r slices A and B, PR #141). New: MF1 `feed_rows_equal_api_exactly`; MF2
    `unconfirmed_outcome_shows_confirming_not_a_row`; MF3 `no_trade_run_is_one_row`; MF4
    `hold_row_names_its_reason`; MF5 `pause_stops_feed_updates`; MF6
    `feed_keeps_at_most_50_rows`.
11. **Depth** (waits for `GET /v1/batches/{gen}/{seq}`, spec 1 part 2,
    `specs/001-api-and-accounts.md:393`). New: MD1 `depth_points_read_back_equal_curves` (each
    drawn corner's price and total equal an answer's point exactly; the published `price` is
    always drawn); MD2 `depth_table_equals_curves` (every point, 100 rows a page); MD3
    `depth_says_last_confirmed_and_does_not_predict`; MD4 `curves_differ_by_line_and_label`
    (one solid, one `stroke-dasharray`, each with its text label); MD5
    `depth_draws_at_most_148_corners_per_curve_at_360px`.
12. **Chart and 24 h line** (waits for `GET /v1/candles` and `GET /v1/ticker`, draft plan 1r
    slice C). New: MC1 `chart_points_equal_candles`; MC2 `gap_for_interval_without_clear`; MC3
    `chart_table_equals_candles`; MC4 `empty_24h_shows_no_change`; MC5
    `market_node_budget_holds` (section 16's counts).
13. **Liveness** (after slice 10). New: ML1 `no_progress_line_after_3_intervals_plus_5s` (reads
    answer 200 but the newest confirmed position is held); ML2 `transport_stale_is_told_from_no_progress`;
    ML3 `paused_state_names_its_reason`.

14. **Logo pulse** (waits for the public batch routes of slice 10: `GET /v1/batches` and the
    `seal` fields of `GET /v1/markets`, draft plan 1r slices A and B, PR #141). Owner decision
    2026-11-30. On hover or keyboard focus of the wordmark only, the x's diamond beats once per real
    confirmed batch read from the exchange's public data, never on a timer; it stays still while
    the exchange confirms no batch (paused, held, no progress as section 16 defines); a text line
    shows beside it, "A batch every N s · last batch HH:MM:SS UTC", N from `seal_interval_ms`;
    for long intervals (over 10 s) a ring round the diamond fills until the next batch instead of
    a beat; under `prefers-reduced-motion: reduce` it only shows the text line. New: LP1
    `pulse_beats_once_per_confirmed_batch` (beats counted equal confirmed outcomes over a run);
    LP2 `pulse_still_when_no_batch_confirms`; LP3 `pulse_reduced_motion_shows_text_only`; LP4
    `pulse_only_on_hover_or_focus`. Slices 1 and 2 ship the logo static, with no animation.

For slices 10-14 the API work must exist on main first; until then they are not started (not
skipped: they are later PRs). Their checks run against the real API in the `page_e2e` stack,
with the engine driven to a clear, a no-trade, a hold and a delayed confirmation, never against
canned answers.

Z1 and Z2 rest on a third-party behaviour not yet run: making Chromium's default font size 32 px
(CDP `Page.setFontSizes`) to stand for 200 % text. Slice 4 runs that spike first and pins its
answer in its plan text; if it does not scale `rem` sizes in the pinned Playwright 1.64.1 Chromium,
slice 4 stops and this plan is revised. Nothing is skipped silently.

Manual, once, after slice 7 (again only if a later slice changes a screen's structure, and
again after slice 12 for the market panel):

- **M1 screen reader pass:** VoiceOver on an iPhone (Safari) and Orca on Firefox (Linux). Steps:
  sign in; hear the TEST MONEY band and "FbatchEx"; place a buy and hear "Order outcome"; cancel
  it and hear the card's state; open and close API keys; hear a field error; after slice 12, open
  the market panel, move between its tabs and read a table view. Recorded as a table (date,
  device, OS, browser and reader versions, each step pass or fail with a note) in a comment on
  the slice 8 PR (and the slice 12 PR) and copied into this plan's record section by that PR.
- **M2 colour check with the testers:** each tester says whether they can tell Buy from Sell in
  the open orders, and the two depth curves, without reading the words; recorded the same way.

## 12. Out of scope

Frameworks, build steps, new dependencies; web fonts, icon libraries (a few inline SVGs built with
`createElementNS`); the React screen (it will reuse `tokens.css`); any API change (plan 1zj owns
the price fields, spec 1 part 2 and draft plan 1r own the market routes); any public field the
specs do not already define (no sell-order counts, no per-batch operator lots, no batch counts);
any data about the open batch (spec 1 rule 13, `specs/001-crypto-batch-demo.md:346-351`); an
operator market maker (section 13, open decision 1); the authenticator issuer "FBX" in the Kratos
config (`deploy/kratos/kratos.yml:25`, `deploy/aws/kratos.pilot.yml.j2:25`), which is not page
text and which `check/page_e2e/invite_browser.py:20` pins.

## 13. Owner decisions

### Decided by the owner, 2026-11-29

1. **Theme.** Follows the device by default, with a choice in the user's settings: System,
   Light, Dark (section 14).
2. **Accent.** Ink; blue for buy and orange for sell.
3. **Market data is shown.** The owner rejected leaving it out: "Showing trade feed, order depth,
   charts gives confidence the market has depth." The market panel is section 16; the order
   ticket stays first on phones.
4. **Name and logo.** The product name on the page is "FbatchEx", never "FBX". The logo is
   concept A: an F whose two arms are two detached bars forming an equals sign, the upper bar in
   the buy colour and the lower in the sell colour, followed by "batchEx" in ink. The F alone on
   an ink tile is the app icon and favicon; a one-colour version is for print (section 15).

### Open now (with recommendations)

None blocks slices 1-9.

1. **Plan an operator market maker?** Spec 1 rule 14 allows liquidity bots only in
   certification, on accounts labelled "certification liquidity"
   (`specs/001-crypto-batch-demo.md:443-446`), and production refuses them (`:478`). Without one
   the two testers' market will look empty. A separate plan must first settle: the bot as an
   ordinary API client on public data, with no operator privilege or visibility (the operator
   sees all rotation state, `:278-281`); price influence (one resting lot that fills moves the
   whole clearing price, `:235-242`, and that price is the reference for ten minutes, `:56-57`),
   so its quotes are tied to the external reference and the page says publicly that operator
   test liquidity is present; a real kill switch (cancel-all only queues cancels for sealed
   orders and does not block new ones, `:136-138`, `:152-154`); funding outside the faucet as
   journaled records; self-trade and coordination conflicts beyond the same-account check
   (`:155-158`); test money only, with a written policy before any real-money phase.
   Recommendation: not now; run the pilot with honest empty states and liveness first, and
   write that plan only if the testers cannot test.
2. **Market data before sign-in?** The specs allow it: `GET /v1/markets`, `/v1/chain`,
   `/v1/batches/{gen}/{seq}` and `/v1/trades` are "anyone"
   (`specs/001-api-and-accounts.md:390-394`), and draft plan 1r slice B builds them as public
   views. Today the page reads markets only after a session (`deploy/front/site/app.js:608-617`).
   Recommendation: yes, the panel below the sign-in card, from slice 10, once the routes exist.

3. **PNG favicon and touch icon?** Browsers without SVG icons (older Safari) and the iOS home
   screen need PNGs (32 × 32, 180 × 180). Recommendation: render them from `icon.svg` in the
   front image's build with a pinned renderer, in a small later PR, so no generated file enters
   git.

## 14. Theme setting

- **Three states:** "System" (the default), "Light", "Dark": a radio group named "Theme" in the
  collapsed "Settings" on Trading.
- **Stored per browser:** `localStorage` key `fbatchex.theme`, value `light` or `dark`; System
  removes the key. No server change, no account field. If storage throws or is empty, the page
  uses System and shows no error.
- **How the CSS honours it:** app.js sets `data-theme` on `<html>` to the stored value as its
  first statement (no inline script: the CSP refuses it), and removes it for System. `app.css`
  defines the light tokens on `:root`; the dark tokens under `@media (prefers-color-scheme:
  dark) { :root:not([data-theme="light"]) { … } }` and again under `:root[data-theme="dark"]`;
  and `color-scheme` to match, so form controls follow.
- **Checks** (slice 5): TH1 `theme_system_follows_the_device` (emulated dark gives the dark
  `bg`); TH2 `theme_choice_overrides_the_device` (emulated dark with Light gives `#FFFFFF`, and
  the reverse); TH3 `theme_choice_survives_a_reload`; TH4 `theme_works_when_storage_throws`.

## 15. Logo and wordmark

Drawn as fixed SVG outlines (paths), never as text in a system font, so it looks the same on
every device.

**Geometry,** in units of a 24-unit cap height (the F's height). Revised 2026-11-30 by the
owner's decision ("Yes take that change to the real logo"): a stronger F (a taller stem than its
arms are long, the arms in its upper half, a gap that reads as an F, not as "I ="), "batchEx" in
one tone, and a drawn x with a diamond cut-out.

| Part | Size |
| --- | --- |
| F stem | 4.61 wide × 24 tall: Inter 650's vertical stem (the E's, 286.2 of 2048 units, × 24/1490) |
| gap from stem to bars | 1.5: at most one bar thickness, and at least 1.25 CSS px at the 20 px header cap height |
| each bar (the F's arms, the equals sign) | 10 long × 3.97 thick, same length: Inter 650's horizontal stroke (the E's arm, 246.4 units); 10 is under half the stem's 24 |
| upper bar | top edge on the cap line |
| gap between the bars | 3.97, one bar thickness (an equals sign); the lower bar spans 7.94-11.91, inside the upper half |
| gap from the F to "batchEx" | 3 |
| "batchEx" | one tone (ink). "batchE": outlines of Inter 4.1 (`InterVariable.ttf`, version string "Version 4.001;git-9221beed3") at `wght` 650 and `opsz` 32, cap height 24 (Inter's 1490 of 2048 units, scale 24/1490), baseline shared with the F, shaped with kerning; the round letters dip 0.39 under the baseline, the ascenders reach the cap line |
| x | drawn, not Inter's glyph: two straight crossing strokes in ink, in Inter's x box at its shaped position (x-height 1056 units = 17.01; feet 301.5 units = 4.86 wide at the baseline and at the x-height, as Inter's), with a diamond cut-out (a square turned 45°, diagonals 3.0, side 2.12) centred on the crossing, inside the strokes' overlap, so the background shows through and the four arms stay joined; 3.0 is 2.5 CSS px at a 20 px cap height |
| clear space | 12 (half the cap height) on every side |
| minimum size | wordmark at 16 CSS px cap height; below that, the F alone; the F alone at 16 px minimum; at favicon size there is no x, so no diamond |
| app icon tile | 32 × 32 units, radius 6, the F (same proportions) at x 8, y 4 |

**The face, its source and licence (slice 2).** Inter 4.1, from its official release
`https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip` (published 2024-11-16;
`sha256sum` 9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e), licensed under the
SIL Open Font License 1.1 (its `LICENSE.txt`). The OFL governs the Font Software; a logo drawn
from glyph outlines is a document made with the font, which the OFL and its FAQ allow without
a notice in the document, and no font file ships with the page. The outlines were made once on a
workstation with fontTools 4.69.1 (`varLib.instancer` at wght 650, opsz 32) and uharfbuzz (shaping
with kerning) in a throwaway virtual environment; the repo gains the SVG files only, no font, tool
or build step.

**Final geometry (round 3, 2026-11-30),** in the units above: F stem `x 0, y 0, 4.61 × 24`;
upper bar `x 6.11, y 0, 10 × 3.97`; lower bar `x 6.11, y 7.94, 10 × 3.97`; "batchEx" from x 19.11,
the x from 124.17 to 141.25 with the diamond centred at (132.75, 15.27); `logo*.svg` viewBox
`0 0 141.25 24.39`; `icon.svg` viewBox `0 0 32 32`, tile radius 6, the F at `x 8, y 4`. On the
page the wordmark is drawn about 24 CSS px per 24 units (`--size-logo` 1.525rem for 24.39 units).
The diamond and the x are drawn with shapely (union of the two strokes, minus the diamond) in the
same throwaway environment as the outlines; no tool enters the repo.

**Checks for the geometry (round 3).** L6 `logo_reads_as_F_and_x_keeps_its_cut_out`, static
(`check/page_logo.py`): in every logo file and the header's inline copy the stem is 24 tall; both
bars have the same length and thickness, under half the stem's height, inside the upper half,
the gap between them one bar thickness; the stem-to-bar gap is at most one bar thickness and at
least 1 CSS px at a 20 px cap height; the x is one path of two closed parts, the second a square
turned 45° (equal diagonals) of diagonal at least 2.4 (2 CSS px at 20 px) lying inside the first;
the x's height equals Inter's x-height, 17.01 ± 0.05. L7
`logo_gap_and_diamond_show_at_header_size`, in the browser: `logo.svg` drawn at 20 and 24 px cap
height shows a pixel of alpha under 128 in the stem-to-bar gap and in the diamond, and full ink in
the stem.

**Forced colours and print (Codex round 1 on PR #256).** Under `forced-colors: active` the
wordmark's parts fill with `CanvasText` (check FC1 `wordmark_uses_canvastext_in_forced_colors`,
emulated light and dark: each part's computed fill equals the body's computed colour). In print
every element takes `print-ink` #000000 text and borders on `print-paper` #FFFFFF, and the
wordmark fills with `print-ink` (the one-colour version); check PR1
`print_keeps_the_wordmark_and_text_dark` (emulated print in the dark scheme: the wordmark's parts,
the body text and a field read #000000 on #FFFFFF); `print-ink` on `print-paper` joins T1.

**Colours,** contrast by the section 5 formula (need 3.0, non-text; logos are exempt in WCAG, the
plan holds them anyway):

| Version | Stem and "batchEx" | Upper bar | Lower bar | Background |
| --- | --- | --- | --- | --- |
| light | `text` #14171C, 17.96 | `buy` #1F5FC4, 6.01 | `sell` #B54708, 5.43 | `bg` #FFFFFF |
| dark | `text` #E9EBEF, 15.95 | `buy` #78AEFF, 8.43 | `sell` #FF9F5A, 9.39 | `bg` #0E1014 |
| app icon and favicon | #FFFFFF, 17.96 | #78AEFF, 7.95 | #FF9F5A, 8.86 | ink tile #14171C |
| one colour (print) | all parts #000000, 21.00 | same | same | #FFFFFF |

The tile always uses the dark-scheme bar colours: the light `buy` #1F5FC4 on the ink tile is
2.99, a fail. The three tile ratios are new pairs, computed with the same formula for this plan;
slice 2 judges them in L2 (`check/page_logo.py`), which reads each logo file's fills, requires
them to equal the tokens in `app.css` named in this table, and measures each against its
background. They are not added to T1: with the slice 1 tokens they would already pass, so T1
would gain a row that is green without slice 2's code.

**Files and names.** `logo.svg` (light), `logo-dark.svg`, `logo-mono.svg`, `icon.svg` (the F on
its tile, also the favicon), served same-origin, so the CSP needs no change. Favicon sizes: the
SVG for browsers that take it, a 32 × 32 PNG and a 180 × 180 touch icon. Settled in slice 2:
the PNGs are generated files, so they are not kept in git, and rendering them at deploy needs a
renderer in the front image's build, a new build step this slice does not add. Slice 2 ships
the SVG icon alone (`<link rel="icon" type="image/svg+xml">`), and L5 draws it at 16, 32 and
180 px in the browser. The PNG and touch icon wait for an owner decision (open decision 3). The wordmark is `role="img"` with the accessible name "FbatchEx"; the page title becomes
"FbatchEx". In the page's header it is drawn inline as `<svg>` with `logo.svg`'s viewBox and
outlines, its parts filled from `app.css` by the `text`, `buy` and `sell` tokens, never as an
`<img>`: the second factor screen's check refuses any `img` element (`main_flow`,
`check/page_e2e/browser.py`), and token fills follow the device scheme and a later
`data-theme` choice with no second copy (L1 and L2 compare the two). Checks: slice 2 (L1-L5).

## 16. The market panel

Design and evidence: `~/claude/fbx-next/pilot-guide/design/market-data-brief.md` (revision 2).
The panel shows only what spec 1 rule 13 makes public, only once a batch is confirmed, and adds
no public field.

**The three displays and their fields.**

| Display | Shows | Fields (route, where defined) |
| --- | --- | --- |
| Batches feed | one row per confirmed outcome, newest first: time, price, BTC traded, USDT value (price × volume, exact on the page); a hold as a quiet row with its reason; a run of no-trades as one row; no counts of orders | `result`, `price`, `volume`, `reason` and each entry's outcome time (`GET /v1/batches?cursor=&limit=`, draft 1r slice B) |
| Depth | the demand and supply curves of the last confirmed clear, with its published price; heading "Last confirmed batch, HH:MM:SS UTC"; always the line "These curves are the orders in that batch at its seal. Orders have changed since, and the curves do not predict the next price." | `batch`, `price`, `volume`, `curves [[price, D, S]]` (`GET /v1/batches/{gen}/{seq}`, `specs/001-api-and-accounts.md:393`) |
| Chart | the clearing price over time: a step line of each candle's close (candles as an option), volume bars; 1 minute, 1 hour, 1 day; an interval with no clear has a gap | open, high, low, close, volume (`GET /v1/candles?interval=`, draft 1r slice C); the 24 h line from `GET /v1/ticker` (same) |

The price is explained in one line true to rule 9 (`specs/001-crypto-batch-demo.md:208-250`):
"The batch price is the one that trades the most BTC; ties go to the price that rewards orders
that were already waiting, then to the one nearest the reference." The page never says the price
is where the curves cross, and draws no reference line or band on the depth view.

**One gate.** Feed, depth, chart, ticker and liveness use only confirmed outcomes (rule 13,
`specs/001-crypto-batch-demo.md:385-395`). "Batch N: confirming" shows when 1r's
`seal.last_outcome` or `seal.after_outcome_of` names a batch not yet in the confirmed list; a
confirmed no-trade or hold shows as its own row. The trade route keeps its contract
(`after_gen`, `after_seq`, `limit` ≤ 1,000, `next`; `specs/001-api-and-accounts.md:394`).

**Liveness from data, not from a 200.** Transport: no 200 on a market read for W (section 7)
gives "Market data not current". Progress: reads answer 200 but the newest confirmed position
has not changed for 3 × `seal_interval_ms` + 5,000 ms on the page's monotonic clock (three
intervals plus rule 13's 5-second report bound, `specs/001-crypto-batch-demo.md:383-384`) gives
"No new batch result since HH:MM:SS UTC". A paused seal (1r `seal.state`) names its reason. The
interval is read from `seal_interval_ms`: it is configurable from 500 ms to 1 hour and seals can
be skipped (`specs/001-crypto-batch-demo.md:45-49`, `:141-146`).

**Layouts.** Phone: after open orders, a closed `<details>` "Market: batches, depth, chart"
whose summary shows the last confirmed price and time; inside, tabs (manual activation):
Batches (default), Depth, Chart; no market reads while closed. Desktop: section 6.

**States and words.** Loading (skeleton, `aria-busy`); not available yet (routes answer 404);
empty ("No batch has cleared in the last 24 hours." with the interval); confirming; held ("Held:
price collar", "Held: no reference price"); paused; not current; no progress; outage (1zg).

**Budgets, from the tokens.** Phone plot width 360 − 2 × 16 (gutter) − 2 × 16 (card padding) =
296 px; desktop 30 rem = 480 − 32 = 448 px. Depth: at most one corner per 2 px, 148 per curve on
a phone and 224 on desktop; when there are more candidate prices the drawing keeps each 2 px
bucket's first and last exact values and always the published price, never an average, and the
table lists every point, 100 rows a page. Chart: 60 candles per view (296 / 60 = 4.9 px each).
Feed: 50 rows. Nodes (`#market *`, tables closed): chart ≤ 210, depth ≤ 33, feed ≤ 300, tabs and
states ≤ 40, total ≤ 600; ≤ 1,100 with one table page open. Repaint at most once a second; the
chart at most every 5 s or on a new candle.

**Accessibility.** Keyboard tabs as MK1; "Show as table" on each view, a `<table>` with a
`<caption>` and `<th scope="col">`; each SVG `role="img"` with a one-sentence name; demand solid
and labelled "Buy", supply dashed (`stroke-dasharray`, an attribute the CSP allows) and labelled
"Sell"; contrast from section 5: buy on `surface` 5.61 / 7.79, sell on `surface` 5.06 / 8.68,
`text-muted` on `surface` 5.75 / 6.92 and on `surface-2` 5.31 / 6.27; stale numbers in
`text-muted`, never by opacity; change as sign and arrow, never colour alone.

**Tools.** Hand-drawn SVG with `createElementNS`, as the QR code (`deploy/front/site/app.js:978-1001`).
uPlot 1.6.32 is the fallback if zoom is ever needed; lightweight-charts 5.3.0 is not chosen. The
CSP sets no `style-src`; `default-src 'self'` is its fallback (section 2). Whether either library
injects a `<style>` element, and lightweight-charts' notice and link duties, are read from source
and README only: **to verify with the pinned build in a browser before any use.**

**What the API work must settle first** (in spec 1 part 2 or plan 1r, not here): each list
entry's fields with its outcome time; how a first page starts at the newest outcomes (1r's lists
are oldest first); a cap or pages for `curves`; candle field names, start and range; that every
list, candle, ticker figure and `seal.last_outcome` follows rule 13's gate, and whether showing
that an unconfirmed outcome exists fits rule 13. Router today serves none of these routes
(`crates/fbx-api/src/http.rs:2374-2393`).

## 17. The outside price and the operator note (plan 1zl E2)

**Data.** `GET /v1/markets` also carries `outside`: `{price, time, age_ms}`, the feed's mid (the
quote the reference falls back to under spec 1 rule 3), its own time and its age in whole
milliseconds when the answer is made, or `null`; and `outside_reason`: `null` while `outside` is
served, else `none` (no quote, or a zero mid), `stale` (10 seconds old or more), `clock` (the clock
is in a fault) or `unusable` (more than 1 second ahead, or above 2^53 − 1). The answer judges the
quote when it answers, not when the service loop last published it. It is the feed's quote
whether or not a clear is the reference: after a clear at 59,000.00 a minute ago and a feed mid of
60,000.00 read 3 s ago, `reference` is 59000 and `outside` is 60000. No change to the reference
rule, the collar or any journaled record.

**Outside price.** Beside the reference in the strip at every width; on a phone OP1 checks it
stays inside the one screen with the ticket:

| State | Trigger | Shows |
| --- | --- | --- |
| fresh | `outside` set and its age under 10 s: `age_ms` plus the time since the markets request left, the larger of the monotonic and wall clocks | "Outside price 60000.00 USDT, 3 seconds ago." (the age in whole seconds, rendered each second) |
| none | `outside` null with `outside_reason` `none` | "Outside price: none now." |
| not current | any other reason, a failed markets read, or the age reaching 10 s with no new read | "Outside price not current." |

**Operator note.** A card "Operator test liquidity" in the first column on Trade (wider screens,
wholly in view at scroll 0) and on Orders (phones), built only while `/v1/markets` says
`"mode": "certification"` and removed in any other mode, so its text is never in a mainnet page. Its text is one constant, changed on 2026-12-29 for the start of the operator's quoting bot: "The
exchange's operator runs a bot that places test orders on both sides, priced from Coinbase and
checked against Kraken. It trades as an ordinary account on test funds, can set the batch price,
and may trade with you. It can stop at any time; liquidity is never guaranteed." It goes live with
the bot's start and comes out if the bot is retired; a pause is covered by its last sentence
(`codex-astra-ioc-answer.md` section 7). No setting, migration or deploy file controls it.

**Checks.** Rust: `markets_outside_*` in `crates/fbx-api/tests/http.rs` (fresh, none, stale and
beside a clear). Browser: OL1-OL4 in `check/page_e2e/layout_browser.py` and
`the_outside_price_shows_and_the_operator_note_does_not_in_mainnet_mode` in
`check/page_e2e/mainnet_browser.py`; the docs check requires both fields in live answers.

## 18. The signed-out page (2026-12-28)

A first visitor saw a form on an empty page. The page now says what the exchange is and shows its
market live. It changes `app.js` and `app.css` only and reads `GET /v1/markets` only, the one market
route built today that answers with no session. This settles section 13's open decision 2 for
these fields; the market panel (section 16) still waits for its routes.

**Build or buy.** No new tool: a landing-page template or a price widget would bring outside
scripts the CSP refuses (section 2) and a second style beside the tokens. The page's own
`outsideNow`, `waitAfter`, `exact` and `LIVE_WORDS` already do the work.

| Principle | Here | Source |
| --- | --- | --- |
| Say what the site does, first and in few words | one headline, one sentence | NN/g, Top 10 Guidelines for Homepage Usability |
| Show the system's state, also when it is bad | Live, Prices not current, No reference price, Unavailable | NN/g heuristic 1, visibility of system status |
| Late data moves nothing the visitor uses | the price lines keep their height; the form stays put | web.dev, Optimize Cumulative Layout Shift |
| Focus follows the reading order, the main task first | Email is the first Tab stop | WCAG 2.2 SC 1.3.2, 2.4.3 |

**Words.** "Everyone in a batch gets one price" is spec 1 rule 12; the pace ("twice a second" at
500 ms) comes from `seal_interval_ms`, and without it the sentence ends "in batches". The facts
"Test money" and "After sign-up" (only while `faucet` is true) are built only while `mode` is
`certification`, as the TEST MONEY pill is; in any other mode they are not in the document. "Sign-up"
is a fact of that kind too: it says what `sign_up` says, and is absent for a value the page does not know. The
API line always shows. No word claims fairness, safety, profit or real money.

**Data.** A good answer is read again after 5 s; a failed one after `waitAfter`, never sooner than
5 s. After 10 s with no new answer the price is called out of date. With no reference or no
answer no price shows. Reads stop when the screen goes. Nothing is announced to a screen reader.

**Layout.** Replaces section 6's one centred card for Sign in. Two columns from 48 rem, form on the
right; on a phone the form comes after the price and before the facts. **Checks.** FD1-FD9 in `check/page_e2e/layout_browser.py`, and `sign_up_words`
in `check/page_e2e/mainnet_browser.py` on a mainnet stack.

## 19. A stranger's first visit (2026-12-29)

Sign-up opens to everyone, so the page says what a new person needs, where they need it. Class C.

- **Before the form:** an authenticator app is needed (any app that makes 6-digit codes), and the
  steps: email code, app, test money, first order.
- **Second factor on a phone:** the key opens in an app by link or is copied (spec 1h, Open 1).
- **First Trade screen on a phone (NU1):** an account that holds nothing sees its balance, the
  liquidity note and "Get test money" above the ticket. The block goes once the account holds
  funds; the ticket's own line then shows the balance.
- **An order that waits (WT1):** while a good-till-cancelled order is open, the open orders say
  that it waits for the other side and that a buyer who takes it may pay up to their full limit.
- **A faucet refusal (FR1):** a 429 with a `faucet_` code shows the exchange's own message.
- **A sign-in over a limit (SL1):** a 429 on any step of signing in shows the exchange's own
  message on that screen, not an outage.
- **Without scripts:** `index.html` has a description, Open Graph tags, a `noscript` line and a
  footer with the docs, the API description, the agents' summary and the terms. The links name
  files (`/docs/index.html`), the only form the image build fingerprints.

## 20. Standalone Market page (plan, 2026-12-30)

### Comparison

1. [Yahoo Finance quote](https://finance.yahoo.com/quote/AAPL/) leads with the last price, absolute and percent change, and the session timestamp.
2. Its quote summary gives the day's range and volume, and the [chart](https://finance.yahoo.com/quote/AAPL/chart/) offers 1D through All.
3. The [Yahoo Finance phone app](https://mobile.yahoo.com/finance.html) puts the quote and chart on a single-column quote screen.
4. [TradingView's symbol overview](https://www.tradingview.com/symbols/NASDAQ-AAPL/) leads with the quote and an interactive chart with range shortcuts.
5. TradingView's chart toolbar separates candle interval from visible range, with [interval controls on mobile](https://www.tradingview.com/support/solutions/43000747934-time-intervals-how-much-market-activity-each-candle-shows/).
6. [Coinbase Advanced](https://help.coinbase.com/en/coinbase/trading-and-funding/advanced-trade/dashboard-overview) places chart, book ladder and live trades together, with range and chart type controls.
7. The [Coinbase app](https://docs.cdp.coinbase.com/coinbase-app/advanced-trade-apis/faq) carries the Advanced chart, book and trade history into the mobile trading view.
8. [Kraken Pro](https://support.kraken.com/articles/kraken-pro-trading-interface-guide) puts the spot quote and 24-hour numbers by the market selector above the chart and market widgets.
9. [Kraken's desktop layout](https://support.kraken.com/articles/setting-up-a-versatile-layout-on-kraken-pro) places the book and trades beside the chart, with cumulative depth available as a widget.
10. [Kraken Pro on a phone](https://support.kraken.com/articles/360056804571-how-to-place-orders-with-the-kraken-pro-app) places the price chart above the order book and trade controls.

Use the site tokens and header, a chart and its data table on the left, and depth and recent
trades on the right. On phones the chart comes first, followed by keyboard-operated Depth and
Trades tabs. Use public clears, actual resting levels and observed outside quotes. Candle
buckets without a clear carry no fabricated prices. The outside line starts with samples taken
while the page is open. Keep price direction distinct from order side.

**Tool.** [Lightweight Charts](https://www.npmjs.com/package/lightweight-charts/v/5.4.0) provides
candles, volume, markers, crosshair, numeric depth, mouse pan and touch zoom. Vendor its
standalone production build under Apache 2.0 and credit TradingView on the page. The npm
tarball's standalone production file gives SHA-256
`c46c8cf0ece6dbb2c827220ac3c4f530b839766b3f87ec604c6e4a4587f48cbd`
(`sha256sum deploy/front/site/vendor/lightweight-charts-5.4.0.js`). A Node import of the
standalone ESM reported version 5.4.0 and exported the constructors and markers used here.

**Reads.** `GET /v1/ticker` shares the trades route's indexed clear seeks and public watermark.
It stops once it has the price at or before the start of the rolling day, or reaches its read cap.
Volume uses clearing price × cleared lots once per batch. Missing baseline means no change
figure, and reaching the cap without covering the window means no partial statistics. Book time
comes from the public snapshot. The next batch clock uses the scheduler and the API's clock.
`/v1/live` is health, so refresh public reads with polling and pause in hidden tabs.

**Checks.** `python3 -I check/page_e2e.py layout-check` covers the chart, ladder and desktop
and phone layouts. `python3 -I check/read_journal_routes.py` registers the ticker case.
`cargo +1.96.0 test -p fbx-api --locked --test http` exercises the rolling totals, public
publication gate and the large-journal fixture.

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

## Codex review round 2 (market data) and rulings

Review file: `~/claude/fbx-next/pilot-guide/design/market-data-codex1.txt` (8 findings, after its
last `tokens used` line). The overseer accepted all eight; each was checked against the specs
and code cited in sections 13 and 16.

1. Operator liquidity not safe (P1): accepted; out of this plan; open decision 1 lists what a
   separate plan must settle (section 13).
2. Depth implies a price (P1): accepted; last confirmed clear only, labelled, with the
   "do not predict" line; rule 9 in one line; no crossing claim, no band (section 16).
3. New public fields (P1): accepted; none added; sell counts, operator lots and batch counts
   dropped; fields listed per display (sections 12, 16).
4. Confirmation and cursors (P2): accepted; one gate; the trade route's `after_gen`/`after_seq`
   and `next` kept; confirming told from no-trade (section 16).
5. Reference, interval, liveness (P2): accepted; a recent clear precedes the external mid; the
   interval is configurable and seals can be skipped; liveness from confirmed data advancing
   (section 16; brief Part 2).
6. Competitors and literature (P2): accepted; Xetra's open book and uncrossed levels corrected;
   Cboe a choice; unverified cells marked (brief Part 1).
7. Data budget and accessibility (P2): accepted; caps derived from the tokens and 296 px, a node
   budget, keyboard tabs, tables, line styles, contrast (section 16).
8. Tool and slice verification (P2): accepted; the CSP stated exactly; library CSP and licence
   claims to verify in a browser; slices 10-13 name their API dependency (sections 11, 16).

## Codex review round 1 on PR #256 (slices 1 and 2) and rulings

Review file: `~/claude/fbx-next/design-review-2026-11-18/design-s1-codex1.txt`; no P1, four P2,
all accepted.

1. Checkboxes can be under the 24 px target: checkboxes and radios get an explicit 24 px size
   (`--size-target-min`); V2 now holds 44 px for buttons, fields and selects and 24 px for
   checkboxes and radios (section 4's "at least 24 px (AA)"), and the funds check measures the
   withdrawal confirmation tick, the page's one checkbox, in the state that shows it
   (`confirm`, `check/page_e2e/funds_browser.py`), check V2b `checkbox_target_is_at_least_24px`.
2. The wordmark can vanish in forced colours: FC1 above.
3. Dark-scheme printing can lose the wordmark: PR1 above.
4. The token rule can be bypassed: T3 now also reads `app.js` and `index.html` (no `style`
   attribute or element, no `.style`, `cssText` or `setAttribute("style")` in script, and a colour
   literal in script only where it equals the `qr-dark` or `qr-light` token, the QR plate's
   fills); refuses `currentColor` in a colour property; refuses a `var()` of a custom property
   `app.css` never declares; allows system colours only under `forced-colors`. T1 adds every
   (text colour, background) pair that one rule of `app.css` declares together, read from the
   declarations, to section 5's fixed pairs. The fixed pairs stay: they are the plan's table for
   parts later slices style (buy, sell, outcome boxes), so they cannot all be read from today's
   rules; a check that each fixed token is used would be red until those slices.

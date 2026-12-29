# Spec 001zk-discover: every feature can be found

Class C (page only). Owner, on the live pilot: "I don't see how to navigate to the new features." Spec 001zk-page-design sets the look; this adds no new visual language. It reuses the view bar's link style, the 44 px target (`--size-target`), the focus ring and the colour tokens.

## Navigation

One "Site" navigation, the same links in the same order in both page states:

| Link | Goes to |
| --- | --- |
| Trade | `/` |
| Leaderboard | `/leaderboard/` |
| Market | `/docs/#routes` (public trades, candles and book; a Market page follows in the second pull request) |
| History | `/#history` (own fills and orders; asks for sign-in when signed out) |
| API and agents | `/docs/` |
| Help | `/terms/` (terms, feedback, what test money is) |

Where it sits, and why:

- Signed out, 1024 px and wider: inline in the top bar, after the wordmark. The bar is empty there, so nothing moves.
- Everywhere else, and always when signed in: a "Menu" button at the end of the top bar. It opens a panel with the six links and the API and agent links: Python quickstart, OpenAPI description, Summary for AI agents, MCP server (start it with `uvx fbatchex-mcp`).
- Why not the bottom bar: the phone bar is the Views bar (Trade, Orders, History, Funds, Account) and its check allows at most five targets. The signed-in trade view fills one screen, so the Menu button adds no height to the top bar.
- The current page is marked with `aria-current="page"`. On the signed-in page the History view marks History; Trade and Orders mark Trade.
- The Menu is a `details` element: it opens with Enter or Space, Escape closes it and returns focus to the button, and it works without a script.
- Targets are at least 44 px, and nothing scrolls sideways at 320 px.

## Inventory

| Feature | For | Reached from |
| --- | --- | --- |
| Trade, Orders, Funds, Account views | signed-in trader | the view bar; Trade in the Site navigation |
| History view | signed-in trader | the view bar; History in the Site navigation |
| Sign in, sign up, feedback | visitor | the front page; Help |
| Leaderboard | visitor, signed-in trader | Leaderboard in the Site navigation |
| Public market data (trades, candles, book) | visitor, API user, AI agent | Market in the Site navigation; API docs routes table |
| API docs | API user, AI agent | API and agents |
| Python quickstart | API user | the Menu panel; the API docs |
| API description (`/openapi.json`) | API user, AI agent | the Menu panel; the API docs |
| Summary for AI agents (`/llms.txt`) | AI agent | the Menu panel; the page footer |
| MCP server (`uvx fbatchex-mcp`) | AI agent | the Menu panel; the page footer |
| Terms, what test money is | visitor | Help |
| Operator bot notice | visitor, signed-in trader | the Trade view; the sign-up screen |
| Test money (faucet) | signed-in trader | the Trade view; Help |
| API keys | signed-in trader, API user | the Account view |

A feature with no row here, or a row with no way to reach it, fails the browser suite: `DN1` to `DN4` in `check/page_e2e/layout_browser.py` read the served page.

## Second pull request

Market page, History page, "What's new" line, the API index route, and the check that compares the router's routes with openapi.json, llms.txt and the docs. The navigation also reaches `/leaderboard/`, `/docs/` and `/terms/` from their own pages then, because those pages are not page-only releases.

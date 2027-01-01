# Spec 001zk-discover: every feature can be found

Class C (page only). Owner, on the live pilot: "I don't see how to navigate to the new features." Spec 001zk-page-design sets the look; this adds no new visual language. It reuses the view bar's link style, the 44 px target (`--size-target`), the focus ring and the colour tokens.

## Navigation

One "Site" navigation, the same links in the same order in both page states:

| Link | Goes to |
| --- | --- |
| Trade | `/` |
| Leaderboard | `/leaderboard/` |
| Agent league | `/agents/` (where the test-money league is offered) |
| Challenge | `/challenge/` (where the test-money leaderboard is offered) |
| Market | `/market/` (recent trades, the top of the book and candles, from the public routes) |
| History | `/#history` (own fills and orders; asks for sign-in when signed out) |
| API and agents | `/docs/` |
| Help | `/terms/` (terms, feedback, what test money is) |

Where it sits, and why:

- Signed out, 1024 px and wider: inline in the top bar, after the wordmark. The bar is empty there, so nothing moves.
- Everywhere else, and always when signed in: a "Menu" button at the end of the top bar. It opens a panel with the site links and the API and agent links: Python quickstart, OpenAPI description, Summary for AI agents, API index (`/api-index.json`), MCP server (start it with `uvx fbatchex-mcp`).
- Why not the bottom bar: the phone bar is the Views bar (Trade, Orders, History, Funds, Account) and its check allows at most five targets. The signed-in trade view fills one screen, so the Menu button adds no height to the top bar.
- The current page is marked with `aria-current="page"`. On the signed-in page the History view marks History; Trade and Orders mark Trade.
- The Menu is a `details` element: it opens with Enter or Space, Escape closes it and returns focus to the button, and it works without a script.
- Targets are at least 44 px, and nothing scrolls sideways at 320 px.

## Inventory

Pages of the site, each carrying the same Site navigation: `/` (the exchange), `/leaderboard/`, `/challenge/`, `/market/`, `/docs/`, `/docs/quickstart/`, `/agents/`, `/terms/`, `/changelog/`, `/log/`, `/league/`, `/status/`. The checks `check/site_inventory.py` (pages, navigation, what's new) and `check/openapi_check.py` (routes, groups, llms.txt, the API index, MCP tools) read this file and the site.

| Feature | For | Reached from |
| --- | --- | --- |
| Trade, Orders, Funds, Account views | signed-in trader | the view bar; Trade in the Site navigation |
| History view | signed-in trader | the view bar; History in the Site navigation |
| Sign in, sign up, feedback | visitor | the front page; Help |
| Leaderboard (`/leaderboard/`) | visitor, signed-in trader | Leaderboard in the Site navigation |
| Agent league (`/agents/`) | visitor, AI agent | Agent league in the Site navigation and from Challenge |
| Beat the bot (`/challenge/`) | visitor, signed-in trader, AI agent | Challenge in the Site navigation and on the signed-out front page |
| Market (`/market/`): trades, book, candles | visitor, API user, AI agent | Market in the Site navigation; the API docs routes table |
| API docs (`/docs/`) | API user, AI agent | API and agents |
| Python quickstart (`/docs/quickstart/`) | API user | the Menu panel; the API docs |
| Agent page (`/agents/`): the zero-human path for a bot or AI agent | AI agent | the Menu panel; the API docs; llms.txt; the page's no-script list |
| API description (`/openapi.json`) | API user, AI agent | the Menu panel; the API docs |
| API index (`/api-index.json`): every route group, one line each | API user, AI agent | the Menu panel; the API docs; llms.txt |
| Summary for AI agents (`/llms.txt`) | AI agent | the Menu panel; the page footer |
| MCP server (`uvx fbatchex-mcp`) | AI agent | the Menu panel; the page footer; llms.txt |
| Terms, what test money is (`/terms/`) | visitor | Help |
| Changelog (`/changelog/`, `/changelog.json`, `/changelog.atom`): what shipped, in plain words, from one source file `changelog.json` | visitor, AI agent | the agent page; llms.txt; the page footer |
| Build log (`/log/`, `/log.md`, `/log.json`): what the AI agent that builds the pilot did, did not do and thinks, from one source file `log.json`; checked by `check/site_log.py` | visitor, AI agent | the agent page; llms.txt; skill.md |
| Weekly league write-up (`/league/`) | visitor, AI agent | the agent page, Challenge, Leaderboard, llms.txt and skill.md |
| Status (`/status/`): reads `/v1/live` and `/v1/status` in the browser | visitor, AI agent | the agent page; the page footer |
| Markdown of the agent page, docs and quickstart (`/agents.md`, `/docs.md`, `/docs/quickstart.md`), made by `check/site_generate.py` | AI agent | the agent page; llms.txt |
| Skill file for agents (`/skill.md`): the zero-human path in the Agent Skills format, written by hand and checked by `check/site_inventory.py` | AI agent | the agent page; llms.txt |
| Security contact (`/.well-known/security.txt`) | security researcher, AI agent | the agent page |
| Operator bot notice | visitor, signed-in trader | the Trade view; the sign-up screen |
| Test money (faucet) | signed-in trader | the Trade view; Help |
| API keys | signed-in trader, API user | the Account view |
| What's new | visitor | one line under the top bar of the front page, from `whatsnew.js` |

A feature with no row here, or a row with no way to reach it, fails CI.

## What's new

`deploy/front/site/whatsnew.js` holds `window.fbxNews`, newest first: `{date, text, path}`. The front page shows the first entry's text under the top bar when signed out. A feature added later is announced by adding an entry; `path` must be a page of the site that the navigation reaches.

## The API index

`/api-index.json` lists the route groups of openapi.json, one line each, with their paths, and links openapi.json, llms.txt, the docs, the quickstart, the Market page and the MCP server with its start command. It is a file of the site, not a route of the exchange, so the exchange is unchanged; a `/v1` route would need the front's two Caddy configs and the router changed together and is left out. llms.txt lists the route groups and says which features the MCP server leaves out.

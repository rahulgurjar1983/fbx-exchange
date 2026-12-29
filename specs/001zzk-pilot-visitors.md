# Plan 1zzk: count pilot visitors and where they stop

Status: plan, 2026-12-30. Class B (page telemetry and routine deploy tooling).

## 1. What the pilot keeps

The pilot Caddyfile currently has no access log; `pilot-ops.sh errors` reads the current
container's logs. Turn on a private access log on the existing Caddy config mount. Keep
timestamps, status, and fixed page or route labels. Rotate daily for 30 days using logrotate.
The access log holds no request headers, addresses, user agents, request URLs or query strings.

For GETs of known HTML pages, Caddy asks a host-local counter over a Unix socket before
serving the file. The counter uses the connection address and user agent only in memory.
A fresh random salt keys a hash of the pair each UTC day. It discards the salt and hashes at
midnight and keeps only counts in SQLite for 30 days. A counter restart during a day can
count a returning visitor again and is marked in the report. It keeps page counts, a
known-bot versus other-client split, referrer host only, and short plain words from
`utm_source` and `ref`, counted by page view. It groups missing, unsuitable or excess labels.
The page works if the counter is down. It sets no visitor cookie or browser storage.

The page sends four anonymous events to the existing page-error endpoint under its
existing limits: sign-up opened, sign-up left (email, code or authenticator), first
accepted order observed by the page, and menu or navigation used. The page sends a fixed
event name and view with no credentials, free text, or identifier. Leaving the page is
reported when the browser delivers the event.

## 2. Operator counts

`deploy/aws/pilot-ops.sh visitors [hours]` defaults to 24 and takes 1 to 720 UTC hour buckets,
including the current partial hour. It prints per UTC day and total page views, distinct
visitors, acquisition counts, and a funnel table from front page through first fill.
Totals add daily distinct counts. Open-form events and submitted HTTP requests are
counts of actions. Accepted sign-ups and subsequent stages use the existing identity
and journal cohort by sign-up day. The anonymous steps share a date with that cohort
and have no person-level link. The report shows gaps between the early counts, anonymous
abandonment by step and exact last reached stages for the sign-up cohort. The scheduled feedback watch keeps yesterday's
UTC report as one JSON line per day in the deploy runner's private state logs.

The acceptance example in `python3 -I check/pilot_visitors_selftest.py` repeats a browser
visit, crosses midnight, visits with a bot, plants private strings and checks the counts,
retention and private daily line. The pinned front image is checked by
`python3 -I check/pilot_front.py` and the browser flow by
`python3 -I check/page_e2e.py walk-check`.

Searched 2026-12-30: [Caddy access log filters](https://caddyserver.com/docs/caddyfile/directives/log)
and [reverse proxy response handling](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)
supply the redaction and local request. Caddy 2.10.2's file writer only rotates by size, so
the host uses logrotate (`logrotate --force --state <temp-state> <temp-config>` rotated a
sample line). Python's SQLite UPSERT, URL parser and keyed BLAKE2 were exercised with
`python3 -I -c` using an in-memory database (count 2), a sample URL (host only) and a
16-byte digest. The counter needs no extra Python package.

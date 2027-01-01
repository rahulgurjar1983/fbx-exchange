# Plan 1zzl: trade on test money as a guest

Status: plan, 2026-12-30. Class A. Guest admission, credentials and lifecycle live in new
identity-store tables. Use the existing account, faucet, order and cancel records. Enable
admission only on the same test-money exchange as the faucet, with no custody access.

## 1. Identity spike

Spec 1 pins Kratos v26.2.0. The spike checked its
[identity API](https://ory-kratos.hexdocs.pm/Ory.Api.Identity.html) and
[browser API](https://ory-kratos.hexdocs.pm/Ory.Api.Frontend.html). The admin endpoints
create identities and inspect, extend or disable existing sessions. Browser login issues a
session through a credential flow. A passwordless code requires a destination and a passkey
requires enrolment. The exchange issues an opaque, HttpOnly, SameSite=Lax guest cookie, secure
on HTTPS, and uses the existing Origin and session CSRF checks. The cookie ends 30 days after the guest was created, whatever the guest does,
and the idle rule still applies. One constant, `GUEST_COOKIE_LIFETIME` in fbx-budget, holds the 30
days. Over HTTPS the cookie is named `__Host-fbx_guest`, with Secure and Path=/ and no Domain. The
exchange also reads the old name `fbx_guest` until the cookie ends, and any answer that sets a
cookie sets only the new name and clears the old one. Kratos verifies the email and
authenticator for full access.

## 2. Admission and abuse

| Risk | Control |
| --- | --- |
| Flooding | Before opening any account, commit shared UTC-hour and UTC-day quotas for the trusted requester network and a UTC-day quota for the exchange. Use the sign-up address units, including the IPv6 wide unit, and limits in fbx-budget. A creation that the faucet then refuses releases its account and its quota places. A creation whose faucet outcome is unknown keeps both. When the daily exchange quota refuses a creation, the exchange logs one `guest_cap` line, and `pilot-ops.sh agents` counts those lines by day. |
| Faucet farming | Charge guest claims against the existing competitive network and exchange faucet limits. Reserve one lifetime claim per guest and keep the reservation when the writer outcome is uncertain. |
| Leaderboard gaming | No guest represents a ranked group. The board lists guests as guest and includes their network evidence and trades in the existing linked-account rules. Retain network evidence when an account upgrades or closes. |
| Open API abuse | POST /v1/guest creates a funded guest with an ordinary read/trade key and discloses its secret once. Browser creation uses a separate same-origin POST that returns a cookie. Both share quotas, the lower writer open-order cap and normal request limits. Guests cannot use custody or production key routes. |

## 3. Lifecycle

The browser lands on Trade and shows a first-order hint. After the first fill, Account offers
“Keep this account and join the leaderboard”. Complete email verification and sign in through
Kratos to attach the verified identity to the same account. Full access and leaderboard
eligibility follow authenticator sign-in. This retires the guest cookie and any guest API key.
Email attachment reserves the exchange account for that identity so a later sign-in can finish
the upgrade. An identity that already owns an exchange account cannot take over a guest. The
registration setting still controls who can open a Kratos identity.

A guest that has no accepted order in seven days, measured from creation or its latest
accepted order, stops authenticating. A worker finishes cancel-all, including sealed
orders, and retries interrupted closures. An explicit close uses the same work. A person
who attached a verified email can finish upgrading after the cancellations settle.
The release smoke uses the same create, claim, order, fill and close routes as visitors.

## 4. Checks

Run the guest journey against the real API and writer, including production absence, cookie
and key isolation, CSRF, repeat claims, quotas, the open-order ceiling, cancellation, expiry,
upgrade and rank eligibility. Check the MCP and published API contracts. Rehearse with the
production-shaped test-money stack before release.

The focused gate is `cargo +1.96.0 test -p fbx-api --test http --locked guest_` with
`check/test_env.sh`. Run `python3 -I check/page_e2e.py walk-check` on the build server for
the Kratos upgrade and `uv run --locked --no-editable --project mcp python -I mcp/test_server.py`
for the MCP contract. Inspect the guest window and order constants with
`rg -n 'GUEST_' crates/fbx-budget/src/lib.rs`.

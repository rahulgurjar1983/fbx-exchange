# Plan 1zi: a signed-in person changes their password on the page

Status: draft plan, 2026-11-29, for issue #232 (first drafted as 1zg; renamed, since plan 1zg is failover, PR #234). Codex round 1: 3 findings, all taken; round 2: 3, all taken (sections 4 and 5). Owner, 2026-12-01: Open 1 yes, Open 2 as recommended (section 6). Risk tier A (sign-in). It adds one screen to the
page of plan 1h and one Kratos hook (fact 7), and changes no proxy rule and no market rule.

## 1. Why

Today the page cannot change a password (issue #232, from #230 and #213 item 6). The operator
sets a new one and tells the tester by phone, and that password then stays. The Sign up screen
says so. After this plan, a signed-in person changes it on the page.

## 2. Tool (searched 2026-11-29)

Kratos's own settings flow with `method: password` is the existing tool: the page already uses
the same flow for TOTP enrolment, and spec 1 part 2's proxy table already allows a password
submission from an AAL2 session ("settings flow, any other `POST`"). Ory's documents say a
password is a protected field, so the session must be younger than
`privileged_session_max_age` (ory.com/docs/kratos/self-service/flows/user-settings). Ory's
hosted Account Experience is not used: it runs on Ory Network, and this page is self-hosted
plain JavaScript behind its own `/auth/` proxy. Ory's reference UI (`kratos-selfservice-ui-node`)
is not used either: it is a separate Node.js server, a new runtime and dependency for one form.
So the page gets one more screen and no new dependency.

## 3. What Kratos v26.2.0 answers (spike, 2026-11-28, against the pinned image)

Run through the exchange's `/auth/` proxy on the local stack (`check/kratos_flows.py`'s set-up),
with a registered, verified, TOTP-enrolled identity at AAL2. No password or code was printed.

1. A new password of 3 or 7 characters: 400, message 4000032 on the `password` node, "The
   password must be at least 8 characters long, but got 3." The email, or its local part: 400,
   4000031, "The password can not be used because it is too similar to the identifier." 80
   characters: 400, 4000033, "at most 72 characters". An empty one: 400, 4000002. The flow
   stays at `show_form`.
2. A good password: 200, `state: success`, message 1050001, and a new `ory_kratos_session`
   cookie. The session stays AAL2 with the same `authenticated_at`. The old password then
   answers 400 4000006 at login, and the new one answers 422 `browser_location_change_required`
   to the AAL2 login, as any password login after TOTP does.
3. **Other sessions are not revoked.** A second AAL2 session of the same identity still answers
   `whoami` 200 after the change. `deploy/kratos/kratos.yml` and
   `deploy/aws/kratos.pilot.yml.j2` set no `selfservice.flows.settings.after.password.hooks`,
   so there is no `revoke_active_sessions` hook. Open 1 (closed 2026-12-01) adds it: fact 7.
4. **Stale session.** With `privileged_session_max_age: 5m` (both configs), after 305 s:
   `GET /self-service/settings/browser` still answers 200. The password submission, on an old
   or a new flow, weak or good, answers 403 with `error.id: session_refresh_required` and
   `redirect_browser_to` naming `login/browser?refresh=true`. The session stays AAL2 and the
   password stays.
5. A refresh login (`login/browser?refresh=true`, then the password, through the proxy's login
   limits) answers 200, keeps AAL2, moves `authenticated_at`, and the next password change
   succeeds. This plan does not use it (Open 2).
6. TOTP enrolment moves `authenticated_at`, so a person who just enrolled may change their
   password at once.
7. **With the hook** (spike, 2026-12-01, the same stack, `revoke_active_sessions` under
   `selfservice.flows.settings.after.password` in `deploy/kratos/kratos.yml`): two other AAL2
   sessions of the identity answer `whoami` 200 before the change and 401 ("No valid session
   credentials found in the request.") after it. The session that made the change answers 200,
   still AAL2, with the same `authenticated_at`, and a second change from it succeeds (200
   `success`). The hook ends Kratos sessions only; the exchange's API keys are not Kratos's, and
   check 7 shows a key made before the change still signs requests. Script and log:
   `fbx-next/design-review-2026-11-18/pwchange-round2/spike_revoke.{py,log}`.

## 4. Screens and words

- **Trading** gets a "Change password" button beside "Sign out".
- **Change password** (a screen of its own, polling stopped): "New password" and "Repeat the new
  password" (both `type=password`, `autocomplete=new-password`), the alert box, a "Change
  password" button and "Back to trading".
- Two different entries: "The two new passwords are not the same; type the same new password
  twice." Nothing is sent.
- Kratos's 400: its messages as text, on the same screen (fact 1's words are plain already).
- Each attempt first clears the alert, so an earlier message never stays beside a later one.
- Success: both password fields are cleared at once, then Trading again, status "your password is
  changed; your other signed-in sessions are signed out; your API keys still work". If anything
  that opens Trading reports a failure (for example `/v1/markets` answers 503, the keys read fails, or a session read ends the
  session), the status says both facts: "your password is changed, but " and that failure's own
  words, on the screen the failure leaves (Trading or Sign in). Since plan 1zg slice 3, a 5xx or
  a lost answer while opening Trading (for example `/v1/markets` 503) leaves "Temporarily
  unavailable", which retries by itself: the status there is "your password is changed, but the
  exchange is restarting; you stay signed in", and when the exchange serves again the page opens
  Trading by itself and shows the success words above, so the change is never left unsaid.
- **Other sessions** (fact 7): Kratos ends them at the change. Another browser signed in to the
  same account gets 401 at its next read and shows Sign in with the page's existing words "your
  session ended; sign in again". The browser that made the change stays signed in. API keys
  are not revoked; a person who wants a key gone revokes it in the keys list.
- **An order that ended browser holds pending** (plan 1zg slice 3, sent again on its
  `client_id` after an outage): the page sends nothing after the ended session's first 401, on
  any read, write or the session read that refreshes a CSRF token; the pending order goes with
  the ended session, and signing in again does not send it. The page says only "your session
  ended; sign in again"; the history shows whether the order exists. A request the exchange
  accepted before the change still completes: the exchange asks Kratos `whoami` on every
  session request and caches nothing (`crates/fbx-api/src/http.rs`, `session()`, called from
  `signed_in()`), so the bound is one request's lifetime.
- **Operator reset** (spec 1x section 6, `deploy/aws/pilot-reset-identity.sh password`): it sets
  the password through Kratos's admin API, outside the settings hook, so the script also deletes
  the identity's sessions (`DELETE /admin/identities/{id}/sessions`, as its `revoke` mode does):
  a session open before the reset is refused after it.
- An answer to the password submission that does not prove the change was refused has an unknown
  outcome: a lost answer (a network error after it was sent), a 5xx such as the front's 502 or
  504, a 200 whose body is not Kratos's `success`, or any status not listed here. The fields are
  cleared and the alert says "The answer could not be read, so the change may have gone through.
  When you next sign in, try the new password first, then the old one." Answers that prove
  nothing changed keep the fields: Kratos's 400 with its messages, 403
  `session_refresh_required`, the proxy's 401, 403 `aal` and 429, and 410 (the flow expired:
  the outage words). A failure before the submission is sent (starting the flow) keeps the
  fields and the outage words.
- 403 `session_refresh_required`: the page signs out through Kratos's logout flow, as "Sign out"
  does, shows Sign in and says "To change your password, sign in again: a password change needs a
  sign-in from the last few minutes." A failed sign-out shows the sign-out failure words, as
  today.
- 429: "too many requests; wait a moment", the page's existing words, on the same screen. 401:
  the session ended, Sign in. The proxy's 403 `aal`: the TOTP login. Anything else: the outage
  words.
- The Sign up note's password line becomes: "If you lose your password, the operator sets a new
  one and tells you by phone, and you keep your account; once signed in, you can change your
  password on this page."
- The passwords live only in the form fields and the one request body. Nothing is logged or
  stored.

## 5. Checks

In `check/page_e2e/browser.py`, each a `PASS` line, run by `python3 -I check/page_e2e.py` (the
full page check, in CI) and alone by `python3 -I check/page_e2e.py password-check`. Each fails
on today's page, which has no "Change password" button.

1. `password_change_refuses_two_different_new_passwords_before_any_request`.
2. `password_change_shows_kratos_password_rules_as_text`: 3 characters and the email as the
   password show fact 1's words; one submission each.
3. `password_change_clears_an_earlier_alert_and_keeps_the_fields_when_the_flow_cannot_start`:
   after the mismatch alert, a start of the flow the test aborts (`route.abort`) leaves no
   alert, the outage words, both fields as typed, and no submission.
4. `password_change_shows_a_429_as_too_many_requests` (the test answers the submission 429).
5. `password_change_with_a_lost_answer_says_the_change_may_have_gone_through`: three times the
   test lets the submission reach Kratos, asserts Kratos answered 200 `success` (so the check
   cannot pass on a refused change), and then drops the answer (`route.abort`), replaces it with
   a 502, or replaces it with a 200 whose body is not JSON; each time the fields are empty and
   the alert says the words above.
6. `password_change_that_cannot_reopen_trading_says_both_facts`: right after a change the test
   answers `/v1/markets` 503 (Temporarily unavailable, "…but the exchange is restarting; you stay
   signed in"; once the test stops answering 503 the page opens Trading by itself with the
   success words), aborts the keys read (Trading), and answers `/v1/session` 401 (Sign in); each
   time the status is "your password is changed, but " and that failure's words.
7. `password_change_signs_out_the_other_sessions_and_keeps_this_one`: a second browser of the
   identity, signed in before the change, answers 401 at its first read sent after Kratos
   accepted the first change and shows Sign in with "your session ended; sign in again"; the
   changing browser still reads `/v1/session` 200; an API key made on the page before the change
   still answers `/v1/balance` 200; a plain change shows the success words above.
8. `password_change_replaces_the_old_password`: the old password is refused, the new one and TOTP
   sign in; no password is in a request URL, the console or browser storage.
9. `password_change_with_a_stale_session_asks_to_sign_in_again`: the test waits until the
   session's `authenticated_at` plus `privileged_session_max_age` (read from `kratos.yml` by
   `check/page_e2e.py`, not written in the test) has passed. The change is refused, the session
   ends (`/v1/balance` 401), the page says the words above, the unchanged password signs in, and
   the change then succeeds. It uses the browser that signed in with the new password in check 8,
   since check 7's other browser is signed out. In the full run the wait overlaps the other
   checks.
10. `a_password_change_elsewhere_ends_the_session_and_the_page_sends_its_pending_order_no_more`
   (`check/page_e2e/outage_browser.py`, in the full page check and `outage-check`): an order
   pending in an outage, a password change from a second browser, then the outage ends. The
   check says which case it saw: either order posts after the change exist, at least one was
   answered 401, none otherwise, and the rest were cut off by the page as it ended the session
   (plan 1zg's resume can send a pending order twice within milliseconds; the first 401 ends
   the session and aborts the other), or there is none. The Sign in screen's first showing is stamped in the page;
   no order post follows it; after signing in again the `client_id` is not in the history.
   The same with the order post answered 403 `csrf`: the CSRF refresh's session read answers
   401, the page shows Sign in at once, and no further order post is sent or scheduled.
11. `check/pilot_identity_local.py` L.3b
   `an_operator_password_reset_signs_out_the_sessions_open_before_it`: a session that answers
   `whoami` 200 before the `password` reset answers `whoami` and `/v1/session` 401 after it.
12. `check/pilot_front.py` 2.7 `pilot_kratos_signs_out_the_other_sessions_at_a_password_change`:
   the rendered pilot Kratos file has the same hook as the local one, which checks 7 to 9 run.

The Sign up note check takes the new line.

## 6. Open (recommended answer first)

1. **Revoke other sessions at a password change?** Closed 2026-12-01, owner: yes. The
   `revoke_active_sessions` hook goes under `selfservice.flows.settings.after.password` in
   `deploy/kratos/kratos.yml` and `deploy/aws/kratos.pilot.yml.j2` (fact 7, section 4, checks 7,
   10, 11 and 12). The changing session stays; API keys stay.
2. **Confirm with the password instead of signing out.** Closed 2026-12-01, as recommended:
   keep the sign-out (fewer states, the same words as a normal sign-in). Fact 5's refresh login
   is a later polish, not this plan.

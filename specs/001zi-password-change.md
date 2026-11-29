# Plan 1zi: a signed-in person changes their password on the page

Status: draft plan, 2026-11-29, for issue #232 (first drafted as 1zg; renamed, since plan 1zg is failover, PR #234). Codex round 1: 3 findings, all taken; round 2: 3, all taken (sections 4 and 5). Risk tier A (sign-in). It adds one screen to the
page of plan 1h and changes no proxy rule, no Kratos setting and no market rule.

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
   so there is no `revoke_active_sessions` hook. This plan keeps that and says it on the page
   (Open 1).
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
  changed; your other signed-in sessions stay signed in". If anything that opens Trading reports a
  failure (for example `/v1/markets` answers 503, the keys read fails, or a session read ends the
  session), the status says both facts: "your password is changed, but " and that failure's own
  words, on the screen the failure leaves (Change password, Trading or Sign in).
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
   answers `/v1/markets` 503 (fields empty, Change password stays, "Back to trading" opens it),
   aborts the keys read (Trading), and answers `/v1/session` 401 (Sign in); each time the status
   is "your password is changed, but " and that failure's words.
7. `password_change_with_a_fresh_session_changes_the_password`, and the other session still reads
   `/v1/session` 200 (fact 3).
8. `password_change_replaces_the_old_password`: the old password is refused, the new one and TOTP
   sign in; no password is in a request URL, the console or browser storage.
9. `password_change_with_a_stale_session_asks_to_sign_in_again`: the test waits until the
   session's `authenticated_at` plus `privileged_session_max_age` (read from `kratos.yml` by
   `check/page_e2e.py`, not written in the test) has passed. The change is refused, the session
   ends (`/v1/balance` 401), the page says the words above, the unchanged password signs in, and
   the change then succeeds. In the full run the wait overlaps the other checks.

The Sign up note check takes the new line.

## 6. Open (recommended answer first)

1. **Revoke other sessions at a password change?** Recommended: yes, add the
   `revoke_active_sessions` hook under `selfservice.flows.settings.after.password` in both
   configs, in its own change, since a person who changes a password the operator told them
   may want every other session gone. This plan does not change session policy.
2. **Confirm with the password instead of signing out.** Fact 5 shows a refresh login keeps the
   session. Recommended: keep the sign-out for now (fewer states, the same words as a normal
   sign-in); the refresh is a later polish.

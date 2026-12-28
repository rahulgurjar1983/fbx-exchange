# Spec 1l: the web page on the host

Status: draft, 2026-11-13. Slice 8 of Rahul's approved real-money pilot plan.

## Why

The page in spec 1h runs only locally. The try host cannot register users or show custody journeys.
This slice serves the page on the certification host and a new AWS pilot host, and adds those journeys.
The pilot host uses a mainnet format-2 journal under the mainnet-pilot amendment, spec 1m.
The same deployment serves both hosts, with settings for each host.
It changes spec 1 part 2's decision to wait for spec 2 before deploying Kratos.
It also changes spec 1h's local-only restriction for certification.
This slice does not make the host production-ready.

## 1. Identity on the host

Terraform and Ansible deploy the same stack to the existing certification host and the new AWS
pilot host. Host parameters select the origin, journal, identity and registration settings.
The systemd unit starts the base and host Compose files with the host identity configuration.
It uses pinned images and `--no-build`. Caddy serves the page at each host's HTTPS origin and
forwards `/auth/` and `/v1` to the exchange. The certification origin is
`https://cert.fbatchex.com`. The existing `/auth/` proxy remains the only public path to Kratos.
Spec 1i's sign-in limits must be active before the host serves registration.

Use the existing Kratos database role, database, migration job, schema and configuration as the
starting point. Persist PostgreSQL across restarts. Run migrations before Kratos starts.
Run Kratos without `--dev`, with the public base URL under the host's HTTPS origin and `/auth/`.
Set return and UI URLs to that origin. Session cookies are Secure, HttpOnly, SameSite=Lax and
host-only. Keep registration verification by emailed code and password login with TOTP.
Certification registration stays open. Pilot registration is invite-only. Only email addresses
the operator lists may register. Verification is still required for listed addresses.

**The invite list** is a file, one email address per line, named by `FBX_REGISTRATION_INVITES`
(unset: registration is open). The exchange's `/auth/` proxy enforces it, since every flow
submission already passes through it:

- A registration whose `traits.email` is not listed is 403 `invite`, and nothing reaches Kratos.
  The page shows it as "Sign-up is by invitation, and this address cannot sign up. Check that you
  typed the exact address you were invited with. To ask for an invitation, use Send feedback on the
  sign-in page." (spec 1h, Sign up), never as an outage. The
  answer says only that the list does not hold the address; it is the same for any unlisted
  address, registered or not (a registered address taken off the list gets it too).
- A verification submission that names an unlisted `email` is 403 `invite`, so Kratos mails no
  stranger. A submission with a code alone passes.
- A settings `profile` change to an unlisted address is 403 `invite`. The session is checked
  first, so a caller with no session learns nothing about the list.
- File lines are trimmed; submitted addresses are compared as sent in ASCII lower case, so spaces
  around a submitted address result in 403. Entries are printable ASCII with exactly one `@` and
  non-empty parts on both sides; internationalised addresses cannot be invited in the pilot. Every
  line ends in a newline and the file is at most 65,536 bytes.
- The file is read again at each such submission: the operator adds an address without a restart.
  A file that cannot be read or holds a malformed line answers 503, never an open registration.
- The exchange refuses to start with the setting and no Kratos, or with a file it cannot read.
- Sign-in is not checked: an address taken off the list keeps its account. The operator removes
  an account through Kratos's admin API.
- `deploy/compose.invites.yaml` mounts the host directory `FBX_INVITES_DIR` (file `invites`) read
  only and sets the variable. Write the new list to a second file in that directory and rename it
  over `invites`; the directory mount permits this. A cut-off read then returns 503 or a shorter
  list, never a longer one.

The host's namespace holder joins `identity-admin`, since the exchange shares its network
namespace. Kratos and the holder alone join that network. Neither Kratos port is published.
Kratos binds both ports to its private alias. PostgreSQL stays on `identity-store`.
Give Kratos a separate outbound network for SES, without exposing its ports there.
Keep the proxy's public and admin upstreams on `identity-admin`.
The host overlay must resolve Compose's `network_mode` and `networks` conflict explicitly.

Spec 2 still owns identity event capture and reconstruction. Until then, identity data is not
rebuildable from the journal. On the pilot host, back up the Kratos database daily to S3 with
encryption. Protect access to the backups and the encryption keys. Test a restore and sign-in
before funding the pilot. A restore loses identity changes since the last successful backup,
including registrations and credential changes. Monitor backup failures and document restoration.
The operator must disclose the identity recovery limitation to certification testers before
registration. Do not claim these backups supply spec 2's recovery guarantees.

## 2. Mail and host secrets

Use Kratos's courier with authenticated SES SMTP and verified TLS. Replace Mailpit on this host
only. The local identity stack keeps Mailpit. Use a verified `fbatchex.com` sender identity and
`no-reply@fbatchex.com`. Terraform manages the SES identity and its Route 53 DKIM records.
Publish SPF for the actual sending domain and a DMARC policy with a monitored aggregate report
address. Preserve existing DNS records and avoid a second SPF record. Verify SPF and DKIM
alignment with the From domain, and verify DMARC passes on a received message.

Request SES production access in the sending region before inviting testers. Until AWS grants
sandbox exit, only verified recipients may receive mail. Record the region and approval in the
runbook. Monitor quotas and delivery failures. Route SES bounce and complaint notifications to
an operator-monitored destination. Alert on failures and investigate promptly. Do not repeatedly
send to a permanently bounced or complaining address. Provide an operator process to correct or
clear suppression after the address is fixed. Never put a verification code in an alert or log.

Generate existing Kratos and database secrets on the host as the deployment already does. Provision
SES SMTP credentials through a protected host-only secret file, outside Terraform state, Ansible
variables, the repository and images. Limit the SMTP identity to sending from the approved identity.
Only the services that need each secret can read it. Keep secret directories private and files
owner-readable only. Do not print secrets in deployment output, Compose diagnostics or logs.
Document credential rotation, revocation and restart, including recovery from an SMTP failure.
Do not rotate Kratos encryption or cookie secrets on ordinary deployment or restart.

## 3. Deposit and withdrawal screens

These routes and their response contracts are owned by slice 4, the custody implementation in
`fbx-custody/specs/003-testnet-custody.md`. This slice consumes them; it does not invent them.
Use the session at AAL2, the existing same-origin proxy and the spec 1h CSRF rules.
Keep server text as text, secrets out of browser storage, and the existing page protections.

- The page needs the journal's rails from a server route owned by slice 4. Each rail has an asset,
  network and minimum. List the rails the server reports; do not hard-code networks. Spec 1m sets
  the pilot rails to BTC on bitcoin, USDT on ethereum and ETH on ethereum for gas. USDT on Tron
  is off the pilot path.
- `GET /v1/deposit-address` requests an address for the chosen asset and network. Show the asset,
  network and full address. Warn the user to send only that asset on that network.
- `GET /v1/deposits` supplies the paged deposit list. Fetch subsequent pages and refresh status.
  Show asset, network, amount, transaction identity and state. Pending is not spendable.
  Credited is available in the pooled asset balance. Suspense is not credited and needs operator
  review. Show removed deposits as removed, and refresh the balance after a change.
- `POST /v1/withdrawals {client_id, asset, network, to, amount}` requests a withdrawal.
  Use exact decimal strings, never floating point. Validate the chosen rail and amount before sending.
  On the pilot host, pick the destination from the account's allowlist reported by the server.
  Show pending additions and their activation times. Do not offer a free-text destination there.
  Spec 1m owns the journaled allowlist and its delay. Certification keeps a free-text destination.
  Show server refusals in words, including invalid address, minimum, precision, limit, insufficient
  funds, frozen account and paused rail.
- Before submission, show a confirmation with asset, network, destination, amount and any fee
  supplied by the contract. Only an explicit confirmation submits. Editing returns to the form.
  Draw a fresh client id per intent. Keep its fields and id in memory until the outcome is known.
  A retry after a lost answer uses the same id and fields, subject to slice 4's idempotency contract.
  Show an unknown outcome and refresh history; do not create a second intent blindly.
- `GET /v1/withdrawals` supplies history with state, attempts, transaction ids and confirmations.
  Refresh it and the balance. Show requested, waiting for liquidity, sending, sent and completed
  as the contract permits. Show failed as failed and explain that the held funds are released
  only when the API says so. Show cancelled as cancelled and refresh the released balance.
- `DELETE /v1/withdrawals/{id}` cancels a requested withdrawal. Offer cancel only while requested.
  Show the server's refusal if sending won the race. A lost cancellation answer is unknown;
  refresh history and do not blindly resend it.

The page never presents pending or suspense deposits as spendable. It never presents a submitted
withdrawal as completed before the API does. It shows transaction ids as text.
The page inherits spec 1h's session expiry, sign-out, lost-answer and stale-response protections.

## 4. Deployed browser checks

Write tests before implementation. Each test must fail without the behavior it checks.
Run the browser against both deployed HTTPS hosts using isolated test accounts. Use testnet assets
on certification. Exercise pilot controls without funding real-money withdrawals in browser tests.
Use a controlled real mailbox for the SES code; never read Mailpit on the host.
Use slice 4's controlled testnet fixture to advance custody states and create failure cases.
The fixture must exercise the deployed custody routes, not replace their browser responses.
Record no passwords, codes, TOTP seeds, cookies or SMTP credentials in test output.
The run also checks same-origin browser requests, TLS, cookie flags and the page security headers.

## Build or buy

- **Kratos courier and SES:** use the existing courier over SES SMTP. Kratos owns verification
  flows and SES supplies external delivery without a new mail application.
- **Postmark:** do not add another provider and account for this host. It remains an alternative
  if SES delivery or operations prove unsuitable.
- **Kratos courier alone:** it sends through a configured transport; it does not replace an
  external delivery service. Mailpit is suitable only for local capture.
- **Invite list:** Kratos can interrupt a registration with a web hook (Ory's "actions"), and
  a community hook, `kratos-allowlist`, checks email domains. Neither is used: a web hook needs a
  listener Kratos can call, which would be the exchange again over a new path; the community hook
  lists domains, not addresses; and the proxy already parses every submission, so one check
  there also covers verification and profile changes.
- **Custody:** consume slice 4's routes and state machine. A second page-specific custody service
  would duplicate holds, idempotency and settlement decisions.

## Done when

Each item is a named test, written before its code and failing without that code.
Browser tests run against the applicable deployed host unless the item names another check.

- **Verified users sign in:** register, receive an SES code, verify, sign in, enrol TOTP, sign
   out, and sign in again with password and TOTP. Reload retains the correct session state.
- **Identity stays private:** host checks find no published Kratos ports. External requests cannot
   reach its admin API. The page reaches public flows through `/auth/` over verified HTTPS.
- **Identity survives restart:** register, restart the stack, then sign in with the same credentials.
   The migration job completes before Kratos starts. Cookies have the specified flags.
- **Mail authenticates and failures surface:** inspect a received message for aligned SPF and DKIM
   and passing DMARC. Verify sandbox exit in the sending region. Inject bounce and complaint events
   into the configured notification path and assert an operator alert without code or secrets.
- **Secrets stay private:** host checks verify ownership and access for every secret. Deployment,
   container logs, Terraform state and browser output contain none of the test secret values.
   Restart preserves Kratos secrets. Rotate SMTP credentials and deliver another code.
- **Deposits become spendable only after credit:** request each rail's address and show its network.
   Send a test deposit, observe pending, then credited and the updated balance. Page through history.
- **Suspense and removal are clear:** drive a deposit into suspense, then a removed disposition.
   The page shows each state and never counts suspense as available. It refreshes the balance.
- **Withdrawal needs confirmation:** choose or enter a valid destination and amount. Editing or leaving the
   confirmation sends no request. Confirming sends one request with the displayed fields and CSRF.
- **Withdrawal reaches completion:** request a funded testnet withdrawal and observe requested,
   sending, sent and completed as available. Show its transaction id and confirmations.
- **Cancellation releases the hold:** cancel a requested withdrawal and show cancelled and the
    refreshed balance. Race cancellation with sending and show the server's refusal when it loses.
- **Failure and refusal are clear:** drive a failed withdrawal and show its state and correct
    balance. Exercise each listed validation or server refusal without falsely showing success.
- **Lost answers do not duplicate withdrawals:** drop a request answer after the server accepts it.
    Show unknown, refresh history, and retry with the same id and fields. Assert one withdrawal.
    Drop a cancellation answer and assert no blind resend.
- **Browser protections hold:** assert same-origin requests, headers, text-only server content,
    CSRF on writes, and no secrets in browser storage or console. Sign out clears account data.
- **Both hosts use one deployment:** deploy with host parameters and verify each HTTPS origin,
    identity configuration and journal. Verify the pilot uses its mainnet format-2 journal.
- **Rails come from the server:** change the reported rails in a controlled fixture and verify
    the page lists each asset, network and minimum. Verify the pilot reports the spec 1m rails
    and does not offer USDT on Tron.
- **Pilot identity can be restored:** verify encrypted daily S3 backups and failure monitoring.
    Restore a backup before funding and sign in with a restored identity. Verify the runbook states
    that changes since the last successful backup are lost.
- **Pilot destinations are allowlisted:** verify the page offers server-reported active addresses,
    shows pending additions and activation times, and has no free-text destination. Verify
    certification still accepts free text.
- **Pilot registration is invite-only:** verify a listed email can register and verify its email.
    Verify an unlisted email is refused, including a direct registration request. Verify certification
    registration remains open. Proved by the `with_invites_*` and invite-file tests in
    `crates/fbx-api/tests/auth.rs`, the start refusal in `tests/binary.rs`, and against real
    Kratos by `python3 -I check/kratos_flows.py`. Open registration without the list is proved
    against real Kratos by `python3 -I check/page_e2e.py`, which runs the stack with no invite
    overlay.

## Open

- Slice 4 must settle the rails and allowlist routes, exact response fields, pagination and
  idempotency details before this page is implemented. Map its actual states and fees without inventing additional API fields.
- SES production access and a monitored bounce destination require operator action. Do not invite
  unverified testers until both are working.
- The identity recovery limitation remains until spec 2 lands. The pilot uses daily backups as its
  interim measure and still needs the remaining pilot controls.

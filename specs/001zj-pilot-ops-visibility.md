# Plan 1zj: the pilot operator can see requests, keeps container logs, and is told when the exchange is down

Status: plan, 2026-11-29. Measured on fbx-exchange `origin/main` 0973c7c6 and on read-only AWS
answers (profile `fbx-pilot`, us-east-1). Nothing was written to AWS or to a live host.

Why a new plan and not a section of plan 1x: plan 1x builds the pilot host's stack; this plan adds
watching to it and also changes the certification custody stack (plan 1zb's alarms). One small file
that cites both is easier to review than edits in two long plans.

## 1. The problem

The first real testers used the pilot on 2026-11-29
(`~/claude/fbx-next/pilot-guide/first-use-findings-20261129.md`). Five findings are operator
blind spots:

- **F2. No request log.** The Caddyfile has no `log` directive; nothing records status, route,
  latency, client or browser per request.
- **F3. Nothing watches the live exchange host, and 5 alarms are red all the time.** No alarm reads
  a metric of `i-0b91afa53bb1e7aa7`. Five alarms sit in ALARM on missing data (section 5).
- **F7. Container logs are lost on every recreate and grow without a bound.** Docker's `json-file`
  driver has no `max-size`; `docker compose up` after a change removes the old container and its
  log with it.
- **F9. The page advertises HTTP/3 on a closed port.** `alt-svc: h3=":8443"`; the host publishes
  TCP 80 and 443 only.
- **F10. The emailed code lives 60 minutes; the flow and the guide say 45.**

Out of scope: request logging inside the exchange binary, dashboards, paging services, any new
AWS or third-party account.

## 2. Build or buy (searched 2026-11-29)

| Need | Chosen | Rejected | Source |
|---|---|---|---|
| Request log | Caddy's own access log (`log`), `format filter` to drop fields, `log_append` to add the fixed ones, the file writer's rolling | a log shipper, a log line in the exchange binary | S1, S2 |
| Log rolling | Caddy's file writer: `roll_size`, `roll_keep`, `roll_keep_for`, `mode` (gzip by default) | logrotate (needs a signal or copytruncate into a read-only container) | S1 |
| Container logs that outlive the container | Docker's `journald` driver per service, the host journal bounded by a `journald.conf` drop-in | `json-file`/`local` with `max-size`: bounded, but the log is deleted with the container (S4) | S3, S4, S5 |
| Down alarm | Route 53 HTTPS health check on the Elastic IP with the pilot name, its `HealthCheckStatus` alarm to `fbx-pilot-alerts` | the CloudWatch agent (installs and runs on the host, pays custom metrics); `put-metric-data` from a timer (the host reports on itself, so a dead host sends nothing) | S6, S7 |
| Host alarm | EC2 `StatusCheckFailed_System` and `StatusCheckFailed_Instance`, published by EC2 every minute with no agent | the CloudWatch agent | S8 |
| HTTP/3 | turn it off: `servers { protocols h1 h2 }` | opening UDP 443 widens exposure | S9 |

Spike results the plan relies on (run with the pinned `caddy:2.10.2@sha256:c3d7ee5d…` binary,
`check/pilot_access_log.py` repeats them):

- `caddy adapt` turns `roll_size 20MiB`, `roll_keep 30`, `roll_keep_for 720h`, `mode 0640` into
  `roll_size_mb 20`, `roll_keep 30`, `roll_keep_days 30`, `mode "0640"`; the file is made
  `-rw-r-----`.
- With `request delete` the entry has no headers, no URI and no query. Cookie and Authorization are
  gone, not only `REDACTED` (Caddy's default redaction, S1, keeps the key).
- `{rp.upstream.latency_ms}` and `{rp.upstream.duration_ms}` are set on proxied requests and `null`
  elsewhere. `{rp.status_code}` is set only inside `handle_response`, so it is `null` here: the
  upstream's status is the entry's `status` whenever `upstream_latency_ms` is not null. No
  `upstream_status` field is logged.
- Two sites importing one `log` snippet share the one file.
- `protocols h1 h2` removes the `alt-svc` header.

## 3. Design

### 3.1 Request log (F2)

`deploy/aws/Caddyfile.pilot.j2` gets a snippet `(access_log)` imported by both the HTTP and the
HTTPS site. Each entry has exactly these keys:
`level ts logger msg method path remote_ip user_agent tls_version status size bytes_read duration
upstream_latency_ms upstream_duration_ms`.

- `ts` is RFC 3339 with nanoseconds, UTC. `duration` is seconds; the upstream fields milliseconds.
- `path` is never the path the client sent. It is a **route template** from a fixed list, or the
  constant `other` (Codex round 1, P1: masking by pattern let an unknown path such as
  `/auth/self-service/recovery/<token>` into the log, and Caddy logs refused and unknown routes
  too). The list is Caddy's own `map` (S11) in `Caddyfile.pilot.j2`: one anchored regexp per
  template, in order, then `default other`. A template's only variable part is `{id}`, matched by
  `[^/]+` and logged as the literal `{id}`, so the id's value never reaches the log. The list holds
  40 templates (`grep -c '^\t\t~^' deploy/aws/Caddyfile.pilot.j2`):
  - the 18 routes of `crates/fbx-api/src/http.rs` `router()` (`/v1/markets` ... `/v1/keys/{id}/addresses`,
    `/v1/faucet` included);
  - `/auth` and `/auth/` of the proxy's `router()`, and the 15 paths its `route()` forwards:
    `/auth/sessions/whoami`, `/auth/self-service/logout/browser`, `.../logout`,
    `.../settings/browser`, `.../settings/flows`, `.../settings`, and for each of `FLOWS`
    (registration, login, verification) `.../<flow>/browser`, `.../<flow>/flows`, `.../<flow>`;
  - the 5 files the site serves: `/`, `/index.html`, `/app.js`, `/app.css`, `/vendor/qrcode.js`.
  Every other path, a recovery link, an address, a flow id in the path, a double-encoded or
  `..` path or an admin path, is logged as `other`. Kratos flow ids are in the query, which is
  gone. A new route is classified on purpose: check L.6 reads the routes from the Rust source and
  the site directory and fails when one has no template, or a template no route.
- Spiked with the pinned Caddy 2.10.2 (L.5 repeats it): Go's server answers a bad escape (`%zz`)
  400 and a request head over 1 MB 431 before any handler, so neither is logged; it never answers
  414. curl refuses to send a URL over 1 MB (exit 100), so L.5 sends that request raw with `nc`.
  The front's own output (stderr, which goes to the journal, 3.2) holds no planted path either.
- Never logged: any request or response header except the user agent (so no Cookie,
  Authorization, Set-Cookie or CSRF token), the query string, the request body, `user_id`.
- File: `/opt/fbx/caddy/log/access.log` on the host, mounted at `/var/log/fbx-front` in the
  front container. Directory `65532:65532 0750`, file `0640`: readable by root and by uid 65532
  (the front container's user) alone.
- Bound: it rolls at 20 MiB, keeps 30 gzipped rolls and none older than 30 days. So at most 31
  files, the live one at most 20 MiB. Retention: 30 days.

### 3.2 Container logs (F7)

`compose.pilot.yaml` sets `logging: {driver: journald, options: {tag: "{{.Name}}"}}` on every
service of the merged pilot stack. Entries go to the host's journal, which keeps them after the
container is removed or recreated; `docker logs` still reads them (S3), and
`journalctl CONTAINER_NAME=fbx-exchange-1` reads them after a recreate.

The play installs `/etc/systemd/journald.conf.d/10-fbx.conf` (`deploy/aws/journald.host.conf`):
`Storage=persistent`, `SystemMaxUse=1G`, `SystemMaxFileSize=64M`, `MaxRetentionSec=30day`
(S5). The host's root disk is 20 GB with 16 GB free (finding "Healthy"), so 1 GB is 6% of the
free space. Retention: 30 days or 1 GB, whichever comes first.

### 3.3 Down and unhealthy alarms (F3)

In `deploy/aws/terraform/pilot` (the stack that owns the exchange instance, its Elastic IP and
`fbx-pilot-alerts`, whose one subscription is the owner's mail):

- `aws_route53_health_check.exchange`: HTTPS, the Elastic IP, port 443, `fqdn` the pilot name
  (for SNI and Host), path `/v1/markets`, every 30 s, 3 failures, three checker regions
  (us-east-1, us-west-1, us-west-2, the minimum, S6). It moves to `/v1/live` once plan 1zg slice 1
  (#246) merges: a one-line change.
- `aws_cloudwatch_metric_alarm.exchange_down`: `AWS/Route53` `HealthCheckStatus` minimum below 1
  for 60 s, missing data breaching, to `fbx-pilot-alerts` on alarm and OK.
- **Identity readiness (Codex round 1, P2): not built, proposed.** `/v1/markets` does not touch
  Kratos, so the down alarm stays green while nobody can sign in. No public path proves Kratos is
  ready through the proxy today: the proxy's `route()` (`crates/fbx-api/src/auth.rs`) forwards
  only the 15 paths of 3.1, and Caddy sends `/auth/*` to the exchange, never to Kratos. Of those,
  `GET /auth/sessions/whoami` without a session answers 401 and every settings path needs a
  session (Route 53 counts only 2xx and 3xx as healthy, S6); `GET .../login/browser` answers 303
  but writes a new Kratos login flow per probe, and Route 53's checkers probe every few seconds,
  so the flow table would grow without a bound. Kratos's `/health/ready` is on its public port
  but is not forwarded. The smallest safe path, **proposed, not built**: one more line in
  `route()`, `GET /auth/health/ready`, forwarded to Kratos's public (never admin) `/health/ready`,
  answering its 200 or 503 with no body; then `aws_route53_health_check.identity` (HTTPS, the
  same EIP and name, path `/auth/health/ready`, 30 s, 3 failures, 3 regions) and its alarm
  `fbx-pilot-identity-down` to `fbx-pilot-alerts` on alarm and OK, a copy of the exchange's
  pair. Cost: section 6. Owner decision 3.
- **The trading path.** A synthetic trade is out of scope. The trading-path check is the live
  smoke `python3 -I check/pilot_smoke.py https://pilot.fbatchex.com` (plan 1x row 8: sixteen
  `PASS`). It is not scheduled in this repo (`grep -n schedule -A2 .github/workflows/*.yml`
  lists only `daily-audit` and `fuzz-journal`): the operator runs it, and a failure is its
  `FAIL` lines and exit 1 in the operator's terminal; nothing pages. Scheduling it is owner
  decision 4.
- `aws_cloudwatch_metric_alarm.exchange_system_check` and `.exchange_instance_check`:
  `AWS/EC2` `StatusCheckFailed_System` / `_Instance` maximum at or above 1 over two 1-minute
  periods, missing data breaching, to `fbx-pilot-alerts`. They notify only; EC2's simplified
  automatic recovery stays on (plan 1zg E23). A reboot action is owner decision 2.

### 3.4 Custody alarms, plan check moves, log file modes (Codex round 1)

- **Custody alarms cannot be forgotten (P2).** `custody_service` loses its default in
  `deploy/pilot-cert/terraform/variables.tf`, so every plan of the stack must set it:
  `pilot-cert.tfvars` holds `custody_service = false` until W10 and `custody_service = true` from
  W10 (plan 1zb section 7's inputs list it, which `check/runbook_tfvars.py` (I.1) requires). The
  real Terraform refuses a plan without it ("No value for required variable", spiked; C.1). The
  custody rollout's own gate, `rollout.sh ... W10`, refuses before the play unless
  `pilot-cert.tfvars` holds the line `custody_service = true`; after the play it runs `tf.sh plan`
  and `tf.sh apply`, then `aws cloudwatch describe-alarms --alarm-names fbx-pilot-cert-health
  fbx-pilot-cert-cert-expiry fbx-pilot-cert-unlock` must name all three, else W10 fails (S5.11m).
- **The plan check follows `moved` (P2).** `check/pilot_cert_plan.py` reads each change's
  `previous_address`. A move is allowed only from `health`, `cert_expiry` or `unlock` to the same
  name's `[0]`; any other move is refused. The prior identity is looked up at the new address and,
  if the state holds nothing there, at the previous one. The PASS line names each move. Spiked
  with Terraform 1.9.8 on an offline `terraform_data` module (two resources applied, then given
  `count` and `moved` blocks, `terraform show -json` of the plan): the change has `address`
  `...a[0]`, `previous_address` `...a`, `index` 0, actions `["update"]` (or `["delete"]` with
  `action_reason` `delete_because_count_index` when the count is 0), and `prior_state` already
  holds the object at the new address `[0]`. So the old check did accept the intended plan; the
  new one also refuses a foreign move and survives a prior state at the old address. T.6 plants
  exactly that shape on the recorded plan. Source: S12.
- **Old log files are tightened (P2).** Caddy's `mode 0640` applies only to files it creates.
  `deploy/aws/ansible/pilot-front-log.yml`, imported by `pilot.yml` after Caddy's directories,
  finds every file in `/opt/fbx/caddy/log` (the live log and the rolled ones) and makes each
  `65532:65532 0640`; the directory task already makes the directory `65532 0750`. Check 3.11
  plants a `0777` directory and `0666` files of another uid, runs the tasks, reads the modes and
  owners, and runs them again for `changed=0`.

### 3.6 Every Caddy output, every client-set field (Codex round 2)

- **Caddy's other logs (P1).** Besides the access log, Caddy writes its default logger to stderr,
  which the journald driver keeps on the host (3.2). On it, `http.log.error` (a handler error such
  as a 502 from a down upstream) and `http.handlers.reverse_proxy` (an aborted response) carry a
  `request` object with the URI, the host and every header. The global options get `log default`
  with `format filter` that deletes `request`, `uri`, `headers`, `resp_headers`, `host` and
  `user_id` from every entry, at level INFO (Caddy's default; DEBUG, where the proxy logs each
  round trip and TLS handshake details, stays off). Go's own refusals (400 bad escape, 400 HTTP to
  the HTTPS port, 431) are answered before Caddy and log nothing. L.5 now forces, with planted
  values: upstream down (502), upstream reset mid-response, a plain HTTP request to the HTTPS port,
  a TLS handshake for an unknown name, a malformed request line; it greps the access log files and
  the container's stdout and stderr as Docker captured them.
- **The request fields survive an outage (2026-12-01).** On Caddy 2.10.2 `log_append` adds its
  fields only on the way back up the chain; when the upstream resets mid-response `reverse_proxy`
  aborts the handler, so the entry had no `method`, `path` or `remote_ip` (L.5 red in CI run
  46564669041). Caddy 2.11.0 adds early fields: "Early, if true, adds the log field before calling
  the next handler in the chain." (`Early bool`, `modules/caddyhttp/logging/logappend.go` at
  v2.11.0, absent at v2.10.2), written `log_append <key value`
  (https://caddyserver.com/docs/caddyfile/directives/log_append). Spike, `caddy:2.11.9@sha256:4851e54a…`
  (`docker buildx imagetools inspect caddy:2.11.9`), minimal Caddyfile, an upstream that sends
  7 of 4096 bytes: `"size":7,"status":200,"method":"GET","path":"/v1/orders/{id}","remote_ip":"127.0.0.0"`.
  The front image moves to that digest (its one pin, `deploy/front/Dockerfile`); method, path,
  address, user agent and TLS version are early, the two upstream timings stay late.
- **Errors raised before any handler (2026-12-01).** Caddy 2.11 answers a method over 32 bytes
  with an error before the handler chain, so no early field is set (400 and 405 are the only
  such statuses in `serveHTTP` at v2.11.9). A separate `handle_errors 400 405` block runs before
  #246's `handle_errors`, which stays identical to the local front's (`check/caddy_errors.py`), and
  #246's block still answers after it (spiked: the long method is still answered 502). There the same maps run and the fields are appended only when
  `{http.error.trace}` is empty, which holds only for errors raised before a handler (a handler's
  error carries its trace, so no field is added twice). Spike line:
  `"size":24,"status":502,"path":"/v1/orders/{id}"`.
- **Upstream failure in the access log, not the error log (2026-12-01, #246).** #246's
  `handle_errors` answers a failed dial with its typed `upstream_lost` 502 and Caddy then logs the
  handled error at DEBUG, so the error log no longer shows it at INFO. The operator's signal is the
  access log: L.5 no longer expects a 502 entry on stderr. It proves instead that the access entry of
  a request whose upstream is down has `status` 502, its route template and
  `upstream_latency_ms` null, and that an answer the exchange gave itself (a 503) has `status` 503
  and a numeric `upstream_latency_ms` (Caddy's `{rp.upstream.latency_ms}`, set only when the
  upstream answered). Spike lines: `"status":502,"path":"/v1/orders/{id}",...,"upstream_latency_ms":null`
  and `"status":503,"path":"/v1/orders/{id}",...,"upstream_latency_ms":0.711055`.
- **Method (P1).** Logged only when it is one of `GET HEAD POST PUT PATCH DELETE OPTIONS` (a
  `map`), else `other`.
- **User agent (P1): reduced, not dropped.** The point was to learn the testers' devices, so two
  fields from fixed patterns replace the header: `ua_browser` (`edge` for `Edg/`, `firefox` for
  `Firefox/` or `FxiOS/`, `chrome` for `Chrome/` or `CriOS/`, `safari` for `Safari/`, `curl` for a
  leading `curl/`, else `other`) and `ua_device` (`tablet` for `iPad` or `Tablet`, `mobile` for
  `Mobile`, `iPhone` or `Android`, `desktop` for `Windows NT`, `Macintosh`, `X11` or `CrOS`, else
  `other`). The header itself is never logged.
- **Client address (P1): truncated.** The purpose is spotting abuse and probing, for which a /24
  (IPv4) or /48 (IPv6) network is enough; a full address points at one tester's line.
  `remote_ip` passes Caddy's `ip_mask` filter (`ipv4 24`, `ipv6 48`). Retention (30 days) and
  access (root and uid 65532) are owner decision 1.
- **Probes.** Planted values in the User-Agent (one shaped like a mail address), in an extension
  method, the Host header (HTTP/1.1) and the HTTP/2 `:authority`, X-Forwarded-For, and the HTTP/2
  `:path`; none may reach any output.
- **L.5 waits for its entries (P2).** Each probe is pinned as logged by Caddy or refused before any
  handler; after the probes a sentinel request goes, and L.5 waits until the log holds exactly the
  normal entries, one per logged probe and the sentinel, then checks for planted values.
- **Routes the check cannot see (P2).** L.6 also reads every `.route`, `.route_service`,
  `.route_layer`, `.nest`, `.nest_service`, `.merge`, `.fallback` and `.fallback_service` call in
  `crates/fbx-api/src` outside `#[cfg(test)]` items. Each must sit in the assembly it reads (the
  two `router()` functions, `main.rs` `serve()`'s one merge of the proxy's router, and the internal
  listeners' `impl Routes`, which never serve the public listener); any other one fails with its
  file and line. No test-only seam prints axum's route table in this repo and axum 0.8 has no
  public route listing, so the source walk fails closed instead. Wrong builds: a `.nest` in
  `router()` and a `.merge` in another file each turn L.6 red.
- **W10 rerun (P2).** W10 runs `tf.sh plan -detailed-exitcode`: exit 0 (no changes, the alarms
  already applied) skips the apply; exit 2 applies; anything else fails. Both paths then read the
  three alarms back. S5.11m runs W10 with a pending change and again with none.

### 3.5 Small items

- **F9.** `servers { protocols h1 h2 }` in the global block. Nothing is opened.
- **F10.** `selfservice.methods.code.config.lifespan: 45m` in `kratos.pilot.yml.j2`. Kratos's
  default for the code is 1h (S10), independent of the flow's `lifespan: 45m`, which explains the
  60 minutes measured.
- **The `two_step_registration` warning.** The pinned Kratos (v26.2.0) logs, on the pilot file in
  check 2.6's run, `{"hook":"two_step_registration","for":"","msg":"A configuration for a
  non-existing hook was found and will be ignored."}` twice. Neither `kratos.pilot.yml.j2` nor
  `deploy/kratos/kratos.yml` names that hook (`grep -c two_step` gives 0 for both), so Kratos adds
  the name itself for its default two-step registration and then finds no hook for it. No line of
  ours causes it, so no one-line fix exists; it is harmless and left as is. (`The config has no
  version` is a separate warning; `version: v26.2.0` silences it, spiked, but it is out of scope.)

## 4. Checks (each fails without its code)

| Id | Check | File |
|---|---|---|
| L.1 | `front_log_keeps_the_fixed_fields_and_no_secret`: real Caddy binary and rendered config, a stub upstream, requests with a planted cookie, bearer token, query secret, CSRF header and an address in the path; every entry has exactly the key set of 3.1, no planted value appears anywhere in the file, each path is its route template (`{id}` for an id) or `other`, proxied entries carry upstream timings | `check/pilot_access_log.py` |
| L.2 | `front_log_file_is_0640_and_rolls_within_its_bound`: the file's mode, and the adapted writer's `roll_size_mb 20`, `roll_keep 30`, `roll_keep_days 30` | same |
| L.3 | `front_does_not_advertise_http3`: no `alt-svc` on HTTPS answers | same |
| L.4 | `the_host_keeps_the_front_log_outside_the_container`: the merged stack mounts `/opt/fbx/caddy/log` at `/var/log/fbx-front` read-write; the play makes it `65532 0750` | same |
| 1.8 | `pilot_every_service_logs_to_the_host_journal`: every service the merged pilot stack runs (both phases) has the `journald` driver and the name tag | `check/pilot_compose.py` |
| 1.9 | `pilot_journal_is_persistent_and_bounded`: the drop-in's exact settings, shipped by `pilot-common.yml` with a journald restart handler in `pilot.yml` and `verifier.yml` | same |
| 3.10 | `journal_is_bounded_and_keeps_a_container_log_after_a_recreate`: on a Debian 13 systemd stand-in the play's journald tasks restart journald, which reports a persistent journal with `max 1.0G`; a container run twice under one name with the stack's logging flags, removed each time, leaves both lines in `journalctl CONTAINER_NAME=` | `check/pilot_play.py` |
| 2.6 | `pilot_kratos_code_lives_as_long_as_the_flow`: real Kratos on SQLite, a registration; the stored code's `expires_at - issued_at` equals the flow's 45 minutes | `check/pilot_front.py` |
| tf | `exchange_down_alarm_pages`, `exchange_status_checks_page`, `certification_has_no_replication_alarm`, existing replication runs on `[0]` | `deploy/aws/terraform/pilot/tests/records.tftest.hcl` |
| graph | the health check takes the Elastic IP, the down alarm the check, both status alarms the instance, all three the alerts topic's policy | `check/pilot_deploy.sh` |
| T.6 | the certification plan check lets exactly the three custody alarms be deleted in an apply plan; any other delete, a replacement, or a foreign alarm at that address is still refused | `check/pilot_cert_plan_selftest.py` |
| tf | `custody_alarms_wait_for_the_custody_service` and the existing alarm runs with `custody_service = true` | `deploy/pilot-cert/terraform/tests/cert.tftest.hcl` |

| L.5 | `front_log_records_only_route_templates_whatever_the_path`: through the real Caddy and config, 14 probes with planted values (unknown path, unknown static file, recovery path, flow id in the path, address segment, 96-character token, double-encoded `%2540`, `..`, trailing dot, a 6000-byte path, plain HTTP, an admin path (404), a bad escape (400), a head over 1 MB (431)); no planted value in the access log or the front's own output; every entry's path is a template or `other`; the answers include 400, 404 and 431 | `check/pilot_access_log.py` |
| L.6 | `every_served_route_is_a_log_template_and_nothing_else_is`: the routes read from `http.rs` `router()`, the proxy's `router()`, `route()` and `FLOWS`, and the site's files equal the map's templates; each template's regexp is the one its text allows; the map ends in `default other`; a literal in `route()` the check does not understand fails it | same |
| C.1 | `custody_alarms_need_an_explicit_custody_service`: the real Terraform on an offline copy of the module refuses a plan that does not set `custody_service` | `check/pilot_cert.sh` |
| S5.11m | `w10_ends_only_with_the_three_custody_alarms_applied`: W10 with `custody_service = false` refuses before the play; with an alarm missing after the apply it fails; it runs the play, then `tf.sh plan` and `apply` | `check/pilot_cert_rollout_selftest.py` |
| T.6 | (more cases) the three custody alarms moved to `[0]` and deleted, the health alarm moved and updated, moved with its prior at the old address: accepted, the moves named; a move from the disk alarm's address, and a moved alarm the state holds at neither address: refused | `check/pilot_cert_plan_selftest.py` |
| 3.11 | `an_upgrade_leaves_every_front_log_file_65532_and_0640` | `check/pilot_play.py` |

Wrong builds kept as proof: a cookie logged (`request delete` removed), a service without a log
bound, an alarm left with no data source (replication alarms without the phase count).

## 5. The five alarms in ALARM

`aws cloudwatch describe-alarms --state-value ALARM` (2026-11-29) and the Terraform:

| Alarm | Stack | Why no data | Fate |
|---|---|---|---|
| `fbx-pilot-replication-failure` | `deploy/aws/terraform/pilot` | S3 publishes replication metrics only for objects that replicate; in certification the exchange writes the test bucket, so the primary bucket is idle; `treat_missing_data = breaching` | made only when `phase = "production"` (`count`), where every seal replicates |
| `fbx-pilot-replication-latency` | same | same | same |
| `fbx-pilot-cert-health` | `deploy/pilot-cert/terraform` | the log group `fbx-pilot-cert-custody-service` has no stream at all (`aws logs describe-log-streams`): the custody service and its health and passphrase timers (`deploy/pilot-cert/ansible/custody.yml`) are not deployed yet; only the node play ran | made only when `custody_service = true`, set by the custody rollout with the service |
| `fbx-pilot-cert-cert-expiry` | same | same | same |
| `fbx-pilot-cert-unlock` | same | same | same |

`moved` blocks keep the production and custody alarms' history when the count is on. The
certification apply goes through `deploy/pilot-cert/tf.sh`, whose plan check refuses every delete;
it now lets these three alarms (and nothing else) be deleted, still only when the prior object is
the module's own.

## 6. Cost a month (us-east-1)

| Item | US$ | Source |
|---|---|---|
| Route 53 health check, AWS endpoint | 0.00 (first 50 free) | `aws pricing get-products --service-code AmazonRoute53`: `Health-Check-AWS` 0.00 for 0-50 |
| its HTTPS option | 1.00 | same: `Health-Check-Option-AWS` 1.00 |
| 3 new alarms | 0.30 | S7: 0.10 per standard alarm metric |
| 5 alarms removed in certification | -0.50 | S7 |
| Caddy log, journald | 0.00 (host disk, at most about 1.6 GB) | |
| **Total built** | **0.80 net, 1.30 gross**, inside the approved about US$2.30 | |
| proposed identity check (3.3, not built): its HTTPS option | 1.00 | same as the HTTPS row |
| its alarm | 0.10 | S7 |
| **Total with the proposal** | **1.90 net, 2.40 gross**: gross is US$0.10 over the approved about US$2.30 | |

If the owner wants gross inside US$2.30, the exchange check can move to `/auth/health/ready` once
it exists (that path goes through Caddy and the exchange process too) and the `/v1/markets` check
goes: then US$1.30 gross.

No string matching (another US$1.00) and no 10 s interval (another US$1.00).

## 7. Owner decisions

1. Keep the access log 30 days? It holds client IP addresses and user agents (personal data).
   Recommended: yes, 30 days.
2. Add a reboot action to the instance check alarm (plan 1zg line 428)? Recommended: not until drill
   T0-D6 has run.

3. Build the identity readiness path and its check (3.3, US$1.10 a month more)? Recommended: yes,
   as a next small change, and keep the `/v1/markets` check (US$2.40 gross).
4. Schedule the live smoke with a page on failure? Recommended: yes, hourly from a DL380 runner, in
   its own plan.

## 8. Sources

- S1 Caddy `log` directive: https://caddyserver.com/docs/caddyfile/directives/log (file writer
  defaults `roll_size 100MiB`, `roll_keep 10`, `roll_keep_for 2160h`; sensitive headers logged as
  `REDACTED` unless `log_credentials`).
- S2 Caddy `log_append`: https://caddyserver.com/docs/caddyfile/directives/log_append (examples
  `{rp.upstream.duration_ms}`, `{rp.upstream.latency_ms}`).
- S3 Docker journald driver: https://docs.docker.com/engine/logging/drivers/journald/ ("can be
  retrieved using the `journalctl` command ... or the `docker logs` command").
- S4 Docker json-file and local drivers: https://docs.docker.com/engine/logging/drivers/json-file/,
  https://docs.docker.com/engine/logging/drivers/local/ (files under the container's directory).
- S5 journald.conf: https://www.freedesktop.org/software/systemd/man/latest/journald.conf.html
- S6 Route 53 health checks: https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/health-checks-creating-values.html
- S7 CloudWatch pricing: https://aws.amazon.com/cloudwatch/pricing/ ("$0.10 per alarm metric")
- S8 EC2 status checks: https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/monitoring-system-instance-status-check.html
- S9 Caddy global `servers` `protocols`: https://caddyserver.com/docs/caddyfile/options#protocols
- S11 Caddy `map`: https://caddyserver.com/docs/caddyfile/directives/map
- S12 Terraform JSON plan format (`previous_address`, `action_reason`, `prior_state`):
  https://developer.hashicorp.com/terraform/internals/json-format
- S10 Kratos address verification, code `lifespan` "default 1h":
  https://www.ory.sh/docs/kratos/self-service/flows/verify-email-account-activation

## 9. Rollout (overseer)

`~/claude/fbx-next/design-review-2026-11-18/ops-vis-rollout.md`: the play (Caddyfile, compose,
journald, Kratos), then `terraform plan` of both stacks, then apply, then the on-host log check.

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
- `path` is the path with no query string. Routes with an identifier in the path
  (`crates/fbx-api/src/http.rs` `router()`: `/v1/orders/{id}`, `/v1/withdrawals/{id}`,
  `/v1/keys/{id}`, `/v1/keys/{id}/confirm`, `/v1/keys/{id}/addresses`) are logged with the literal
  `{id}`; `/v1/orders/open` stays. Any path segment holding `@` is logged as `REDACTED`, so a mail
  address typed or probed into a path is never kept. No `/auth` route carries an identifier in its
  path (`crates/fbx-api/src/auth.rs` `route()`); Kratos flow ids are in the query, which is gone.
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
- `aws_cloudwatch_metric_alarm.exchange_system_check` and `.exchange_instance_check`:
  `AWS/EC2` `StatusCheckFailed_System` / `_Instance` maximum at or above 1 over two 1-minute
  periods, missing data breaching, to `fbx-pilot-alerts`. They notify only; EC2's simplified
  automatic recovery stays on (plan 1zg E23). A reboot action is owner decision 2.

### 3.4 Small items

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
| L.1 | `front_log_keeps_the_fixed_fields_and_no_secret`: real Caddy binary and rendered config, a stub upstream, requests with a planted cookie, bearer token, query secret, CSRF header and an address in the path; every entry has exactly the key set of 3.1, no planted value appears anywhere in the file, ids and addresses are masked, proxied entries carry upstream timings | `check/pilot_access_log.py` |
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
| **Total** | **0.80 net, 1.30 gross**, inside the approved about US$2.30 | |

No string matching (another US$1.00) and no 10 s interval (another US$1.00).

## 7. Owner decisions

1. Keep the access log 30 days? It holds client IP addresses and user agents (personal data).
   Recommended: yes, 30 days.
2. Add a reboot action to the instance check alarm (plan 1zg line 428)? Recommended: not until drill
   T0-D6 has run.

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
- S10 Kratos address verification, code `lifespan` "default 1h":
  https://www.ory.sh/docs/kratos/self-service/flows/verify-email-account-activation

## 9. Rollout (overseer)

`~/claude/fbx-next/design-review-2026-11-18/ops-vis-rollout.md`: the play (Caddyfile, compose,
journald, Kratos), then `terraform plan` of both stacks, then apply, then the on-host log check.

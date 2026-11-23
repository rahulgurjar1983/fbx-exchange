# Spec 1x: the pilot host stack for a testnet-first pilot

Status: plan, draft 1, 2026-11-23. Gap map item 5 (spec 1p slice 9d plus the host parts of spec 1l).
It changes no market rule, no record kind and no API route. Every line cited was read at `8a996579`
(main). Every AWS answer below came from a read-only call on 2026-11-23, between 08:20Z and 08:50Z.

## Why

Invited humans must be able to use the pilot host: register by invite, verify their email, enrol
TOTP, sign in and place an order. Today the pilot host runs nothing. The four ECR repositories hold
0 images, the compose files have no Kratos, and SES has no identity. This plan builds the host stack
on a **test journal**, so no real money is at stake.

## 1. What was measured (spikes)

| # | Question | Command | Answer |
|---|---|---|---|
| 1 | Which account holds `fbatchex.com`? | `aws --profile default route53 list-hosted-zones --query 'HostedZones[].[Name,Id]'`; the same with `--profile fbx-pilot` | The default account 361248982964 holds `fbatchex.com.` (`Z10157617EFPV9KWVD16`). The pilot account 688090942172 holds no zone |
| 2 | What does that zone hold? | `aws --profile default route53 list-resource-record-sets --hosted-zone-id Z10157617EFPV9KWVD16 --query 'ResourceRecordSets[].[Name,Type]'` | A records only (apex, `cert`, `dev`, `dev-aws`, `dev-hz`, `dashboard.dev`, `paper`, `uat`, `www`), plus NS and SOA. **No TXT, no MX:** no SPF or DMARC to collide with, and no `pilot` name yet |
| 3 | The pilot host today | `aws --profile fbx-pilot ec2 describe-instances --region us-east-1` | `fbx-pilot-exchange` `i-0b91afa53bb1e7aa7`, `t3.small`, running, public address, AMI `debian-13-amd64-20261111-2659`, default VPC `172.31.0.0/16`, IMDSv2 required. `fbx-pilot-custody` is the node (private, Ubuntu, Session Manager online) |
| 4 | Its security group | `aws --profile fbx-pilot ec2 describe-security-groups --region us-east-1 --filters Name=group-name,Values=fbx-pilot-exchange` | `sg-0907e29bfc5fb2cbf`: 80 and 443 from anywhere, 22 from one operator `/32` |
| 5 | Session Manager on the pilot host | `aws --profile fbx-pilot ssm describe-instance-information --region us-east-1` | Only the custody instance is listed. The pilot host (Debian) is reached by SSH, as `deploy/aws/pilot-play.sh` already does |
| 6 | ECR | `aws --profile fbx-pilot ecr describe-repositories --region us-east-1`, then `list-images` per repository | `fbx-exchange`, `fbx-front`, `fbx-minio`, `fbx-chrony`, all `IMMUTABLE`, **0 images each** |
| 7 | SES | `aws --profile fbx-pilot sesv2 get-account --region us-east-1`; `sesv2 list-email-identities` | `ProductionAccessEnabled` false (sandbox), sending enabled, 200 a day, `HEALTHY`; 0 identities |
| 8 | Budgets | `aws --profile fbx-pilot budgets describe-budgets --account-id 688090942172` | `fbx-pilot-monthly` US$150, actual US$72.28 so far in November; `fbx-pilot-records-monthly` US$60, actual US$0.00 |
| 9 | The unit's compose files today | In a scratch copy with dummy secrets: `docker compose -p fbx -f compose.yaml -f compose.cert.yaml -f compose.pilot.yaml config --format json` (Docker Compose v5.8.0) | exit 0. Services: postgres, databases, install, net, exchange, front. **No Kratos.** The exchange has no `FBX_BACKUP_POSITION` (the pilot's `environment: !override` drops the cert file's `primary`, and `pilot-exchange.env` from `deploy/make-secrets.sh` has none), so it defaults to `verifier` (`crates/fbx-api/src/main.rs:1099-1104`) |
| 10 | Adding the identity and invite files | the same with `compose.identity.yaml` and `compose.invites.yaml` after `compose.yaml` and before the cert and pilot files | exit 0, Kratos, its migration and Mailpit appear, but **the result is broken**: the pilot's `!override` drops `FBX_KRATOS_PUBLIC_URL`, `FBX_KRATOS_ADMIN_URL`, `FBX_CSRF_KEY_FILE`, `FBX_PAGE_ORIGIN` and `FBX_REGISTRATION_INVITES` and the `kratos` dependency; `net` joins only `default` and `clock`, so the exchange cannot reach `kratos-admin`; Kratos runs `--dev` with Mailpit, whose port 8025 is published on the host's loopback |
| 11 | The other order | the identity files after the pilot file | exit 1: `service exchange declares mutually exclusive network_mode and networks` |
| 12 | Can Kratos show codes without mail? | Kratos v26.2.0 (the pinned digest `sha256:2a13bb8d…6643`) with `DSN=memory`, the repo's `kratos.yml` and an SMTP host that does not exist; one API registration; then `GET /admin/courier/messages` | With `--dev`: the queued `verification_code_valid` message's `body` holds the 6-digit code. **Without `--dev`: the body holds no 6-digit code.** Spec 1l forbids `--dev` on the host |
| 13 | Which journal does the binary launch? | `git grep -n "Writer::start" crates/fbx-api/src/main.rs` | Only `Writer::start_stamped` (`main.rs:1259`), which launches with `custody: None` (`crates/fbx-server/src/writer.rs:217-236`). **No setting in the binary launches a format-2 journal with rails**, so a `BTC/bitcoin-testnet4` rail cannot be launched by this stack |
| 14 | The faucet | `crates/fbx-api/src/main.rs:19` and `:459` | "Only production lacks the faucet": `faucet: !production`. A test journal with faucet USDT needs `FBX_ENVIRONMENT=certification`, but `compose.pilot.yaml` sets `production` for `install` and `exchange` |
| 15 | Can a test journal share the pilot's record bucket? | `deploy/aws/terraform/pilot/main.tf:348-361`; `crates/fbx-api/src/main.rs:601-612` | No. The primary bucket locks every object in `COMPLIANCE` mode for 2,557 days, and `check-records` fails on "several launch segments". A test journal's launch there could never be deleted and would break every later records check of the mainnet journal |

Spike 12 also settles the brief's question on codes without mail. The only no-mail ways are `--dev`
(forbidden by spec 1l), turning on `log.leak_sensitive_values` (codes would then reach logs, which
spec 1l forbids: "Never put a verification code in an alert or log"), or making the testers'
identities by hand through the admin API with a verified address. The last way skips the invite and
verification flows that the smoke check must prove. **So the plan uses SES in the sandbox.**

## 2. Build or buy

Searched 2026-11-23.

| Need | Existing tool or standard | Choice |
|---|---|---|
| Mail for codes | Kratos courier over SMTP. Ory's SES example uses `smtp://<user>:<password>@email-smtp.<region>.amazonaws.com:587/` (STARTTLS), with the user and password URL-encoded ([Ory: email delivery](https://www.ory.com/docs/kratos/emails-sms/sending-emails-smtp)). SES accepts STARTTLS on 25, 587 or 2587 ([SES: SMTP endpoint](https://docs.aws.amazon.com/ses/latest/DeveloperGuide/smtp-connect.html)) | **Kratos courier to SES SMTP on 587**, as spec 1l already chose. Postmark stays the fallback (1l) |
| SES credentials | SES SMTP credentials come from an IAM user's access key; the default policy allows `ses:SendRawEmail`; credentials from temporary keys do not work ([SES: SMTP credentials](https://docs.aws.amazon.com/ses/latest/DeveloperGuide/smtp-credentials.html)) | **An IAM user made by Terraform with no access key.** The operator makes the key by CLI and derives the SMTP password with AWS's own documented algorithm, so neither enters Terraform state (1l section 2) |
| Sandbox | Sandbox: 200 messages a day, 1 a second, only verified addresses and domains as recipients ([SES quotas](https://docs.aws.amazon.com/ses/latest/DeveloperGuide/quotas.html), [production access](https://docs.aws.amazon.com/console/ses/sandbox)) | **Stay in the sandbox** for two testers. Each tester's address is a verified identity; a verified domain is also a valid recipient, which the smoke mailbox uses |
| A mailbox the smoke check can read | Gmail by IMAP; a mail-testing service; SES email receiving to S3 with SPF, DKIM and DMARC verdicts in each receipt | **SES receiving to S3** for one address in the pilot zone: no new vendor, and it gives 1l's SPF, DKIM and DMARC checks for free. To spike before slice 5 builds (section 6) |
| TLS | Caddy's automatic HTTPS (already used on cert.fbatchex.com and in `Caddyfile.pilot.j2`) | **Reuse Caddy** |
| Invite list | 1l's proxy check (`FBX_REGISTRATION_INVITES`, merged in #127) | **Reuse it**, with `deploy/compose.invites.yaml` |
| Browser smoke | `check/page_e2e/browser.py`, which drives the page in a browser container | **Reuse it** against the real origin, with the SES code read from S3 instead of Mailpit |
| DNS | Route 53 | **A delegated zone `pilot.fbatchex.com` in the pilot account**, so every pilot record lives in 688090942172 (1p section 4: "All pilot resources live apart"). One NS record in the default account delegates it |

Hand-rolled: the compose-config assertions (no tool checks a merged Compose model against a rule
list), and the TOTP step in the smoke (RFC 6238 with Python's `hmac`, 15 lines, to avoid a new
dependency; `pyotp` is the alternative if review prefers it).

## 3. The design

**The journal.** A test journal: `FBX_ENVIRONMENT=certification` (faucet on, retention may be 1 day),
`FBX_BACKUP_POSITION=primary` (allowed because the journal is not mainnet, `main.rs:1239`), no
verifier. Records go to a **new test bucket** `fbx-pilot-test-records-688090942172-us-east-1-an`,
made by Terraform with Object Lock `COMPLIANCE` 1 day (what `install` demands, `main.rs:828-845`),
no replication, and a lifecycle rule that removes expired versions. The writer role may write it.
Because of spike 13, the binary launches a **format-1** journal: the smoke check trades with faucet
funds, and deposits wait for the rail-bearing launch (gap map items 3, 6 and 9). The mainnet start
later uses a fresh PostgreSQL journal database and the locked primary bucket.

**The compose files.** A new overlay `deploy/aws/compose.pilot-identity.yaml`, last in the unit's
list. The unit becomes, in this order and no other (spike 11):
`compose.yaml`, `compose.identity.yaml`, `compose.invites.yaml`, `aws/compose.cert.yaml`,
`aws/compose.pilot.yaml`, `aws/compose.pilot-identity.yaml`. The overlay:
- puts back on the exchange what the pilot's `!override` drops: the Kratos URLs, `FBX_CSRF_KEY_FILE`,
  `FBX_PAGE_ORIGIN=https://<origin>`, `FBX_REGISTRATION_INVITES`, `FBX_BACKUP_POSITION=primary`, and
  the `kratos` dependency;
- turns `FBX_ENVIRONMENT` and `FBX_BUCKET` into host settings (`${FBX_ENVIRONMENT}`,
  `${FBX_RECORDS_BUCKET}`), so a later mainnet start changes `host.env`, not the files;
- puts `net` on `identity-admin`, since the exchange shares its namespace (1l section 1);
- runs Kratos without `--dev`, with `/etc/kratos/kratos.yml` rendered for the origin, its SMTP URI
  from the host-only file `ses-smtp.env` (`COURIER_SMTP_CONNECTION_URI`), and a new non-internal
  network `mail-out` that only Kratos joins, with no published port;
- removes Mailpit from the host (`profiles: ["local-mail"]`) and drops Kratos's dependency on it.

**Kratos's configuration.** `deploy/aws/kratos.pilot.yml.j2`, a copy of `deploy/kratos/kratos.yml`
with every `http://127.0.0.1:8080` replaced by `https://{{ pilot_domain }}`, the sender
`no-reply@{{ pilot_domain }}`, and no SMTP URI in the file. Templates and the schema are copied
from `deploy/kratos/` unchanged.

**Caddy.** `Caddyfile.pilot.j2` today sends every path to the exchange, so the page's files in
`/srv/site` are never served. It becomes the cert file's shape: HSTS, `/v1/*` and `/auth*` to
`127.0.0.1:8080`, and everything else from `/srv/site` with the headers of
`deploy/front/Caddyfile`.

**Invites and the mail secret.** Both stay outside the repository, in the build machine's config
directory: `~/.config/fbx/pilot-invites` (one address a line, 1l's rules) and
`~/.config/fbx/pilot-ses-smtp.env` (mode 0600). `pilot-play.sh` refuses to run when either is
missing, empty or wider than 0600. Ansible copies them with `no_log: true` to
`/opt/fbx/state/invites/invites` (written to `invites.new`, then renamed, 1l) and
`/opt/fbx/state/secrets/ses-smtp.env` (owner `fbx`, 0600).

**DNS and mail.** In the pilot account Terraform makes the zone `pilot.fbatchex.com`, its A record to
the existing Elastic IP, the SES domain identity with Easy DKIM (three CNAMEs), a custom MAIL FROM
domain `mail.pilot.fbatchex.com` (its MX to SES's feedback endpoint and its SPF
`v=spf1 include:amazonses.com -all`, so SPF aligns with the From domain as 1l asks), DMARC
`p=reject` with aggregate reports to `dmarc@pilot.fbatchex.com` (no personal address in public
DNS), one MX for SES receiving, a receipt rule that stores mail to `smoke@` and `dmarc@` in a
private bucket (smoke mail for 1 day), an SNS topic for bounces and complaints that feeds the existing alerts topic, the
IAM user `fbx-pilot-ses-smtp` with `ses:SendRawEmail` only on that identity and
`ses:FromAddress = no-reply@pilot.fbatchex.com`, and the two testers' addresses as email identities
from a tfvars list outside the repository. The default account gets one NS record,
`pilot.fbatchex.com`, which points at the new zone's name servers.

## 4. Slices

Each slice is two commits: the failing checks first, then the code. Each check is named for its
outcome and is red without its slice's code. CI runs them through `check/pilot_deploy.sh`, which
already runs offline in CI (`.github/workflows`, step `check/pilot_deploy.sh`).

**Slice 1: the compose files** (`compose.pilot-identity.yaml`, `fbx-pilot.service`).

| # | Check | Red today because |
|---|---|---|
| 1.1 | `pilot_stack_runs_kratos_without_dev_or_mailpit` | spike 10: `--dev`, Mailpit present |
| 1.2 | `pilot_exchange_keeps_identity_invite_and_primary_settings` | spike 10: five settings and `primary` dropped |
| 1.3 | `pilot_net_joins_identity_admin_and_no_kratos_port_is_published` | spike 10: `net` on `default`, `clock` only |
| 1.4 | `pilot_kratos_alone_reaches_mail_out` | no `mail-out` network |
| 1.5 | `pilot_unit_names_the_six_files_in_the_order_that_merges` | the unit names three files |
| 1.6 | `pilot_environment_and_records_bucket_come_from_host_env` | `production` and the primary bucket are fixed in the file |

Each runs `docker compose config --format json` on dummy secrets and asserts on the merged model.

**Slice 2: Kratos and Caddy files** (`kratos.pilot.yml.j2`, `Caddyfile.pilot.j2`).

| # | Check | Red today because |
|---|---|---|
| 2.1 | `pilot_kratos_config_names_only_the_https_origin` | no pilot Kratos file |
| 2.2 | `pilot_kratos_config_holds_no_smtp_secret` | no pilot Kratos file |
| 2.3 | `pilot_kratos_starts_without_dev_on_the_rendered_config` (real Kratos v26.2.0, `DSN=memory`) | no pilot Kratos file |
| 2.4 | `pilot_caddy_serves_the_page_and_proxies_v1_and_auth` (`caddy adapt` in the front image, then route assertions) | spike: today's file proxies every path |
| 2.5 | `pilot_caddy_sends_hsts_and_the_page_headers` | the pilot file has no headers |

**Slice 3: the play** (`pilot.yml`, `pilot-play.sh`).

| # | Check | Red today because |
|---|---|---|
| 3.1 | `pilot_play_refuses_without_the_invite_file` | no such check |
| 3.2 | `pilot_play_refuses_a_mail_secret_wider_than_0600` | no such check |
| 3.3 | `pilot_play_copies_kratos_identity_and_invite_files` (`ansible-playbook --syntax-check`, then a file list from the playbook) | the play copies three compose files |
| 3.4 | `pilot_play_writes_invites_by_rename_and_hides_secrets` (`no_log` on each secret task) | no such tasks |
| 3.5 | `pilot_host_env_names_certification_primary_and_the_test_bucket` | `host.env` names `production` |

**Slice 4: Terraform** (`deploy/aws/terraform/pilot`), `terraform test` on mock providers, as
`tests/records.tftest.hcl` does.

| # | Check | Red today because |
|---|---|---|
| 4.1 | `test_bucket_locks_one_day_and_does_not_replicate` | no test bucket |
| 4.2 | `writer_may_write_the_test_bucket` | the writer policy names the record buckets only |
| 4.3 | `pilot_zone_holds_the_host_dkim_spf_dmarc_and_mx` | no zone |
| 4.4 | `ses_user_sends_only_from_no_reply_and_has_no_key` | no SES user |
| 4.5 | `ses_bounces_and_complaints_reach_the_alerts_topic` | no SES topic |
| 4.6 | `smoke_mail_is_kept_one_day_in_a_private_bucket` | no receipt rule |

**Slice 5: the smoke check from outside** (`check/pilot_smoke.py`, run from the build machine).

| # | Check | Red today because |
|---|---|---|
| 5.1 | `stranger_is_refused_registration` (403 `invite`) | the host serves nothing |
| 5.2 | `invited_address_registers_and_verifies_with_the_ses_code` (code read from the S3 receipt) | no SES, no Kratos |
| 5.3 | `mail_passes_spf_dkim_and_dmarc` (the receipt's verdicts) | no SES identity |
| 5.4 | `user_enrols_totp_and_signs_in_with_password_and_totp` | no Kratos |
| 5.5 | `user_takes_faucet_funds_and_places_an_order_that_is_listed` | no exchange |
| 5.6 | `kratos_admin_and_ports_are_unreachable_from_outside` (4433, 4434, 8025, 8080 refused; `/auth/admin/` 404) | the host serves nothing |

The smoke reuses `check/page_e2e/browser.py` for the page steps. It prints no password, code,
TOTP seed or cookie. It fails hard when any tool or setting is missing.

**Slice 6: apply and run** (owner-approved writes; the main session runs them, section 5).

## 5. AWS writes, cost and rollback

Rates: `aws pricing get-products --region us-east-1` on 2026-11-23 (`BoxUsage:t3.small`
US$0.0208/h; `HostedZone` US$0.50; `USE1-Recipients` US$0.0001 a message; S3
`TimedStorage-ByteHrs` US$0.023/GB-month; ECR `TimedStorage-ByteHrs` US$0.10/GB-month).

| # | Write | Account | Monthly cost added | Rollback |
|---|---|---|---|---|
| W1 | `push-images.sh <commit> pilot`: four images | pilot | about US$0.03 a commit (0.27 GB, 1n section 5) | tags are immutable; `aws ecr batch-delete-image` for that tag |
| W2 | `pilot-tf.sh plan` then `apply`: test bucket, writer grant | pilot | under US$0.01 (1-day retention) | remove from code and apply; the bucket empties after 1 day, then Terraform deletes it |
| W3 | same apply: zone, A record, SES identity, DKIM, SPF, DMARC, MX | pilot | US$0.50 (zone); queries under US$0.01 | remove from code and apply; SES identity and zone are deleted |
| W4 | same apply: SES user, policy, SNS topic, receipt rule, smoke bucket, tester identities | pilot | under US$0.01 at under 100 messages; inbound price to spike (section 6) | remove from code and apply |
| W5 | NS record `pilot.fbatchex.com` | default 361248982964 | US$0.00 (records in an existing zone) | `aws route53 change-resource-record-sets` with `DELETE` of the same record |
| W6 | `aws iam create-access-key --user-name fbx-pilot-ses-smtp`, password derived on the build machine | pilot | US$0.00 | `aws iam delete-access-key`; Kratos then queues mail until a new key |
| W7 | SES verification mail to each tester (a side effect of W4) | pilot | US$0.00 | `aws sesv2 delete-email-identity` |
| W8 | `pilot-play.sh <commit>` with `FBX_PILOT_DOMAIN=pilot.fbatchex.com` | pilot host | US$0.00 (the host already runs) | `systemctl stop fbx-pilot` on the host; the test journal can be dropped |
| W9 | Caddy asks Let's Encrypt for a certificate | outside AWS | US$0.00 | none needed |

**Sum added by this stack: about US$0.55 a month.**

**The budget does not fit, and it did not fit before this stack.** The node is about US$136.88 a
month (1p section 18) and the records with `verifier_host` false about US$28.46 (1n section 5,
which already counts this `t3.small`, its disk and its address). That is about **US$165.34, over
the US$150 budget by about US$15.34**, before the US$0.55 here. The measured actual spend so far
in November is US$72.28 (spike 8), with the node running since about 2026-11-16. The owner must
raise the budget or cut something; this plan does not choose.

## 6. To spike before the slice builds

1. Kratos v26.2.0 sends through SES SMTP with STARTTLS on 587 and fails hard on a bad password
   (before slice 2's code; needs W3, W4 and W6).
2. SES receiving in `us-east-1`: the receipt rule writes to S3 and the JSON holds `spfVerdict`,
   `dkimVerdict` and `dmarcVerdict`; its price from `aws pricing get-products --service-code
   AmazonSES` (before slice 5).
3. Memory on the `t3.small` (2 GiB) with PostgreSQL, Kratos, the exchange and Caddy:
   `free -m` and `docker stats --no-stream` after W8. Above 80% used: the owner picks a bigger type.
4. Whether `browser.py` can read the code from a function instead of Mailpit with no change to its
   page steps (before slice 5).

## 7. Done when

| # | Claim | Command | Outcome |
|---|---|---|---|
| 1 | Slices 1 to 4 hold offline | `check/pilot_deploy.sh` | every line `PASS`, exit 0, in CI |
| 2 | Each slice's checks fail without its code | revert the slice's code commit, run row 1 | the slice's named checks fail |
| 3 | The cloud matches the code | `AWS_PROFILE=fbx-pilot deploy/aws/pilot-tf.sh plan -detailed-exitcode` | exit 0 |
| 4 | The host matches the code | `deploy/aws/pilot-play.sh <commit>` twice | the second run ends `changed=0` |
| 5 | The name and the certificate work | `curl -sS -o /dev/null -w '%{http_code} %{ssl_verify_result}' https://pilot.fbatchex.com/` | `200 0` |
| 6 | The journal is a test journal on the test bucket | `ssh … docker compose -p fbx … exec exchange env` filtered to `FBX_ENVIRONMENT`, `FBX_BACKUP_POSITION`, `FBX_BUCKET` | `certification`, `primary`, the test bucket |
| 7 | An invited human can use it | `python3 -I check/pilot_smoke.py https://pilot.fbatchex.com` | six `PASS` lines (slice 5), exit 0 |
| 8 | The primary record bucket is untouched | `aws --profile fbx-pilot s3api list-object-versions --bucket fbx-pilot-records-primary-688090942172-us-east-1-an --query 'length(Versions)'` | `null` (0 versions), as before |
| 9 | No secret leaked | `grep` of the play log, `docker logs` and `terraform show -json` for the SMTP password's first 8 characters | no match |

## 8. Out of scope here

The `BTC/bitcoin-testnet4` rail and deposits (spike 13: needs a launch path with custody terms, gap
map items 3, 6 and 9); the deposit and withdrawal screens (1l section 3); the daily Kratos backup and
restore (1l section 1: needed before funding, and a test journal is never funded); SES production
access; the pilot host's move to 1p section 4's VPC, Ubuntu and no inbound SSH; the verifier.

## 9. For the owner

Each question has a recommended default.

1. Pilot origin: `https://pilot.fbatchex.com`? Default: yes.
2. Mail: SES sandbox with both testers' addresses verified, no production-access request now?
   Default: yes (spike 12: no lawful way to show codes without mail).
3. Sender: `no-reply@pilot.fbatchex.com` from a delegated zone in the pilot account, instead of
   1l's `no-reply@fbatchex.com`? Default: yes, so every pilot record stays in 688090942172 and the
   default account gets one NS record (W5).
4. Invite list: a file at `~/.config/fbx/pilot-invites` on the build machine, never in the repo?
   Default: yes. It needs both testers' addresses.
5. The first test journal is format 1 with faucet funds only (spike 13); deposits wait for the
   custody path. Accept? Default: yes.
6. The pilot host runs `FBX_ENVIRONMENT=certification` and a separate test bucket during the test
   phase (spikes 14, 15)? Default: yes.
7. The budget is already about US$15 over (section 5). Raise `fbx-pilot-monthly` to US$170?
   Default: yes; the other choice is to stop the node until custody slices 2 to 4 land.

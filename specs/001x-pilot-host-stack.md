# Spec 1x: the pilot host stack for a testnet-first pilot

Status: plan, draft 6, 2026-11-23, after Codex review rounds 1 (13 findings), 2 (4 partly fixed, 3
new), 3 (3 new) and 4 (1 partly fixed, 2 new), all taken; section 11. Round 4 was the last. Draft 6
records the owner's three rulings and what the build of slices 5 and 7 needed (section 14).
Plan 1zb build 5 (2026-11-28) adds W10, the relaunch with the rail terms, and moves
`FBX_LAUNCH_TERMS` into this plan's base stack (plan 1zb section 16).
Gap map item 5 (spec 1p slice 9d plus the host parts of spec 1l). It changes no market rule, no
record kind and no API route. Every line cited was read at `8a996579` (main). Spike output is saved,
sanitized and timestamped, in `/home/oem/claude/fbx-next/design-review-2026-11-18/plan1x-spikes/`
(called `spikes/` below): no email addresses, no secrets, account ids kept.

## Why

Invited humans must be able to use the pilot host: register by invite, verify their email, enrol
TOTP, sign in and trade. Today the pilot host runs nothing. The four ECR repositories hold 0 images,
the compose files have no Kratos, and SES has no identity. This plan builds the host stack for a
**certification phase** on a test journal, so no real money is at stake. Certification state never
becomes mainnet state (section 4).

## 1. What was measured (spikes)

Kind: **live** is a reading of AWS or a running tool on 2026-11-23; **config** is a line in the
checkout; **inference** is a conclusion drawn from the other two.

| # | Question | Kind | Evidence | Answer |
|---|---|---|---|---|
| 1 | Which account holds `fbatchex.com`? | live | `spikes/01-02-dns.txt` | The default account 361248982964 (`Z10157617EFPV9KWVD16`). The pilot account 688090942172 holds no zone |
| 2 | What does that zone hold? | live | `spikes/01-02-dns.txt` | A records (apex, `cert`, `dev`, `dev-aws`, `dev-hz`, `dashboard.dev`, `paper`, `uat`, `www`), NS and SOA. No TXT, no MX, no `pilot` name |
| 3 | The pilot host | live | `spikes/03-05-hosts.txt` | `fbx-pilot-exchange` `i-0b91afa53bb1e7aa7`, `t3.small`, running, public address, AMI `debian-13-amd64-20261111-2659`, default VPC `172.31.0.0/16`, IMDSv2 required |
| 4 | Its security group | live | `spikes/03-05-hosts.txt` | `sg-0907e29bfc5fb2cbf`: tcp 80, 443 and 22, one CIDR each (22 is the operator's `/32`, `deploy/aws/terraform/pilot/main.tf` rule `exchange_ssh`) |
| 5 | Session Manager on the pilot host | live | `spikes/03-05-hosts.txt` | Only the custody instance is registered. The pilot host is reached by SSH, as `deploy/aws/pilot-play.sh` does |
| 6 | ECR | live | `spikes/06-08-ecr-ses-budget-bucket.txt` | Four repositories, `IMMUTABLE`, 0 images each |
| 7 | SES | live | same file | Sandbox (`ProductionAccessEnabled` False), sending on, 200 a day, 1 a second, `HEALTHY`, 0 identities |
| 8 | Budgets | live | same file | `fbx-pilot-monthly` US$150, actual US$72.28; `fbx-pilot-records-monthly` US$60, actual US$0.00 |
| 9 | The unit's compose files today | live (Compose v5.8.0, dummy secrets) | `spikes/09-11-compose.txt` | Merges (exit 0) with no Kratos; the exchange has no `FBX_BACKUP_POSITION`, so it defaults to `verifier` (config: `crates/fbx-api/src/main.rs:1099-1100`) |
| 10 | Adding the identity and invite files before the cert and pilot files | live | same file | Merges, but the pilot's `environment: !override` (config: `deploy/aws/compose.pilot.yaml:22`) drops `FBX_KRATOS_PUBLIC_URL`, `FBX_KRATOS_ADMIN_URL`, `FBX_CSRF_KEY_FILE`, `FBX_PAGE_ORIGIN`, `FBX_REGISTRATION_INVITES` and the `kratos` dependency; `net` joins only `default` and `clock`; Kratos runs `--dev`; Mailpit publishes 8025 on loopback |
| 11 | The other order | live | same file | exit 1: `service exchange declares mutually exclusive network_mode and networks` |
| 12 | Can Kratos show codes without mail? | live (Kratos v26.2.0, pinned digest) | `spikes/12-kratos-codes-without-mail.txt` | With `--dev` the queued message body holds a 6-digit code. Without `--dev` the body is 26 characters, holds no code and is marked redacted |
| 13 | Which journal does the binary launch? | config | `spikes/13-code-citations.txt` | Only `Writer::start_stamped` (`main.rs:1259`); `Writer::start` (`crates/fbx-server/src/writer.rs:217`) passes `custody: None` (`:232`). Inference: this binary cannot launch a journal with a `BTC/bitcoin-testnet4` rail |
| 14 | The faucet | config | same file | `let production = environment()? == "production"` (`main.rs:441`) and `faucet: !production` (`:459`). `compose.pilot.yaml:15` and `:25` and `deploy/aws/ansible/pilot.yml:42` fix `production` |
| 15 | Retention | config | same file | `install` refuses an existing bucket whose retention is not the days given (`main.rs:829-838`), refuses under 2,557 in production (`:129`, `:800`), and `pilot.yml:46` sets 2,557 |
| 16 | The record buckets | config and live | same file; `spikes/06-08-ecr-ses-budget-bucket.txt` | Config: `COMPLIANCE` (`main.tf:353-354`). Live: primary bucket `2557 COMPLIANCE`, 0 versions, 0 delete markers. Config: `check-records` fails on "several launch segments" (`main.rs:610`). Inference: a test launch in the primary bucket could never be removed and would break every records check of the mainnet journal |
| 17 | Prices | live | `spikes/pricing.txt` | `t3.small` US$0.0208/h, `t3.medium` US$0.0416/h, hosted zone US$0.50, SES sent US$0.0001 a recipient, SES received US$0.0001 a message plus US$0.00009 a 256 KB chunk, S3 US$0.023/GB-month |

Spike 12 settles the brief's question on codes without mail. The no-mail ways are `--dev`
(forbidden by 1l), `log.leak_sensitive_values` (puts codes in logs, which 1l forbids), or making
the identities by hand through the admin API, which skips the invite and verification flows the
smoke must prove. **So the plan uses SES in the sandbox.**

## 2. Build or buy

Searched 2026-11-23.

| Need | Existing tool or standard | Choice |
|---|---|---|
| Mail for codes | Kratos courier over SMTP; Ory's SES example: `smtp://<user>:<password>@email-smtp.<region>.amazonaws.com:587/`, URL-encoded ([Ory](https://www.ory.com/docs/kratos/emails-sms/sending-emails-smtp)); SES STARTTLS on 25, 587, 2587 ([SES SMTP](https://docs.aws.amazon.com/ses/latest/DeveloperGuide/smtp-connect.html)) | **Kratos courier to SES SMTP on 587** (1l) |
| SES credentials | SMTP credentials come from an IAM user's access key; temporary keys do not work ([SES credentials](https://docs.aws.amazon.com/ses/latest/DeveloperGuide/smtp-credentials.html)) | **IAM user by Terraform, no key in Terraform**; lifecycle in section 5 |
| SMTP password from the key | AWS publishes the derivation and a Python example, `smtp_credentials_generate.py`, under "Obtaining SES SMTP credentials by converting existing AWS credentials" ([SES SMTP credentials](https://docs.aws.amazon.com/ses/latest/dg/smtp-credentials.html#smtp-credentials-convert)); no library or CLI does it, and the page gives no test vector | **`ses-smtp-password.py` follows that algorithm**, reading the key on stdin, not argv as the example does |
| A Kratos admin call on the host | Kratos's CLI (`kratos list/get/delete identity`) has no call for credentials or sessions; the host has no `curl` in any image it runs | **HTTP/1.0 through the pinned `alpine/socat` image** on the stack's `identity-admin` network, as `check/kratos.compose.yaml` already uses it |
| Sandbox | 200 a day, 1 a second, verified recipients and domains only ([quotas](https://docs.aws.amazon.com/ses/latest/DeveloperGuide/quotas.html)) | **Stay in the sandbox** |
| A mailbox the smoke can read | Gmail by IMAP; a mail-testing vendor; SES receiving with an S3 action, which stores the raw message ([SES S3 action](https://docs.aws.amazon.com/ses/latest/dg/receiving-email-action-s3.html)) and an SNS action, whose notification carries the receipt verdicts | **SES receiving to S3**; verdict source pinned by spike 1 (section 9) |
| TLS | Caddy's automatic HTTPS (cert host) | **Reuse Caddy** |
| Invite list | 1l's proxy check (`FBX_REGISTRATION_INVITES`, #127) | **Reuse it** |
| Browser smoke | `check/page_e2e/browser.py` | **Reuse it** against the real origin |
| Denied-write tests that never write | `aws iam simulate-principal-policy` with `--resource-policy` | **Use the simulator**: a live denied write that wrongly succeeds would be locked for 7 years |
| DNS | Route 53 | **Delegated zone `pilot.fbatchex.com` in the pilot account**; one NS record in the default account |
| No LLMNR or mDNS listener (2026-11-28) | systemd-resolved's own settings, `LLMNR=` and `MulticastDNS=` in a `resolved.conf.d` drop-in ([resolved.conf(5)](https://www.freedesktop.org/software/systemd/man/latest/resolved.conf.html)); removing the package would also remove the host's stub resolver | **A drop-in with both off**, section 3 "Host listeners and the custody rule" |
| Knowing the custody group from the exchange side (2026-11-28) | a Terraform output of the custody module (needs its tfvars and key on the machine that runs the smoke), the rule's tag, or EC2's group name, unique per VPC | **EC2 by name and VPC**, read-only, as `describe-security-groups` already is in 5.7; then **who carries it** (review round 1, finding 1): `describe-network-interfaces` by group id, and the custody module's own output `cert_custody_instance_id` read by `deploy/pilot-cert/tf.sh output -json`, the custody stack's wrapper, as 5.7 reads this stack's outputs by `pilot-tf.sh`. The operator machine that runs the smoke applied both stacks, so it holds both tfvars and keys (`test -e ~/.config/fbx/pilot-cert.tfvars`) |

Hand-rolled: the compose-model assertions (no tool checks a merged Compose model against rules),
the secret-path search (section 5; it must never print what it looks for), and the smoke's TOTP
step (RFC 6238 with Python's `hmac`; `pyotp` is the alternative).

## 3. The certification phase

**Journal.** `FBX_ENVIRONMENT=certification` (faucet on), `FBX_BACKUP_POSITION=primary` (allowed
off mainnet, `main.rs:1239`), no verifier, a format-1 journal (spike 13). Deposits wait for the
rail-bearing launch (gap map items 3, 6 and 9).

**Phase settings.** Ansible's variable `phase` (`certification` or `production`, no default) sets
`FBX_ENVIRONMENT`, `FBX_RETENTION_DAYS` (1 or 2,557), `FBX_BACKUP_POSITION` (`primary` only in
certification) and `FBX_RECORDS_BUCKET` in `host.env`. The compose files read them; nothing in a
file fixes `production` any more. Both `install` and the exchange get `FBX_RETENTION_DAYS`: install
sets the bucket default from it and the exchange locks each record for it in certification (spec
1n, "Retention per phase"); in production the exchange refuses any value but 2,557 and locks each
record for 2,555 days. Check 1.6 fails if the merged stack's exchange lacks it.

**Test bucket.** `fbx-pilot-test-records-688090942172-us-east-1-an`: Object Lock `COMPLIANCE`, 1
day (what `install` checks, fact 15), versioned, not replicated, `force_destroy = false`.
Lifecycle: current versions expire after 2 days (a delete marker replaces each), noncurrent
versions expire 1 day after they become noncurrent, and expired delete markers are removed.

**Instance role.** A new role `fbx-pilot-cert-writer` and its instance profile: writes and reads
only on the test bucket, an explicit `Deny` on `s3:*` for both record buckets, and ECR pull
(`ecr:GetAuthorizationToken` on `*`; `ecr:BatchGetImage`, `ecr:GetDownloadUrlForLayer` and
`ecr:BatchCheckLayerAvailability` on the four pilot repositories only), since the host pulls with
its instance role (`deploy/aws/ansible/pilot-common.yml:62`) and today only the writer role has
ECR read (`deploy/aws/terraform/pilot/main.tf:525`). Checks 4.8 and 5.11. Terraform
variable `phase` picks the exchange instance's profile; `certification` attaches this role. The
existing writer role gets an explicit `Deny` on the test bucket.

**Phase marker.** The play writes `/opt/fbx/phase` (root, 0644) on its first run, before it makes
any phase state: the secrets (`make-secrets.sh`), the SMTP file, the invite list and `host.env`
all come after the marker, in `deploy/aws/ansible/pilot-phase.yml`. Only the checks of the build
machine's files, which write nothing, come before it. A play with `phase=production` refuses a host
whose marker says `certification`, and the reverse. A play that finds no marker but finds an entry
in `/opt/fbx/state` or the `fbx_postgres` volume (`docker volume ls -q --filter
name=^fbx_postgres$`) fails closed, writes no marker and changes nothing; if Docker cannot answer,
it fails too (spike 22). Check 3.8.

**Compose files.** A new overlay `deploy/aws/compose.pilot-identity.yaml`. The unit names, in this
order and no other (fact 11): `compose.yaml`, `compose.identity.yaml`, `compose.invites.yaml`,
`aws/compose.cert.yaml`, `aws/compose.pilot.yaml`, `aws/compose.pilot-identity.yaml`. The overlay
puts back what fact 10 lost, reads the phase settings, puts `net` on `identity-admin` (1l section
1), runs Kratos without `--dev` on a new non-internal network `mail-out` that only Kratos joins with
no published port, and moves Mailpit behind `profiles: ["local-mail"]`.

**Kratos configuration.** `deploy/aws/kratos.pilot.yml.j2`: `deploy/kratos/kratos.yml` with every
`http://127.0.0.1:8080` made `https://{{ pilot_domain }}`, the sender `no-reply@{{ pilot_domain }}`,
and no SMTP URI. The URI lives in a second file, `kratos.smtp.yml` (section 5), passed as a second
`--config` (merge to spike, section 9). Recovery stays off (`kratos.yml:55-56`); sessions last 24
hours (`:66`). Section 6 covers what testers are told.

**Page.** Before the registration form, the page shows 1l's disclosure: identity data is not
rebuildable from the journal; a lost password is reset by the operator and the account kept; a
lost TOTP device is reset and the sign-in kept only before the account opens, and once it is open
a lost device means a new account; a fresh account loses the old faucet balance (section 6); a
session lasts 24 hours.

**Caddy.** `Caddyfile.pilot.j2` today sends every path to the exchange (`:12`), so `/srv/site` is
never served. It becomes the cert file's shape: HSTS, `/v1/*` and `/auth*` to `127.0.0.1:8080`,
the rest from `/srv/site` with `deploy/front/Caddyfile`'s headers.

**Invites.** `~/.config/fbx/pilot-invites` on the build machine (one address a line, 1l's rules),
never in the repository. It lists only the testers. The play writes it to `invites.new`, then
renames it over `invites`. Smoke addresses are never in it: each smoke run adds and removes its own
(section 8, "Smoke identities").

**DNS and mail.** Terraform in the pilot account makes the zone `pilot.fbatchex.com`; its A record
to the existing Elastic IP; the SES domain identity with Easy DKIM; the MAIL FROM domain
`mail.pilot.fbatchex.com` (MX to SES feedback, SPF `v=spf1 include:amazonses.com -all`); DMARC
`p=reject` with reports to `dmarc@pilot.fbatchex.com`; the receiving MX; a receipt rule storing
all mail to the domain `pilot.fbatchex.com` (smoke and `dmarc@` addresses) in a private bucket
(kept 1 day); an SNS
topic for bounces and complaints that feeds the alerts topic; the IAM user `fbx-pilot-ses-smtp`
with `ses:SendRawEmail` only on that identity and `ses:FromAddress = no-reply@pilot.fbatchex.com`;
and the testers' addresses as identities from a tfvars list outside the repository. The
SES user's `SendRawEmail` grant keeps its recipient-identity list as built (owner ruling 1);
spike 4 confirms that list sends to a smoke address and a tester. The zone, the mail bucket, the
feedback topic and alarm, the SES user and the certification role and profile carry
`fbx-part=host` (owner ruling 2), so the records budget counts only records; the test bucket keeps
`fbx-part=records`.

**SSH, a temporary exception.** Port 22 from the operator's `/32` (fact 4) departs from 1p section
4 (no inbound SSH). It stays only for the certification phase. Removal gate: before any mainnet
launch, the replacement host is reached by Session Manager and its security group has no 22 rule.

**Host listeners and the custody rule (ruling 2026-11-28).** Check 5.7 failed on the live host
for two reasons (rollout p1-20261126, smoke run `20261128t031025z-c93ec420`). Each has a fix:

- *The custody rule.* Plan 1zb's custody stack adds one rule to this host's group: tcp 9443 from
  the group `fbx-pilot-cert-custody`. 5.7 accepts that rule and nothing wider. It finds the
  expected group by `describe-security-groups` with the filters `group-name=fbx-pilot-cert-custody`
  and `vpc-id=<the exchange instance's VPC>`. Exactly one group must answer, owned by
  688090942172. No group means no custody stack, and then any rule sourced from a group fails.
  The accepted rule is tcp, from 9443 to 9443, with one source pair: that group's id and the user
  688090942172, and no CIDR, IPv6 range or prefix list. A second group, another port from the
  custody group, any rule from another group, or 9443 from a CIDR each fail. The live answer on
  2026-11-28 was `sg-0c48dd668704662ca`, owner 688090942172, in `vpc-01f81693281918aa1`, the
  exchange's VPC (`aws --profile fbx-pilot ec2 describe-security-groups --filters
  Name=group-name,Values=fbx-pilot-cert-custody`).
- *Who carries the custody group (review round 1, finding 1).* A group name proves nothing about
  who holds it: anyone who attaches the group to a second instance reaches the internal listener,
  and a group of that name made after the custody stack is gone would pass. So while the custody
  rule is present, 5.7 also reads `describe-network-interfaces` with the filter
  `group-id=<that group's id>`. Exactly one interface must answer: type `interface`, not
  requester-managed, `in-use`, attached, in the exchange's VPC, and attached to the instance
  that the custody stack's Terraform output `cert_custody_instance_id` names
  (`deploy/pilot-cert/tf.sh output -json`). That instance (`describe-instances`) must carry the
  Name tag `fbx-pilot-cert-custody` and the instance profile
  `arn:aws:iam::688090942172:instance-profile/fbx-pilot-cert-custody`, both fixed by plan 1zb's
  module (`deploy/pilot-cert/terraform/main.tf`, asserted by its `tests/cert.tftest.hcl`), be in the exchange's VPC and not be
  terminated. Each of these fails 5.7 and names what it found: zero interfaces while the rule is
  present (a rule to a group nobody carries), two interfaces, an interface on another instance,
  an unattached or requester-managed interface, an instance with another Name tag, profile or VPC,
  and a custody state with no `cert_custody_instance_id`. A custody group with no rule is not
  read for carriers: it opens nothing on this host. The live answer on 2026-11-28 was one
  interface, `eni-0f87bc46f1d408ecd`, attached to `i-01e43b2b3b7ba3af8`, which the custody output
  names and which carries that Name tag and profile (`aws --profile fbx-pilot ec2
  describe-network-interfaces --filters Name=group-id,Values=sg-0c48dd668704662ca`;
  `AWS_PROFILE=fbx-pilot deploy/pilot-cert/tf.sh output -json`). Self-test 5.0q proves each case.
- *The custody listener.* Before plan 1zb's W6, nothing listens on 9443, and a 9443 listener
  outside loopback fails 5.7. After W6, Docker publishes `${FBX_PRIVATE_IP}:9443` (plan 1zb
  section 5). 5.7 then accepts a 9443 listener only on the instance's private address
  (`describe-instances` `PrivateIpAddress`, 172.31.33.120 today), and only when the custody rule
  above passed. A 9443 listener on `0.0.0.0`, `[::]` or the public address still fails.
- *LLMNR on 5355.* The Debian 13 image runs systemd-resolved with LLMNR on, so it listens on
  `0.0.0.0:5355` and `[::]:5355` (live `ss`; `resolvectl` showed `+LLMNR`). The group opens no
  5355, but the bound is the host's own: only 22, 80 and 443 listen outside loopback. The host is
  fixed, not the bound. `pilot-common.yml`, which both pilot hosts (exchange and verifier) import,
  imports `pilot-resolved.yml`. That file writes `/etc/systemd/resolved.conf.d/10-fbx.conf` (root,
  0644) with `[Resolve]`, `LLMNR=no` and `MulticastDNS=no`. It notifies only the handler
  `Restart systemd-resolved`, which restarts that one unit. It then flushes handlers and fails if
  anything listens on TCP or UDP 5355 or 5353. At that point in `pilot.yml`, no task that
  notifies `Restart the stack` has run, and the drop-in notifies nothing else, so this change never
  restarts Docker or the stack. A second play changes nothing and restarts nothing. Spike
  2026-11-28: `debian:trixie-slim` with systemd 257.13-1~deb13u1 and `systemd-resolved` booted as
  init listened on 5355 (TCP and UDP, IPv4 and IPv6); after the drop-in and `systemctl restart
  systemd-resolved`, `ss -tulnH` showed only 127.0.0.53:53 and 127.0.0.54:53, and `resolvectl
  status` showed `-LLMNR -mDNS`. Check 3.9 proves it in a Debian 13 container that boots systemd.

## 4. Cutover to mainnet (preconditions only)

Certification state never becomes mainnet state. The cutover **replaces** the exchange instance
and its volumes through Terraform (the mainnet plan removes `prevent_destroy` at `main.tf:800` for
that one apply). The new host gets a new PostgreSQL volume, so a new journal database, key store
and Kratos database; a new master key, CSRF key, Kratos secrets and SMTP key; the writer role, not
the certification role; and `phase=production`. Kratos identities, sessions, test API keys and the
invite list are not carried over. The DNS name is reused (owner question 6). The mainnet plan, not
this one, adds the verifier, replication checks and production retention; this plan lists them only
as preconditions. After the cutover the test bucket is emptied and deleted (section 7, step R4).

## 5. The SMTP key lifecycle

Files: on the build machine `~/.config/fbx/pilot-ses-smtp.yml` (0600); on the host
`/opt/fbx/state/secrets/kratos.smtp.yml`, owned by Kratos's uid, 0400, mounted read-only into
Kratos alone. Neither is in the repository, Terraform state, Ansible variables, an image, an
environment variable or a command line.

1. **Create.** `deploy/aws/ses-smtp-key.sh` makes a private directory with `mktemp -d` under
   `umask 077` and writes `aws iam create-access-key --user-name fbx-pilot-ses-smtp` output to a
   0600 file in it, never to the terminal. Right after the call it prints one line,
   `key_sha256 <64 hex>`, the SHA-256 of the access key id in that answer, so the caller can
   journal the key this call made without the id or the secret on stdout or a command line.
2. **Derive, then destroy the raw key.** The same script feeds that file on stdin to
   `deploy/aws/ses-smtp-password.py`, which writes the SMTP password with AWS's published
   derivation (HMAC-SHA256 chain, version byte 0x04, region `us-east-1`) into
   `pilot-ses-smtp.yml`. The script then runs `shred -u` on the raw file and removes the directory,
   in an `EXIT` trap so a failure also removes it. Besides the `key_sha256` line it prints only
   "written" and the directory's path. The raw secret access key exists nowhere else; a lost SMTP file means a new key (step 4).
   AWS publishes no test vector, so the offline check (5.0 below) pins each step of the algorithm
   against a second, independent computation, an `openssl dgst -sha256 -mac HMAC` chain, on a
   throwaway key. The real proof that the password is right is the first SMTP login, in spike 4.
3. **Store.** The play copies the file with `no_log: true` and restarts Kratos.
4. **Rotate with overlap.** An IAM user holds two keys. Make key 2, derive, play, run the smoke's
   5.2 (a new run id), see its code in the mail bucket, then delete key 1. Never delete before that delivery.
5. **Revoke.** `aws iam update-access-key --status Inactive`, then `delete-access-key`.
6. **Recover from a failed send.** Kratos retries a queued message (spike 12: `send_count` rises).
   A 535 in Kratos's log means a bad credential: rotate (step 4). The bounce topic alarm pages.

Leak check (`check/pilot_secret_paths.py`, replaces draft 1's 8-character grep): it reads the SMTP
password and the access key id into memory and looks for them, raw and URL-encoded, in
`terraform show -json` of state, the play logs under `~/.config/fbx/`, and on the host in
`/etc/systemd/system/fbx-pilot.service`, `/opt/fbx/host.env`, every `/proc/*/cmdline` and
`/proc/*/environ`, `docker inspect` of every container, `docker compose config` output and
`journalctl -u fbx-pilot` plus `docker logs`. It also looks for the raw secret access key. Before
the shred, `ses-smtp-key.sh` writes only its SHA-256 to `~/.config/fbx/pilot-ses-key.sha256`; the
check hashes every 40-character token in the same paths, in `~/.bash_history` and in
`~/.config/fbx/`, and fails on a match. It checks that the directory `ses-smtp-key.sh` printed no
longer exists. It prints only `PASS <path>` or `FOUND <path>`.
It is red on its own: its self-test plants the value in a fixture of each path type.

## 6. Identity on the host for testers

Accounts are keyed by Kratos identity id (`crates/fbx-api/src/keys.rs:1179` `account_of` and
`:1210` `account_for`, which read `SELECT account, state FROM account WHERE identity = $1` at
`:1185` and `:1226`), so a reset that keeps the identity keeps the account. Kratos's side of both resets was
pinned on an identity **with TOTP enrolled** (`spikes/16-kratos-enrolled-totp-recovery.txt`,
Kratos v26.2.0 without `--dev`): before any reset, a password-only session is `aal1` and `whoami`
gives 403 until the TOTP step makes it `aal2`.

- **Lost TOTP device: kept only while the identity holds no account.** The exchange lets an
  `aal1` session add TOTP only to an identity that holds no account (`crates/fbx-api/src/auth.rs:770`
  to `:787`, `holds_account` at `crates/fbx-api/src/keys.rs:1306`). That rule stays; this plan
  changes no Rust. Pinned on the local stack: after a `totp` reset of an identity that holds an
  account, a password sign-in is `aal1` and `whoami` 200, but adding TOTP answers
  `403 {"code": "aal", "message": "sign in with your second factor"}`
  (`spikes/21-totp-reenrol-through-the-proxy.txt`), so the tester would be stranded.
  "Funded" here means what the exchange's rule means: a row in the key store's `account` table for
  the identity, the same read `abandon` already makes (`deploy/aws/pilot-reset-identity.sh:45`).
  It is exact, not a guess, since the exchange asks the same table, so the tool refuses up front
  and needs no acknowledgement flag.
  - **No account yet:** `deploy/aws/pilot-reset-identity.sh totp <address>` reads the key store,
    finds no account, and calls `DELETE /admin/identities/<id>/credentials/totp` inside the stack
    over SSH. Pinned: 204; the identity keeps only `password`; a password sign-in is `aal1` and
    `whoami` gives 200; the tester re-enrols (a new secret), and password plus the new TOTP is
    `aal2`; the identity id is unchanged, and its first session opens its account. The script
    says the identity holds no exchange account. Check L.2a.
  - **An account is held:** the script stops before any Kratos write, exit 1, with
    `refused: <id> holds exchange account <32 hex>; a lost TOTP device on it means a new account:
    the tester cancels open orders and the operator runs pilot-reset-identity.sh abandon
    <address>`. The TOTP credential, the account, its balance and its open order stay as they
    were. The page and the runbook tell testers the same. Check L.2b.
  - A way back in that keeps a funded account (for real money) is issue
    rahulgurjar1983/fbx-exchange#187, not this plan.
- **Lost password: the account is kept.** Recovery is off (`kratos.yml:55-56`).
  `pilot-reset-identity.sh password <address>` sets a one-time random password with
  `PUT /admin/identities/<id>`. Pinned: 200; `password` and `totp` both kept; the old password gives
  400; the new one gives `aal1`, `whoami` 403, then the kept TOTP device gives `aal2`; the identity
  id is unchanged. There is no agreed way yet to give the tester the one-time password, so the page tells a
  tester who lost a password that the account cannot be recovered yet and to use Send feedback; a
  tester who is given one signs in with it and keeps using it: the page has no settings screen and cannot change a
  password (spec 1h has none; a page password change is not planned yet). The Sign up note says
  so. A tester who lost both runs both resets. Check L.3.
- **Reset: the old account is abandoned.** Only at the tester's request for a fresh account,
  `pilot-reset-identity.sh abandon <address>`:
  1. the tester, signed in, sends `DELETE /v1/orders` (`crates/fbx-api/src/http.rs:2332`,
     `cancel_all`) from the page;
  2. the script checks the tester's own `GET /v1/orders/open` (`http.rs:2331`) is empty, and stops
     if not;
  3. it deletes the identity. The address stays invited; registering again makes a **new** account
     (`account_for` gives a new random id to an identity with none).
  The tester is told before step 3 that the old account's faucet balance is lost. This is
  destructive, so it is proved only on a local disposable stack (check L.1), never on the host.
- **Sessions.** A session lasts 24 hours (`kratos.yml:66`); the page says so. Two separate checks:
  admin revocation (5.9: `pilot-reset-identity.sh revoke <address>` calls
  `DELETE /admin/identities/<id>/sessions`; pinned: 204, the revoked token's `whoami` 401, a new
  sign-in 200: `spikes/17-kratos-admin-session-revocation.txt`) and real expiry (5.10). Expiry is
  tested on the pilot host before testers are invited, with `session.lifespan` lowered to `2m` by
  a play variable and put back to `24h` after: a session that answers `whoami` with 200 answers 401 after the lifespan, and the page shows
  signed out. Pinned locally with lifespan `1m`: 200 at 09:05:14Z, 401 at 09:06:22Z
  (`spikes/14-…`). No Kratos clock-injection setting was tried; the lowered lifespan is the way.
- **Host state.** Two paths only, never mixed:
  - **restart**: `systemctl restart fbx-pilot`; the PostgreSQL volume `fbx_postgres`
    (`deploy/compose.yaml:27`, project `fbx`) and `/opt/fbx/state` (made once by
    `make-secrets.sh`, `deploy/aws/ansible/pilot.yml:32`) are both kept;
  - **wipe**: `deploy/aws/pilot-wipe.sh` stops the unit, then removes the volume and
    `/opt/fbx/state` in one step, and fails unless `docker volume inspect fbx_postgres` fails and
    `/opt/fbx/state` is gone. The next play makes new secrets for new databases. Check 3.7.
  - **relaunch** (plan 1zb build 5, W10 below): the wipe, then the play, which in the
    certification phase copies `~/.config/fbx/pilot-launch-terms.json` to
    `/opt/fbx/state/secrets/launch-terms.json` (0400 `fbx`) and sets `FBX_LAUNCH_TERMS` in
    `deploy/aws/compose.pilot-terms.yaml`, which `FBX_TERMS_COMPOSE` in `host.env` selects. The play refuses a host that holds `master_key` and no terms file, so it
    never restarts a format-1 journal with the terms (`launch_terms.rs:157-160`). Checks L.1, L.2
    and L.4 in plan 1zb section 16.4. A wipe removes every identity, account, balance and key.
- **Disclosure.** The page text in section 3, checked by 2.6.

## 7. AWS writes, gates and rollback

Each step runs only when the gate before it passes. Rollback is the R list below, in its own order.

| Step | Write | Gate before the next step | Monthly cost | Rollback |
|---|---|---|---|---|
| W1 | `push-images.sh <commit> pilot` (builds from a checkout it makes under `umask 022`; every `COPY` from a build context sets `--chmod`; before any push it runs each image that W8 would deploy (the local build, or for a tag already in ECR the registry's image by its digest) and refuses all four unless each runs its helpers, see "Image file modes" below) | four digests from `aws ecr describe-images` | about US$0.03 a commit (1n section 5) | R6 |
| W2 | `pilot-tf.sh plan`, then `apply`: zone, records, SES identity, MAIL FROM, receipt rule and buckets, SNS, SES user, tester identities, test bucket, certification role. Before the apply, once per rollout, W2 journals whether `head-bucket` finds the test bucket and the mail bucket, and the active receipt rule set's name (or `None`) | `plan -detailed-exitcode` exits 0, and `terraform output` names the two buckets W2 journaled | zone US$0.50; mail under US$0.01 (fact 17); test bucket under US$0.01 | R4, then R5 |
| W3 | NS record `pilot.fbatchex.com` in 361248982964. Before the `UPSERT`, once per rollout, W3 journals the parent's NS record as it was (or none); then, before every `UPSERT`, the exact record it is about to write, so a retry with other name servers keeps the earlier one | `dig +short NS pilot.fbatchex.com @1.1.1.1` names the new zone's servers | US$0.00 | R3 |
| W4 | none (SES checks) | `aws sesv2 get-email-identity --email-identity pilot.fbatchex.com`: `VerifiedForSendingStatus` true, DKIM `SUCCESS`, MAIL FROM `SUCCESS`; `aws ses describe-active-receipt-rule-set` names the rule | US$0.00 | none |
| W5 | testers click the SES verification mail | `aws sesv2 get-email-identity` for each: verified | US$0.00 | R5 (the identities are in Terraform) |
| W6 | SMTP key (section 5, steps 1-2). Before the create call W6 journals an `intent` line with the SHA-256 of every key the user holds (the snapshot); after it, a `key` line with the `key_sha256` that `ses-smtp-key.sh` printed for this call's own `create-access-key` answer, even when the script then fails. Only hashes are journaled (the leak check looks for the id in every file under `~/.config/fbx/`). A key that merely appears in IAM is never claimed. An `intent` with no `key` line, while IAM holds a key that is neither in its snapshot nor journaled, means a create may have finished unrecorded: W6 **stops** for the operator and makes no key. A rerun whose SMTP file holds a journaled key that `list-access-keys` still lists `Active` makes no new key; an SMTP file holding a key this rollout did not make stops W6 for the operator | the derived file exists, 0600, and holds a journaled key | US$0.00 | R2 |
| W7 | the denied-write simulation (check 4.7), the ECR pulls (check 4.8) and each writer role's own write (check 4.9) | every cross write `explicitDeny`; each role's `s3:PutObject` and `s3:PutObjectRetention` on its own bucket `allowed` | US$0.00 | none |
| W8 | `pilot-play.sh <commit>` with `phase=certification`, `FBX_PILOT_DOMAIN=pilot.fbatchex.com`; before its first SSH read W8 pins the host key with `host-key.sh`, with the arguments `pilot-play.sh` uses | `dig +short pilot.fbatchex.com` equals the Elastic IP **before** the play starts Caddy; then `curl` is polled until both `https://pilot.fbatchex.com/` and `https://pilot.fbatchex.com/v1/markets` give `200` with `ssl_verify_result` 0, within a bound (`FBX_PILOT_READY_WAIT`, 300 s), and W8 fails naming the route that has not answered and its last answer when the bound runs out. Then W8 asks `/v1/markets` again once more than `fbx_budget::RECORDS_OUTAGE` (read from `crates/fbx-budget/src/lib.rs`) has passed since its first 200 (waiting at the same interval; the wait is that window plus under a second, so it needs no bound of its own), and fails unless that answer is `200 0`: the exchange answers 200 until its oldest unarchived record is older than that window, so a 200 inside it proves nothing about the records (rollout p1-20261126: 200 at +2 s, 503 from +5 s). `/` alone is not enough: the front's file server answers it while the exchange behind it crash-loops (the front shares the `net` container's network, and `depends_on: service_started` holds during a crash loop); `/v1/markets` is the route the reverse proxy sends to the exchange that needs no session (spec 1, and 1p's external check) | US$0.00 | R1 |
| W9 | Caddy asks Let's Encrypt for a certificate (inside W8) | as W8 | US$0.00 | none |
| W10 | plan 1zb build 5's relaunch: refuse unless every Kratos identity is a smoke one; journal the old journal's seq 1 and last seq (read only); `pilot-wipe.sh`; `pilot-play.sh <commit>` with the terms file and no `session_lifespan` | `/v1/markets` 200; `/v1/rails` equals plan 1z section 5's rail and limits; `check/pilot_launch_terms.py --host` finds a format-2 launch at seq 1 equal to the file; Kratos lifespan `24h` | US$0.00 | none: the old journal is gone by design; a failed W10 is run again |

**Image file modes (finding of rollout p1-20261126, 2026-11-27).** `pilot-rollout.sh` runs under
`umask 077`, and W1's `push-images.sh` made its clean checkout under it: git wrote `fbx-chronyc`
as 0700, `COPY` kept that mode, and user 65532 could not run it, so the exchange crash-looped
(`chronyc did not run: Permission denied`). The same umask left `chrony.conf`, the Caddyfile, the
page files and `journal-policy.json` unreadable by their images' users. Evidence and the local
rebuild under 077 and 022: `fbx-next/design-review-2026-11-18/image-mode-cause.txt`. Three
guards, each with its own check in `check/pilot_deploy.sh`: (1) every `COPY` from a build context
in the four Dockerfiles sets `--chmod`; (2) `push-images.sh` makes its checkout under `umask 022`;
(3) before any push or digest line it runs each image that W8 would deploy the way the compose
files run it, and checks only what that run can prove:

| Image | Run as in the compose files | What the check runs | Not mirrored |
|---|---|---|---|
| fbx-exchange (`exchange`, `install`) | `--user 64999:64999` for `${FBX_UID}:${FBX_GID}`, the host's `fbx` system user: not root, not the image's `65532`, not in its group, so a file only owner or group can use fails as it would on the host; `--read-only`, `--tmpfs /tmp`, `--cap-drop ALL`, `no-new-privileges` | the real `fbx-exchange --help`: the binary takes no `--help` or `--version`, so any argument it does not know prints its usage line and exits 1 before it reads a setting (`crates/fbx-api/src/main.rs`, `main`); the check needs that usage line. Then `fbx-chronyc -v` | the host's real uid (made by Ansible, unknown before the host exists); the server start, which needs the database, the bucket and the secrets |
| fbx-front (`front`, and `net` with `sleep`) | the image's user 65532, `--read-only`, `--cap-drop ALL`, `no-new-privileges`, tmpfs on `/data` and `/config`, and the Caddyfile the host mounts read-only at `/etc/caddy/Caddyfile`: for `pilot`, `deploy/aws/Caddyfile.pilot.j2` from the commit's checkout with `pilot_domain` set to `pilot.fbatchex.com`, mode 0644 as Ansible writes it; for `try`, `deploy/aws/Caddyfile.cert` | `caddy adapt` on that file, and every page file readable, every folder traversable | Caddy's `run` (ports, the certificate); the host folders under `/opt/fbx/caddy` that the host binds on `/data` and `/config` |
| fbx-minio (try host and local only: the pilot puts `minio` and `storage` in the `local-store` profile) | the image's user, `--cap-drop ALL`, `no-new-privileges`, not read-only (as the compose file) | `minio --version`, `mc --version`, the storage script executable, the policy readable | the storage script's run, which needs MinIO |
| fbx-chrony (local only: `compose.cert.yaml` puts it in the `local-clock` profile; hosts run chrony themselves) | the image's user, `--cap-drop ALL`, `no-new-privileges` | `chronyd -p` reads its config | the daemon's run |

It refuses all four if one fails. ECR tags are immutable, so for a tag already in ECR the image
W8 deploys is the registry's, not the local build: the script pulls it by the digest it would print,
checks its revision label, and runs the same check on it; a registry image that fails is refused
with the advice that its tag cannot be replaced and the fix needs a new commit. The custody image is not
exposed: its last stage copies only the binary its build stage compiled. Build or buy: searched
for a tool that tests an image's files and commands; GoogleContainerTools container-structure-test
does it, but it would be a new pinned binary on the operator's box and in CI, and its command tests
are a `docker run` as the image's user, which the script already does with Docker alone.

**The rollout record.** `deploy/aws/pilot-rollout.sh <rollout id> <step>` runs each W step and
appends one JSON line to `~/.config/fbx/pilot-rollout-<rollout id>.jsonl` (0600, outside the
repository, no secrets or addresses) when the step **begins** and when it **ends**, with its exit
code. Before the rollout's first W8 begins it records the host's state as it was (a later W8 records
nothing, so R1 reads the first): whether `/opt/fbx/phase` and
`/opt/fbx/state` exist and whether `docker volume inspect fbx_postgres` succeeds. Rollback reads
this record and nothing else to decide what this rollout did. `pilot-rollout.sh <rollout id>
rollback` runs R1 to R6 in order. R4 stops with exit 3 and the last retain-until date while a
version is still locked; R5 stops with exit 1 and names the resources while state still holds
them, since removing them from code is the operator's edit. A rerun after either picks up where it
stopped. Records the steps journal (W2's buckets and rule set, W3's NS records, W6's key ids) are
kept from the first run of a step, so a rerun never counts this rollout's own work as "there
before". JSON records are kept canonical (sorted keys, the NS values sorted) and base64, so a
journal line stays one flat line.

**Every AWS read checks its exit status.** No listing is followed by `|| true`. Only the CLI's
not-found answer means absent: `head-bucket` `An error occurred (404)`, `get-user`
`(NoSuchEntity)`, `describe-images` `ImageNotFoundException` (pinned offline against a local stub
with the real CLI, `spikes/22-aws-cli-absent-answers.txt`). Any other failure, such as a 403 or
a timeout, fails the step, and rollback runs no later step.

**Rollback, in this order.** Rollback may start after any failed step. Every R step first reads the
record: if its W step never began, the step does nothing and its gate passes on the absent
resource, and the next step runs. No R step assumes a later W step ran.

| Step | Undoes | Happened if | Undo | Gate (an absent resource passes) |
|---|---|---|---|---|
| R1 | W8 | the record has W8 `begin` | if the record's pre-W8 state shows `/opt/fbx/state` or `fbx_postgres` existed, **stop** with exit 1 and `R1: host state existed before rollout <id>; not wiped; the owner decides`, and run no later R step; else the **wipe** path of section 6, "Host state" | `systemctl is-active fbx-pilot` is not `active`; no `fbx_postgres` volume; no `/opt/fbx/state` |
| R2 | W6 | the record has a W6 `intent` line; first, as in W6, an `intent` with no `key` line and a key in IAM that is neither in its snapshot nor journaled **stops** R2 with exit 1 and `R2: a key appeared after rollout <id> began making one and is not journaled; ownership unclear; the owner decides`; then, if `aws iam get-user --user-name fbx-pilot-ses-smtp` succeeds and `aws iam list-access-keys` lists a key whose id's SHA-256 the record holds | section 5 step 5 for each such key, and no other: a key this rollout did not make stays; `shred -u` the local file only if the key id in it is journaled | no user, or a user holding no journaled key; no local file holding a journaled key. Before R5: Terraform cannot delete a user that holds keys |
| R3 | W3 | the record has a W3 `written` line | read the parent's NS record (`aws --profile default route53 list-resource-record-sets --hosted-zone-id Z10157617EFPV9KWVD16`); if it equals any record W3 journaled before an `UPSERT`, `UPSERT` the journaled prior record, or `DELETE` it when there was none; if it already equals the prior, nothing; else **stop** with exit 1 and `R3: the NS record for pilot.fbatchex.com is not the one rollout <id> wrote; not changed; the owner decides` | the listing equals the prior record (none, or the record as it was), and with none `dig +short NS pilot.fbatchex.com @1.1.1.1` is empty after the TTL. Before R5, so the parent never points at a deleted zone |
| R4 | the buckets made in W2 and the records written after W8 | the record has a W2 `before` line | if a bucket existed before W2, **stop** with exit 1 and `R4: <bucket> existed before rollout <id>; its versions are not deleted; the owner decides`, changing nothing. Absent before W2 is not enough: a bucket that is there now must also be this stack's (`pilot-tf.sh state list` names `aws_s3_bucket.test` or `aws_s3_bucket.mail`, and `pilot-tf.sh state show -no-color` of it has exactly one `id` line, equal to the journaled name; exit status checked) and must be no older than W2 (its `CreationDate` from `aws s3api list-buckets` is not earlier than the time of W2's first `begin` line), else **stop** with exit 1 and `R4: <bucket> is not the bucket rollout <id> made (<reason>); its versions are not deleted; the owner decides`, changing nothing; the receipt rule set: only if the active one is `fbx-pilot` and it was not active before W2, make the journaled prior one active again (`aws ses set-active-receipt-rule-set --rule-set-name <prior>`), or none (no name) if there was none; writers are already stopped (R1); delete markers at once; for each version, `head-object --version-id` gives its retain-until date; delete versions still locked only after it with `aws s3api delete-object --version-id` | for each bucket: `head-bucket` answers 404, or `list-object-versions` shows 0 versions and 0 delete markers; the active rule set is not `fbx-pilot` unless it was before W2 |
| R5 | W2 (and W5, whose identities Terraform holds) | the record has W2 `begin`, and `pilot-tf.sh state list` names any resource this plan added | remove them from code; `pilot-tf.sh plan`, then `apply` | `pilot-tf.sh plan -detailed-exitcode` exits 0 and `state list` names none of them |
| R6 | W1 | the record has W1 `begin`, and `aws ecr describe-images --image-ids imageTag=<commit>` succeeds in any of the four repositories | `aws ecr batch-delete-image` for that tag in each | `describe-images` fails with `ImageNotFoundException` in all four |

W4, W7 and W9 write nothing this plan must undo: W4 and W7 are reads, and W9's certificate lives in
`/opt/fbx/caddy`, which R1's host wipe leaves for the next play (a re-issue would count against
Let's Encrypt's limits).

Offline, `check/pilot_rollout_selftest.py` (in `check/pilot_deploy.sh`) runs the script against a
fake `aws` and proves, each red without its code: B.5 `r4_stops_on_a_bucket_that_existed_before_w2`;
B.6 `r3_restores_the_prior_delegation_and_stops_on_one_it_did_not_write`; B.7
`an_aws_failure_that_is_not_not_found_fails_the_step` (403 on `head-bucket`, a failed
`list-object-versions`, `head-object` or `get-user`, a failed `state list`, and before W2's apply);
B.8 `w6_reuses_its_journaled_key_and_r2_revokes_only_journaled_keys` (also: a key another actor
makes during W6 is not claimed; a crash after the create and before the `key` line stops the retry
and R2; a crash before the create lets the retry go on); B.9
`r4_restores_the_prior_receipt_rule_set_and_leaves_another`; B.10
`r4_stops_on_a_bucket_absent_from_this_stacks_state` (W2 journals it absent, its apply fails, a
bucket of that name then appears with a version: R4 stops and deletes nothing; a state address whose
`id` is another name or missing stops R4; a bucket whose creation date is before W2 began stops
R4; the good case still empties).

**The limit of R4's ownership test.** It assumes one operator, a dedicated pilot account and
account-regional bucket names (`-688090942172-us-east-1-an`) that only this account can create. A
second actor in the account making the same name between a failed W2 and R4 is outside this
threat model; the runbook says to run rollback only for a rollout you ran. B.6 also retries W3
with changed name servers whose `UPSERT` fails, and R3 still restores the prior record.

**Sum added: about US$0.55 a month.** If spike 3 forces `t3.medium`: plus US$15.18
(US$0.0416 − US$0.0208, × 730 h).

**The budget does not fit, and did not before this stack.** Node about US$136.88 (1p section 18)
plus records about US$28.46 (1n section 5, which counts this `t3.small`) is about **US$165.34, about
US$15.34 over US$150**, before this plan's US$0.55.

## 8. Slices

Each slice is two commits: the failing checks, then the code. Each check is named for its outcome.
"Red how" says how the check fails without its own code. Offline checks run in CI through
`check/pilot_deploy.sh`.

**Slice 1: compose files.**

| # | Check | Red how |
|---|---|---|
| 1.1 | `pilot_stack_runs_kratos_without_dev_or_mailpit` | fact 10 model |
| 1.2 | `pilot_exchange_keeps_identity_and_invite_settings` | fact 10: five settings dropped |
| 1.3 | `pilot_net_joins_identity_admin_and_no_kratos_port_is_published` | `net` on two networks |
| 1.4 | `pilot_kratos_alone_reaches_mail_out` | no `mail-out` |
| 1.5 | `pilot_unit_merges_the_six_files_in_order` | the unit names three |
| 1.6 | `pilot_phase_settings_come_from_host_env` (the exchange's `FBX_ENVIRONMENT`, `FBX_BACKUP_POSITION` and `FBX_RETENTION_DAYS`, install's `FBX_ENVIRONMENT` and `FBX_RETENTION_DAYS`) | `production` fixed (fact 14); the exchange without `FBX_RETENTION_DAYS` |

**Slice 2: Kratos, Caddy and page, behaviour against real binaries.**

| # | Check | Red how |
|---|---|---|
| 2.1 | `pilot_kratos_starts_without_dev_and_answers_on_the_https_origin` (real Kratos v26.2.0, `DSN=memory`, both config files) | no pilot file |
| 2.2 | `pilot_kratos_reads_smtp_only_from_its_secret_file` (an unreachable SMTP host in the file shows in Kratos's retry log; the main file has no URI) | no second file |
| 2.3 | `pilot_caddy_serves_page_and_sends_v1_and_auth_to_the_exchange` (front image with the rendered file, a stub upstream on 8080 that names itself; requests for `/`, `/v1/markets`, `/auth/self-service/login/browser`) | today's file sends `/` upstream |
| 2.4 | `pilot_caddy_sends_hsts_and_page_headers` | no headers |
| 2.5 | `pilot_caddy_refuses_admin_paths` (`/auth/admin/identities`, `/admin/identities`, `/auth/admin/courier/messages` give 404 and never reach the stub) | the stub sees them |
| 2.6 | `page_shows_the_recovery_limit_before_registration` (`browser.py`) | no text |
| 2.7 | `pilot_kratos_signs_out_the_other_sessions_at_a_password_change` (the rendered file has the `revoke_active_sessions` hook after a password change; plan 1zi Open 1) | no hook |

**Slice 3: the play, behaviour on a throwaway Debian 13 container** (`ansible-playbook -c local`
inside it, the play's secret and invite tasks only).

| # | Check | Red how |
|---|---|---|
| 3.1 | `play_refuses_without_the_invite_file_or_with_a_wide_secret` | no such check |
| 3.2 | `play_copies_the_smtp_file_0400_to_kratos_and_prints_it_nowhere` (the container's files and the play's output) | no task |
| 3.3 | `invite_replace_never_shows_a_longer_or_partial_list` (a reader loops during 100 replacements) | no task |
| 3.4 | `production_play_refuses_a_certification_host` and the reverse | no marker |
| 3.5 | `host_env_holds_1_day_in_certification_and_2557_in_production` | `pilot.yml:46` fixed |
| 3.6 | `production_stack_has_no_faucet_and_refuses_key_create` (the image under `FBX_ENVIRONMENT=production`: `fbx-exchange key create` refused, `main.rs:87`; the faucet route is observed by the deployed smoke, 5.13, since offline it needs a whole running stack) | red if the phase setting fails to reach the exchange |
| 3.7 | `wipe_leaves_neither_volume_nor_secrets_and_restart_keeps_both` (in the Debian container with Docker: a volume and a state directory, then each path) | no `pilot-wipe.sh` |
| 3.8 | `unmarked_host_with_state_fails_closed_and_the_marker_comes_first` (each host runs Docker: no marker with secrets in `/opt/fbx/state`, no marker with `fbx_postgres`, and no marker with Docker down are each refused with no marker and no `host.env` written; a play that fails while making the secrets leaves the marker, and a production play then refuses that host) | secrets made before the marker; no guard |
| 3.9 | `resolver_answers_no_llmnr_or_mdns_and_restarts_nothing_else` (a Debian 13 container that boots systemd with `systemd-resolved` and a stand-in `fbx-pilot.service`: before the play something listens on 5355; a playbook of `pilot-resolved.yml` with `pilot.yml`'s own handlers writes the drop-in, and then nothing listens on 5355 or 5353, `systemd-resolved` has a new invocation id, and `fbx-pilot` and `docker` keep theirs; a second run is `changed=0` and restarts nothing; `pilot-common.yml` imports the file, and `pilot.yml` and `verifier.yml` hold the same handler, which restarts `systemd-resolved` alone) | no drop-in; a handler that restarts the stack |

**Slice 4: Terraform** (`terraform test` on mock providers, as `tests/records.tftest.hcl`).

| # | Check | Red how |
|---|---|---|
| 4.1 | `test_bucket_locks_one_day_and_does_not_replicate` | no bucket |
| 4.2 | `test_bucket_lifecycle_expires_current_noncurrent_and_markers` | no rules |
| 4.3 | `certification_role_writes_only_the_test_bucket` | no role |
| 4.4 | `pilot_zone_holds_host_dkim_mail_from_dmarc_and_mx` | no zone |
| 4.5 | `ses_user_sends_only_from_no_reply_and_has_no_key_in_state` | no user |
| 4.6 | `ses_bounces_and_complaints_reach_the_alerts_topic` | no topic |
| 4.7 | `both_cross_writes_are_denied` (live, before either journal starts: `simulate-principal-policy` of `s3:PutObject` for each role on the other's buckets, with each bucket policy) | no deny |
| 4.8 | `certification_role_pulls_only_the_pilot_repositories` (mock plan; live: `simulate-principal-policy` of `ecr:BatchGetImage` on the four repositories allowed and on another repository denied) | no ECR grant |
| 4.9 | `each_writer_role_writes_its_own_bucket` (live: `simulate-principal-policy` of `s3:PutObject` and `s3:PutObjectRetention` for `fbx-pilot-cert-writer` on the test bucket and `fbx-pilot-writer` on the primary bucket, with the bucket policy and the writer's keys: `s3:object-lock-mode` `COMPLIANCE`, `s3:object-lock-remaining-retention-days` and the retain-until date of the role's phase (`fbx-pilot-writer`: `RECORD_RETENTION`, 2,555 days; `fbx-pilot-cert-writer`: the test bucket's 1 day, `test_retention_days` in `stack.tf`), `s3:if-none-match` `*`, `aws:SecureTransport` true) | a retention grant under `s3:ObjectCreationOperation` |

**Slice 5: the smoke from outside** (`check/pilot_smoke.py <origin>`, from the build machine).
Only non-destructive checks run here, so the host's final state is green. Each check has a
self-test against a recorded stub host, and a **break**: a change to the pilot host, before testers
are invited, that makes that one check red with the named line, then a restore. The breaks run in
slice 6, one at a time; each restore is followed by a full green run. Number 5.8 is not used: the
destructive abandon check moved to slice 7 (L.1).

| # | Check | Break | Expected red line | Restore |
|---|---|---|---|---|
| 5.1 | `stranger_is_refused_registration` (403 `invite`) | play with `invites_enforced=false` (the invite overlay left out) | `FAIL 5.1: a stranger registered` | replay with the overlay |
| 5.2 | `invited_addresses_register_and_verify_with_the_ses_code` (the run's `a` and `b`) | Kratos's SMTP file with a wrong password | `FAIL 5.2: no code for a within 120 s` | replay with the right file |
| 5.3 | `mail_passes_spf_dkim_and_dmarc` (spike 1's verdict source, matched by message id) | `aws sesv2 put-email-identity-dkim-attributes --email-identity pilot.fbatchex.com --no-signing-enabled` | `FAIL 5.3: dkim verdict FAIL` | the same call with `--signing-enabled`; DKIM `SUCCESS` again |
| 5.4 | `users_enrol_totp_and_sign_in_with_password_and_totp` | play with `totp_enabled=false` in the rendered Kratos file | `FAIL 5.4: no totp method in the settings flow` | replay with TOTP on |
| 5.5 | `a_sells_b_buys_and_both_see_the_fill_and_balances` | play with `FBX_SEAL_INTERVAL_MS=600000` | `FAIL 5.5: no fill in either history within 60 s` | replay with the phase value |
| 5.6 | `kratos_admin_and_inner_ports_are_closed_from_outside` (TCP 4433, 4434, 5432, 8025, 8080, 8081; the 2.5 paths by HTTPS) | a break overlay publishing 4434 on the host and a security-group rule for 4434 from the operator's `/32` only | `FAIL 5.6: 4434 accepts a connection` | remove the overlay and the rule; `describe-security-groups` shows three rules |
| 5.7 | `live_bounds_match_the_plan` (security-group rules: 80, 443, and 22 from one `/32`, and, only when the custody group `fbx-pilot-cert-custody` exists in the exchange's VPC and account, the one rule tcp 9443 from that group alone, section 3 "Host listeners and the custody rule"; host `ss -tlnp` and `docker ps`: only 80, 443, 22 outside loopback, and 9443 on the private address only when that custody rule passed; self-test 5.0p: the planned rule passes, and a second group, another port from the custody group, another group, 9443 from a CIDR, a group rule with no custody group, a 5355 listener, and 9443 on `0.0.0.0` or before the custody rule each fail; self-test 5.0q: while the rule is present, exactly one interface carries the custody group, attached to the instance the custody stack's output `cert_custody_instance_id` names, with the Name tag and profile `fbx-pilot-cert-custody`; zero or two interfaces, an interface on another instance, an unattached or requester-managed one, another Name tag, profile or VPC, and no custody output each fail) | `aws ec2 authorize-security-group-ingress` tcp 8443 from the operator's `/32` | `FAIL 5.7: unexpected rule tcp 8443` | `revoke-security-group-ingress` of that rule |
| 5.9 | `revoked_session_signs_out_and_sign_in_works_again` | `pilot-reset-identity.sh` revoke aimed at `a`'s id while the check watches `b` | `FAIL 5.9: b still signed in after revocation` | rerun with the right id |
| 5.10 | `expired_session_signs_out_and_sign_in_works_again` (lifespan `2m` on the pilot host before testers; wait 150 s) | play with the shared value `24h` | `FAIL 5.10: whoami 200 after 150 s` | replay with `2m`, then back to `24h` before testers |
| 5.11 | `host_pulls_each_image_with_the_certification_role` (on the host: `docker image rm`, then `docker pull` of each digest) | Terraform variable `cert_ecr_pull=false` and apply | `FAIL 5.11: pull of fbx-exchange denied` | variable back, apply; plan exits 0 |
| 5.12 | `the_run_leaves_no_smoke_identity_and_no_smoke_invite` (last, after cleanup) | the cleanup step skipped | `FAIL 5.12: 2 identities of run <id> remain` | `pilot-smoke-cleanup.sh <run id>` |
| 5.13 | `faucet_route_follows_the_phase` (`POST /v1/faucet` with no session: certification answers, not 404; with `--phase production`, against a production host after the cutover, 404) | play with `phase=production` on a fresh host is not possible on this host (marker, 3.4), so the break is the smoke run with `--phase production` against the certification host | `FAIL 5.13: the faucet route answers under production` | run without `--phase` |

**Smoke identities.** Every run is a first registration, so every run repeats green. A run draws a
run id (`<UTC yyyymmddThhmmssZ, lower case>-<8 random hex>`) and uses two fresh addresses,
`smoke-<run id>-a@pilot.fbatchex.com` and `-b@`, which SES may send to in the sandbox because the
domain is a verified identity, and which the receipt rule stores. Both scripts below accept only
addresses matching `^smoke-[0-9]{8}t[0-9]{6}z-[0-9a-f]{8}-[ab]@pilot\.fbatchex\.com$` and exit 1
on any other, so no tester address can match.
Both scripts, and `pilot-reset-identity.sh`, run as root on the host (the play copies them to
`/opt/fbx/deploy/`); the smoke and the operator call them over SSH with `sudo`. `FBX_PROJECT` and
`FBX_INVITES_DIR` point them at a local disposable stack for slice 7. The smoke itself sends
`DELETE /v1/orders` with each run session it still holds before it calls the cleanup, since the
sessions live on the build machine.
- **Start:** `deploy/aws/pilot-smoke-invite.sh add <run id>` writes, over SSH, the host's invite
  list plus the run's two addresses to `invites.new` and renames it over `invites` (1l's pattern).
- **End, pass or fail:** `deploy/aws/pilot-smoke-cleanup.sh <run id>` deletes each run identity through
  `DELETE /admin/identities/<id>` inside the stack (found by `credentials_identifier=<address>`),
  removes the run's addresses from the invite list the same way, and fails unless `GET
  /admin/identities` lists no `smoke-<run id>-` address and the invite file holds none.
  `--sweep` does the same for every run id matching the pattern, for runs that died before cleanup.
- The run's exchange accounts stay on the certification journal with their faucet balances and no
  open orders; nothing else in the journal is touched.
- Check L.4 proves the cleanup refuses tester-like addresses (section 8, slice 7).

The smoke prints no password, code, TOTP seed or cookie, and fails hard on any missing tool.
Offline, `check/pilot_smoke_selftest.py` (5.0, in `check/pilot_deploy.sh`) proves what needs no
deployed host: the run id and address patterns, both scripts' refusals before any call, the
cleanup's allow-list on an invite file, the smoke's parsing of codes, verdicts and `ss` and
security-group listings, and `ses-smtp-password.py` against the `openssl` chain.

**Slice 6: apply and run** (section 7, run by the main session after owner approval).

**Slice 7: identity resets on a local disposable stack** (`check/pilot_identity_local.py`, in CI).
The stack is the same compose files the host merges for identity, as `check/page_e2e.py:10-11`
already runs them, and isolated the way `page_e2e.py:54-61` and `check/kratos_flows.py:577-586`
already isolate theirs. `deploy/compose.yaml:1` fixes `name: fbx`; `-p` overrides it, so every
run uses `-p fbx-test-<run id>` and its volumes are `fbx-test-<run id>_postgres` and `_minio`, not
`fbx_postgres` (pinned: `spikes/18-compose-project-name.txt`). Each run makes its own secrets with
`deploy/make-secrets.sh` in a fresh `mktemp -d`, its own invites directory, and `FBX_PORT=` and
`FBX_MAIL_PORT=` empty so Docker picks free ports. The stack's files are (`deploy/compose.yaml`, `deploy/compose.identity.yaml`, plus
`deploy/compose.invites.yaml` and the page fixture), with a throwaway journal, MinIO and Mailpit,
`FBX_ENVIRONMENT=certification`, and the real `pilot-reset-identity.sh` against its Kratos. The
operator's observation of an account is: read the account id from the key store with the query at
`keys.rs:1185`, make a read key for it with `fbx-exchange key create --account <32 hex> --scope
read` (`crates/fbx-api/src/main.rs:82`, refused only in production, `:87`), and send signed
`GET /v1/orders/open` and `GET /v1/balance` with `check/fbx_request.py` (`http.rs:2331`, `:2323`;
both take a read key, `:5352-5361`, `:5335`). At the end of each run, pass or fail, the stack is
removed with `docker compose -p fbx-test-<run id> … down -v`, the same project name and never
`fbx`, and its secrets and invites directories are removed.

| # | Check | Red how |
|---|---|---|
| L.1 | `abandon_cancels_open_orders_and_the_new_identity_gets_a_new_account` (a user rests one order, runs `abandon`, registers again; the old account is observed as above) | break: `kratos delete identity` without step 1 gives `FAIL L.1: the old account has 1 open order`; without the script, no cancel happens |
| L.2a | `lost_totp_reset_before_the_account_opens_keeps_the_identity` (enrolled user, no session yet so no account; `totp` reset says the identity holds no exchange account; password sign-in; re-enrol a new secret; password plus the new TOTP is `aal2` on the same identity id; its first session opens one account) | without the code the script does not say it read the key store: `FAIL L.2a: the reset did not say the identity holds no account`; a script that refuses every `totp` reset gives `FAIL L.2a: the totp reset exited 1` |
| L.2b | `lost_totp_reset_on_a_funded_account_is_refused_and_points_to_abandon` (enrolled user with faucet funds and a resting order; `totp` reset exits 1 naming the account and `abandon`; the old TOTP device still gives `aal2`; same account id, same balance and the same open order) | without the code the reset removes TOTP and the tester is stranded: `FAIL L.2b: the totp reset of a funded account exited 0` |
| L.3 | `lost_password_reset_keeps_the_same_account_and_balance` (same, with the `password` reset and the kept TOTP device) |
| L.3b | `an_operator_password_reset_signs_out_the_sessions_open_before_it` (a session open before the `password` reset answers 401 after it; plan 1zi) | without the script: `FAIL L.3: sign-in refused` |
| L.4 | `smoke_cleanup_deletes_only_smoke_identities` (on this stack: a tester-like identity and two smoke identities; cleanup by run id and `--sweep`; then `pilot-smoke-cleanup.sh` given `alice@example.test`, `smoke@pilot.fbatchex.com`, `xsmoke-<run id>-a@pilot.fbatchex.com` and `smoke-<run id>-a@other.example`) | without the pattern: `FAIL L.4: the tester-like identity was deleted`, or an argument accepted |
| L.5 | `a_test_run_leaves_the_fbx_projects_volume_alone` (before the run: if `fbx_postgres` exists it is left as it is and only inspected; if not, the check creates `fbx_postgres` with the labels `com.docker.compose.project=fbx` and `com.docker.compose.volume=postgres` as a marker; after the run `docker volume inspect fbx_postgres` must still succeed; the check removes the marker only if it created it) | with `-p` dropped the run is project `fbx` and its `down -v` removes `fbx_postgres`: `FAIL L.5: fbx_postgres gone` |

## 9. Spikes at slice start (plan lines amended from their output)

These need AWS writes or the built stack, so they run at the start of their slice and their saved
output amends this plan.

1. **What the SES-to-S3 object holds** (before slice 5): send one mail to a smoke address and read the
   stored object's headers. If they carry SPF, DKIM and DMARC verdicts, 5.3 reads them there. If
   not, the receipt rule adds an SNS action to a topic with one SQS queue; 5.3 matches the
   notification's `mail.messageId` to the S3 object key and reads `receipt.spfVerdict`,
   `dkimVerdict` and `dmarcVerdict`.
2. **Kratos merges a second `--config`** and reads `courier.smtp.connection_uri` from it (before
   slice 2; local, no AWS). If not, the plan falls back to `COURIER_SMTP_CONNECTION_URI` in a 0600
   env file and the leak check accepts `docker inspect` of Kratos as the one place it appears.
3. **Memory on 2 GiB** (during W8 and the smoke): log `vmstat 1`, `/proc/pressure/memory`,
   `docker stats` and `journalctl -k` for OOM through image pulls, migrations, start, two-user
   registration, mail and the trade. Headroom: peak used at most 75% (1.5 GiB), no swap-in, no OOM.
   Stop: any OOM kill or a peak above 90%: `systemctl stop fbx-pilot`, then the owner decides on
   `t3.medium` (US$15.18 a month more).
4. **Kratos SES SMTP on 587 with STARTTLS** sends, and a bad password gives 535 (needs W2 and W6).
   The first good login is the real proof of `ses-smtp-password.py`. It also confirms the SES
   user's recipient-identity list lets one mail reach a smoke address and one reach a tester.
5. **`browser.py` reads the code from a function** instead of Mailpit with no change to its page
   steps (before slice 5).

## 10. Done when

| # | Claim | Command | Outcome |
|---|---|---|---|
| 1 | Slices 1-4 hold offline | `check/pilot_deploy.sh` | every line `PASS`, exit 0, in CI |
| 2 | Each check fails without its own code | for each slice, revert its code commit and run row 1 or the slice's check | that slice's checks fail by name |
| 3 | The cloud matches the code | `AWS_PROFILE=fbx-pilot deploy/aws/pilot-tf.sh plan -detailed-exitcode` | exit 0 |
| 4 | The host matches the code | `deploy/aws/pilot-play.sh <commit>` twice | second run `changed=0` |
| 5 | The name and certificate work | `curl -sS -o /dev/null -w '%{http_code} %{ssl_verify_result}' https://pilot.fbatchex.com/` | `200 0` |
| 6 | The phase is certification | `ssh … cat /opt/fbx/phase` and the exchange's `FBX_ENVIRONMENT`, `FBX_BACKUP_POSITION`, `FBX_BUCKET` | `certification`, `certification`, `primary`, the test bucket |
| 7 | Cross writes are denied | check 4.7 | every decision `explicitDeny` |
| 8 | Invited humans can use it, every run | `python3 -I check/pilot_smoke.py https://pilot.fbatchex.com` twice in a row | each run: sixteen `PASS` (5.1-5.7, 5.9-5.17; 5.14-5.17 are plan 1zc section 9), exit 0 |
| 9 | The record bucket is untouched | `aws --profile fbx-pilot s3api list-object-versions --bucket fbx-pilot-records-primary-688090942172-us-east-1-an --query 'length(Versions[] \|\| \`[]\`)'` | `0`, as on 2026-11-23 |
| 10 | No secret leaked | `python3 -I check/pilot_secret_paths.py` | every line `PASS` |
| 11 | Memory fits | spike 3's log | under the headroom line, no OOM |
| 12 | Identity resets keep or abandon accounts as stated | `python3 -I check/pilot_identity_local.py` | L.1, L.2a, L.2b, L.3, L.3b, L.4 and L.5 `PASS`, exit 0, in CI; `docker volume ls` shows none of its volumes after |

## 11. Review rounds (Codex)

Round 1 (13 findings, all taken):

| Answer | Where |
|---|---|
| 1 retention per phase | section 3 "Phase settings", check 3.5 |
| 2 cutover | section 4; checks 3.4, 3.6 |
| 3 mail verdicts | section 2 mailbox row; section 9 spike 1; check 5.3 |
| 4 a real trade | check 5.5; two smoke addresses in "Invites" |
| 5 SMTP lifecycle | section 5; check 3.2; Done-when 10 |
| 6 bucket lifecycle | section 3 "Test bucket"; section 7 R4; check 4.2 |
| 7 separate roles | section 3 "Instance role"; check 4.7; W7 |
| 8 rollout gates | section 7 |
| 9 behaviour tests, red alone | slices 2, 3 and 5 |
| 10 live bounds, SSH exception | section 3 "SSH"; checks 5.6, 5.7 |
| 11 memory | section 9 spike 3; section 7 cost; Done-when 11 |
| 12 recovery, sessions | section 3 "Page"; section 6; checks 2.6, 5.9, 5.10, L.1-L.3 |
| 13 evidence | section 1 (kind and evidence columns, corrected lines) |

Round 2 (4 partly fixed, 3 new, all taken):

| Item | Where |
|---|---|
| 5 rest: the raw key file | section 5 steps 1-2 and the leak check |
| 8 rest: rollback order | section 7, the R list (key and delegation before Terraform) |
| 9 rest: a break per smoke check | slice 5 table |
| 12 rest: real session expiry | section 6 "Sessions"; check 5.10; `spikes/14-…` |
| N1 ECR pull for the certification role | section 3 "Instance role"; checks 4.8, 5.11 |
| N2 restart or wipe, never mixed | section 6 "Host state"; R1; check 3.7 |
| N3 abandoned account | section 6 (TOTP and password resets keep the account; abandon cancels first); check L.1 (was 5.8); `spikes/15-…` |

Round 3 (3 new, all taken):

| Item | Where |
|---|---|
| R3-8 the abandon check leaves the deployed smoke | slice 5 (5.8 removed); slice 7 L.1 on a local disposable stack, with the operator observation named by file and line; Done-when 12 |
| R3-9 both resets on an enrolled identity | section 6 (pinned in `spikes/16-kratos-enrolled-totp-recovery.txt`); checks L.2, L.3 |
| R3-10 each rollback step conditional | section 7, rollback table (happened if, undo, gate on absent) |

Round 4, the last (1 partly fixed, 2 new, all taken):

| Item | Where |
|---|---|
| R4-3 rollback never wipes state from before the rollout | section 7, "The rollout record" and R1 |
| R4-4 repeatable smoke identities | section 3 "Invites" and "DNS and mail"; section 8 "Smoke identities"; checks 5.12, L.4; Done-when 8 |
| R4-5 unique project per local run | slice 7 text; check L.5; `spikes/18-compose-project-name.txt` |

## 12. Out of scope

The `BTC/bitcoin-testnet4` rail and deposits (fact 13); deposit and withdrawal screens (1l section
3); daily Kratos backups (1l: before funding; a certification journal is never funded); SES
production access; the verifier, replication checks and production retention (section 4).

## 13. For the owner

1. Pilot origin `https://pilot.fbatchex.com`? Default: yes.
2. SES sandbox with both testers' addresses verified, no production-access request now? Default:
   yes (spike 12).
3. Sender `no-reply@pilot.fbatchex.com` from a delegated zone in the pilot account, not 1l's
   `no-reply@fbatchex.com`? Default: yes; the default account gets one NS record (W3).
4. Invite list at `~/.config/fbx/pilot-invites`, never in the repository, with both testers'
   addresses? Default: yes.
5. A format-1 certification journal with faucet funds only; deposits later? Default: yes.
6. Reuse the name `pilot.fbatchex.com` for the mainnet host after the cutover? Default: yes, with a
   new certificate and the old host gone.
7. The budget is about US$15 over before this stack (section 7). Raise `fbx-pilot-monthly` to
   US$170, or US$185 if spike 3 forces `t3.medium`? Default: US$170; the other choice is to stop
   the node until custody slices 2-4 land.

## 14. Owner rulings and build notes (2026-11-23)

| Item | Ruling or note | Where |
|---|---|---|
| Owner question: the `SendRawEmail` recipient list | keep it as built; spike 4 confirms it | section 3 "DNS and mail"; section 9 spike 4 |
| Owner question: tags of the new resources | mail, DNS and host resources carry `fbx-part=host`, tests first | section 3 "DNS and mail" |
| Owner question: the SMTP key script | build it | section 5; `deploy/aws/ses-smtp-key.sh`, `ses-smtp-password.py`, `check/pilot_secret_paths.py` |
| 3.6's faucet route | it needs a whole running stack, so the deployed smoke observes it | slice 3 row 3.6; slice 5 row 5.13 |
| Break 5.1 | `invites_enforced=false` leaves `compose.invites.yaml` out by a unit drop-in and adds `compose.pilot-open-registration.yaml`, which restates the exchange's environment with `!override`, less the invite setting. `!reset` cannot do it: with Compose v5.8.0, `FBX_REGISTRATION_INVITES: !reset null` drops the key from one file's merge but not after an earlier `!override`, as `compose.pilot.yaml` has (`spikes/20-compose-reset-after-override.txt`). Check 5.1b proves the overlay's environment is the unit's less that one key | `deploy/aws/ansible/pilot-phase.yml` |
| Lost TOTP on a funded account (2026-11-24) | the `aal1` enrolment rule stays and no Rust changes; `totp` resets an identity with no account (L.2a) and refuses one with an account, naming `abandon` (L.2b); funded is read exactly from the key store, so no acknowledgement flag; the page note (2.6) and the runbook say a lost device on an open account means a new account; real money: issue #187. Build or buy: none, a guard on the key-store read `abandon` already makes | section 3 "Page"; section 6; slice 7; `deploy/aws/pilot-reset-identity.sh` |
| Code review round 1 (2026-11-23), 6 findings, all taken | (1) the marker comes before any phase state, and an unmarked host with state fails closed; (2) R4 deletes versions only in buckets W2 journaled as absent before its apply; (3) only a confirmed not-found means absent; (4) R3 undoes only the NS record W3 wrote and restores the prior one; (5) W6 journals its key ids (as SHA-256) and reuses a working one, R2 revokes only those; (6) R4 restores the prior receipt rule set only if `fbx-pilot` is still the active one. Build or buy: searched for a rollback that undoes only what one run made; CloudFormation and CDK rollback cover their own stacks only, and tag-based cleanup (a run id tag) cannot mark an NS record in another account or a bucket that predates the run, so the journal in the existing script stays, hand-rolled | section 3 "Phase marker"; section 7; checks 3.8, B.5-B.9; `spikes/22-aws-cli-absent-answers.txt` |
| Code review round 2 (2026-11-23), 4 findings, all taken | (1) W6 journals an intent with the pre-create key snapshot; an intent with no key line and an unknown new key stops W6 and R2; (2) R4 empties a bucket only if it was absent before W2 and is in this stack's state; (3) every record W3 tries is journaled, and R3 owns any of them; (4) the key id W6 journals comes from this call's own create answer, hashed, never from a listing. Build or buy: as round 1 | section 5 step 1; section 7; checks B.6, B.8, B.10 |
| 5.7 red at rollout p1-20261126 (2026-11-28) | (a) 5.7 accepts exactly plan 1zb's custody rule, tcp 9443 from `fbx-pilot-cert-custody` found by name in the exchange's VPC and account, and only when that group exists; (b) the host is fixed, not the bound: LLMNR and mDNS off by a systemd-resolved drop-in that restarts only `systemd-resolved` | section 3 "Host listeners and the custody rule"; checks 3.9, 5.7, 5.0p; `deploy/aws/ansible/pilot-resolved.yml` |
| Code review of the 5.7 fix, round 1 (2026-11-28, reviewer Opus, Codex out), 2 findings, both taken | (1) a group found by name proves nothing about who carries it: 5.7 also requires exactly one interface carrying the group, attached to the instance the custody stack's output names, with the plan's Name tag and profile; (2) the custody host's LLMNR and mDNS state was spiked on a container image, not its cloud image: plan 1zb's node play now imports the same `pilot-resolved.yml` and enforces it | section 3 "Host listeners and the custody rule"; checks 5.7, 5.0q; plan 1zb N.8 |
| Code review round 3 (2026-11-23), finding 2 still open, part taken | R4 also checks the state's `id` for the bucket and that the bucket is no older than W2's first `begin`; a second actor in the pilot account is outside the threat model (section 7, "The limit of R4's ownership test") | section 7; check B.10 |

# Plan 1zze: the isolated production records, recovery backups and backup-region verifier (slice 27)

Status: plan, 2026-12-23. Class A (records, retention, backups; a wrong apply locks objects for seven
years). This slice builds the offline part only. Nothing here calls AWS. Real provisioning is the
owner's later step, and it is one reviewed command with a preflight that fails closed (section 6).

Specs it serves: plan 1zp sections 3.2 and 3.10 (the real-money instance), spec 1n (records in AWS),
`docs/pilot-runbook.md` rows 1, 6, 9 and 11.

## 1. What changes

The real-money instance gets its own Terraform root module, `deploy/aws/terraform/production`, its
own wrapper `deploy/aws/production-tf.sh`, its own preflight `deploy/aws/production-preflight.py`
and its own state. It lives in its own AWS account, which does not exist yet. The account ID is an
owner input, kept outside the repository like the other owner values, and the module refuses the
pilot's account 688090942172 and the management account 361248982964 for it.

The pilot module `deploy/aws/terraform/pilot` does not change. Its plan stays exactly as it is.

| What | Pilot (unchanged) | Production (this plan) |
| --- | --- | --- |
| Account | 688090942172 | the owner's new account, `production-account-id` in the config directory |
| State | `fbx-pilot/records.tfstate`, `fbx-pilot-tfstate-688090942172`, `fbx-pilot-tflock` | `fbx-production/records.tfstate`, `fbx-production-tfstate-<account>`, `fbx-production-tflock` |
| Records buckets | `fbx-pilot-records-{primary,backup}-688090942172-<region>-an` | `fbx-production-records-{primary,backup}-<account>-<region>-an` |
| Database backup (B1, B2) | `fbx-pilot-database-backup-688090942172-us-west-2-an` | `fbx-production-database-backup-<account>-us-west-2-an` |
| Expiring test bucket | `fbx-pilot-test-records-...` (2-day expiry) | none |
| Roles | `fbx-pilot-{writer,verifier,replication,operator,dlm}` | `fbx-production-{writer,verifier,replication,operator,dlm}` |
| Operator trust | management account with MFA | the production account itself with MFA |
| Disk keys | AWS managed `aws/ebs` | a customer managed key per region, `alias/fbx-production-disk` |
| Hosts (rollout target) | `fbx-pilot-exchange`, `fbx-pilot-verifier` | `fbx-production-exchange`, `fbx-production-verifier` |
| Origin | `pilot.fbatchex.com` | `production_domain`, an owner input that may not be a pilot, staging or certification name |
| Alerts, budget | `fbx-pilot-alerts`, `fbx-pilot-records-monthly` | `fbx-production-alerts`, `fbx-production-records-monthly` |
| Sealing recipients (B2 trust root) | `pilot-recovery-recipients` | `production-recovery-recipients`, sharing no key with the pilot's |
| SSH key | `try-host-ssh.pub` | `production-ssh.pub`, not the pilot's |

## 2. Why a separate account and a separate module

**Account.** Inside one account an administrator can reach every resource. Pilot credentials
(`OrganizationAccountAccessRole` in 688090942172) would then reach production, and no policy in
that account could stop them for sure. A separate account stops pilot credentials, and only if
nothing outside production can become a principal inside it.

**Production is a standalone AWS account (review rounds 1 and 2).** This is a requirement of this
design. Inside an organization the management account can assume a role into a member, close it
(and closing the account is how COMPLIANCE-locked objects are lost before their date: the
reviewer's statement from AWS's Object Lock documentation, cited as such, not verified here), and
reach it through service control policies, service-managed StackSets, delegated administrators and
centralized root access (`sts:AssumeRoot`). No sign-off file can prove any of those is restricted,
so none is accepted. Creating the standalone account is the owner's action; its separate root email
and payment method are his to supply.

Preflight item P12 enforces one exact rule, read-only, at every plan and apply:

- the account belongs to no organization (any answer from `organizations describe-organization`
  but "not in use" refuses);
- the account has no SAML and no OIDC identity provider;
- no role in the account trusts anything outside it: another account, `*`, any federated principal;
  AWS service principals are allowed;
- the caller is not an `OrganizationAccountAccessRole` session, and its role, if it is a role
  session, passes the same trust rule.

What P12 cannot see: a role, provider or membership created after the check; centralized root
access if the account ever joins an organization; anything AWS does on its own behalf. The
follow-up for the first (not built here) is an IAM Access Analyzer external-access analyzer with the
account as its zone of trust, sending findings to the alerts topic (section 12a).

The module's own roles are held to the same rule in `terraform test`
(`every_role_trusts_only_production`). The state bucket and lock table get their own isolation: TLS
only and a deny for other accounts on the bucket, `--expected-bucket-owner` on every bucket call,
deletion protection and point-in-time recovery on the table.

**Module.** The pilot module is live. Turning it into a shared child module would move every
resource address. That needs `moved` blocks against live state with `prevent_destroy` resources,
which is a destructive-migration risk with no gain for the pilot. So production copies the records
and recovery resources it needs. The copy drops what is test-only (the 2-day test bucket, its
certification role, SES, the pilot's DNS zone, invite mail) and adds what production needs (the
account guard, per-region disk keys, deny-other-account statements). The copied values that matter
are asserted in production's own tests, so drift between the two modules shows as a red test.

## 3. Build or buy (searched 2026-12-23)

- **Proving the plan offline:** `terraform test` with mock providers, as the pilot does (spec 1n
  section 7). No hand-rolled plan reader. Spike 2026-12-23 (Terraform 1.9.8): a test file's
  `variables` block wins over `-var` and `-var-file`, and `override_data` refuses `var.` references
  ("Variables may not be used here"). So the tests cannot be re-run on the owner's real values; the
  preflight checks those values itself.
- **Drift after apply:** `terraform plan -detailed-exitcode` through the wrapper (exit 0 = no drift),
  as the pilot's runbook does. No bespoke scanner.
- **Owner inputs:** a JSON tfvars file (`production.tfvars.json`). Terraform reads `*.tfvars.json`
  natively and Python's standard library reads JSON, so the preflight needs no HCL parser. This
  differs from the pilot's HCL `pilot.tfvars` for that reason alone.
- **Policy validation before apply:** IAM Access Analyzer `validate-policy` on the saved plan's
  policies, as the pilot's runbook does (read-only, owner step).
- **Wipe guard:** the existing `pilot-wipe.sh` reads the host's own markers and the instance's
  account from the instance metadata service (IMDSv2, read with `python3`, which the play already
  installs); no new tool.
- **The plan check before apply:** `terraform show -json` of the saved plan, read by a short
  Python script. HashiCorp documents this JSON as the interface for policy checks; no plan parser
  of our own.
- **The preflight:** no existing tool checks these repo-specific inputs (account file, phase
  settings, recipients). It is a short Python script on the standard library and PyYAML, which
  `check/deploy_split.py` needed when this was written.

## 4. Production values the tests pin

- Retention: `record_retention_days` 2555, equal to `fbx_budget::RECORD_RETENTION`; bucket default
  COMPLIANCE 2557 days on both records buckets; writer band 2554 to 2556; the primary policy denies a
  put without COMPLIANCE, under the floor, or with an event hold.
- No lifecycle rule on either records bucket (checked on the dependency graph), versioning Enabled,
  public access blocked, owner-enforced objects, TLS only.
- Replication: one rule, every key, delete markers replicated, STANDARD, Replication Time Control
  Enabled at 15 minutes with metrics at 15 minutes, to the backup bucket in the backup region.
- B1 and B2: the database backup bucket in the backup region, COMPLIANCE 35 days, noncurrent versions
  removed after 40 days, never a current object; the writer may put, get, list and add delete markers
  only; WAL-age (300 s), full-age (8 days) and disk-exhaustion (12 h) alarms treat silence as
  breaching once armed (section 6b). B2 is the same bucket's `secrets/` prefix (plan 1zp 3.2). The
  production recipients file is checked by P8, but no code path reads it yet: the production host
  play (a later slice) passes it to `seal-secrets.sh`; today `pilot-play.sh` passes the pilot's.
- B3: daily Data Lifecycle Manager snapshots of volumes tagged `fbx-backup=daily`, keep 7; the
  exchange root disk carries the tag and is encrypted with the production disk key.
- `FBX_BACKUP_POSITION=verifier`, `FBX_ENVIRONMENT=production`, `FBX_RETENTION_DAYS=2557` and the
  primary records bucket come from the existing production phase in
  `deploy/aws/ansible/pilot-phase.yml` (about line 93), and production adds no archive expiry (line 44).
  The preflight refuses any other value.
- Isolation: the account variable refuses 688090942172 and 361248982964; a caller identity of either
  fails the plan; every role trusts only production principals or an AWS service (the S3
  replication trust is bound to the production account and the primary bucket; the EC2 and DLM
  trusts carry no condition and rely on `iam:PassRole` staying inside the account); every policy
  names no `fbx-pilot` resource and no pilot or management account;
  every bucket policy and key policy denies callers of other accounts; the disk keys deny their own
  deletion and disabling.

## 5. The verifier: what this module wires, and where it is specified

The verifier binary, its signed checkpoint and its deployment are specified in plan 1zzd
(`specs/001zzd-verifier.md`, in review on branch `q/verifier-spec`), not here. This module wires
only what that plan's deployment (its D9) needs from the account: the read-only role
`fbx-production-verifier`, its instance profile, and the host in the backup region behind
`verifier_host` (default false). `deploy/aws/ansible/verifier.yml` is unchanged. Until plan 1zzd
deploys the verifier, the production exchange runs with `FBX_BACKUP_POSITION=verifier` and no
verifier, so no position is published and every custody gate stays closed.

**The role follows plan 1zzd's IAM table** (its section on deployment), with production names:
object reads of the backup bucket; list and lock metadata of the primary for the hourly audit,
never `s3:GetObject` there (D1: the position path reads the backup only);
`cloudwatch:PutMetricData` in `FBX/Verifier` alone; explicit denies on `ssm:*`,
`secretsmanager:*`, `kms:Decrypt`, the database-backup bucket and every S3 write; and image pulls
from the production `fbx-exchange` repository, which plan 1zzd's verifier runs.

**Network (plan 1zzd D14).** This module uses each region's default VPC, as the pilot does. AWS
makes every default VPC `172.31.0.0/16`, in every account and region, so the production account's
two default VPCs overlap as the pilot's do and cannot be peered. Peering would need dedicated VPCs
with distinct ranges, as spec 1p slice 9d plans for the pilot (`10.81.0.0/16`, `10.82.0.0/16`);
this module builds none. Until a slice does, plan 1zzd's D14 path applies to production too: the
verifier reaches the exchange's verifier listener on its Elastic IP, admitted by a security group
rule from the verifier's Elastic IP /32 alone, with mutual TLS. That rule belongs to plan 1zzd's
deployment slice and is not in this module.

**One account.** Plan 1zzd D10 accepts the exchange and the verifier sharing one account as a pilot
risk. Production does not carry it: the real-money instance has its own account, separate from the
pilot's; whether the verifier later gets a third account of its own is plan 1zzd's Q7.

## 6. The owner's command and its preflight

Prepared once by the owner, outside the repository, in `$HOME/.config/fbx`: `production-account-id`,
`production.tfvars.json` (0600), `production-ssh.pub`, `production-operator-cidr`,
`production-recovery-recipients`. The state bucket and lock table: `bash deploy/aws/production-state-bucket.sh`, which refuses the
same endpoint settings as the wrapper, from the same script, `deploy/aws/production-endpoints.sh`
(review round 4).

The apply, from a clean checkout of a commit whose CI is green:

```bash
AWS_PROFILE=fbx-production bash deploy/aws/production-tf.sh plan -detailed-exitcode
AWS_PROFILE=fbx-production bash deploy/aws/production-tf.sh show
AWS_PROFILE=fbx-production bash deploy/aws/production-tf.sh apply
```

**What the wrapper and the preflight are (review round 2).** They are guard-rails against operator
mistakes, stale inputs and drift. They do not defend against someone who controls the operator
machine: that person can run `terraform` directly, edit the scripts, or fake any answer the
scripts read. Nothing below claims more.

`production-tf.sh` is an allowlist (review round 1, findings 3 and 5). It accepts exactly
`plan`, `plan -detailed-exitcode`, `apply`, `show`, `show -json`, `output`, `output -json` and
`output -raw <name>`, and refuses everything else: `-var`, `-var-file`, `-target`, `-replace`,
`-destroy` in every spelling, `-lock`, `-refresh`. It refuses to run when `TF_CLI_ARGS`,
`TF_CLI_ARGS_*`, `TF_WORKSPACE`, any `TF_VAR_*`, `TF_CLI_CONFIG_FILE`, any `AWS_ENDPOINT_URL*` or
the S3 backend's deprecated `AWS_S3_ENDPOINT`, `AWS_STS_ENDPOINT`, `AWS_IAM_ENDPOINT` or
`AWS_DYNAMODB_ENDPOINT` (still documented for Terraform 1.9; review round 4) is set, when the AWS shared config or credentials file the tools will read (`AWS_CONFIG_FILE` or
`~/.aws/config`, `AWS_SHARED_CREDENTIALS_FILE` or `~/.aws/credentials`) holds any `endpoint_url` or
any `[services ...]` section (review round 3), when the operator's `~/.terraformrc` or `~/terraform.rc` has a `provider_installation`
block (`dev_overrides` or a filesystem mirror would swap the provider), or when the module folder holds a
`*.tfvars`, `*.tfvars.json` or `*override.tf*` file. It passes its own values (`production_account`,
`operator_cidr`, `ssh_public_key`) as `-var` after `-var-file`, so nothing outranks them. It
refuses any caller account but the production account before any other call, then runs the
preflight before `init`, `plan` and `apply`.

**Plan provenance.** `plan` runs Terraform and then the wrapper itself writes
`production.plan.provenance.json` beside the plan. The record binds the plan to the commit, the
module tree's git hash, the checkout's real path, the account, the sha256 of each operator input the
wrapper reads (`production.tfvars.json`, `production-operator-cidr`, `production-ssh.pub`) and the
plan file's sha256 (review round 3). Before the preflight, `plan` copies the three inputs into a
private snapshot (`production.plan.inputs/`); Terraform plans from the snapshot, and after the plan
the wrapper hashes the live files again and writes no record, and keeps no plan, if any differs from
the snapshot (review round 4). The record holds the snapshot's hashes, so a file edited while
planning can never be recorded in a form the plan was not made from. `production-plan-check.py` never writes a record; it only reads
one. This binds the plan to the run that made it against stale or swapped files, not against an
operator who writes a record by hand (see the scope above). `apply` refuses unless the record
matches the current clean checkout, the module tree, the caller account and the plan file. It then
reads the plan with `terraform show -json` and judges each resource change against THIS checkout:

- every changed address must be declared in the module's `.tf` files (resource and data blocks,
  parsed from the files, not from the plan's own configuration block); its index is ignored;
- create, read and no-op are accepted;
- an update is accepted only if every attribute it changes is listed for that address in
  `deploy/aws/terraform/production/updates-allowed.json`, committed beside the module. The first
  entries are the alarm-arming attributes (`actions_enabled`, `treat_missing_data`); any other update
  needs a reviewed pull request that adds its pair;
- a delete or a replace is never accepted.

Code review stays the real control for what a create does: a new `aws_s3_bucket_policy` or
replication configuration on an existing bucket replaces the old one, and the check cannot tell.

**A resource left tainted by a partial first apply** plans as a replace, which the wrapper never
applies. That is a stop line: record the plan, open an issue, and a reviewer and the owner decide.
If they agree the resource is intact, the owner runs `terraform untaint <address>` once, by hand,
recorded with the evidence, and plans again through the wrapper.

The preflight, each item failing closed (exit 1, naming the item):

| Item | Refuses |
| --- | --- |
| P1 | a missing or non-12-digit `production-account-id` |
| P2 | the pilot or the management account as the production account |
| P3 | a caller account other than the production account |
| P4 | a missing `production.tfvars.json`, one readable by group or others, not an object, with an unknown key (regions and instance types are not owner inputs: `database-backup-metrics.sh` pins us-east-1 and the AMIs are per architecture), or without `budget_email`, `budget_usd`, `exchange_ami`, `production_domain`, `alert_subscription` |
| P5 | a `production_domain` that is the pilot's, under it, the certification host's, or a staging name |
| P6 | a missing or malformed `production-ssh.pub`, the pilot's `try-host-ssh.pub`, or a pilot key file it cannot read to compare |
| P7 | a `production-operator-cidr` that is not one IPv4 /32 |
| P8 | missing or invalid `production-recovery-recipients`, one sharing a key with `pilot-recovery-recipients`, or a pilot recipients file it cannot read to compare |
| P9 | a production phase in `pilot-phase.yml` other than environment production, retention 2557, `backup_position` verifier and the primary records bucket, or production settings that set an archive expiry |
| P10 | a checkout with changes, or any file in the module folder that git ignores, other than `.terraform/` (a `terraform.tfvars` or `*.auto.tfvars` would load by itself) |
| P11 | an exchange host metadata hop limit other than 1 or 2; 2 without the #496 guard in the exchange play in the exact form of section 6a; a verifier host hop limit other than 1 |
| P12 | organization membership (any); a SAML or OIDC identity provider in the account; any role trusting anything outside the account, a federated principal included; a caller session of `OrganizationAccountAccessRole` or of a role failing that rule (section 2) |

## 6a. Instance metadata hop limit (issue #496)

A security audit (issue #496) found that with hop limit 2 any container on a bridge network can
reach the instance metadata endpoint and take the host's role, the internet-facing identity
container included (it sits on `fbx_mail-out`, a bridge that is not internal). Decision for
production:

- **Exchange host: 2, under a precondition.** Containers that use the instance role from bridge
  networks: `exchange` and `install` (records buckets; `deploy/aws/compose.pilot.yaml` gives them
  `AWS_REGION` and no keys) and `postgres` (pgBackRest, `PGBACKREST_REPO1_S3_KEY_TYPE: auto`,
  `deploy/aws/compose.pilot-backup.yaml`); and two
  `aws-cli` containers on `docker0`: `database-backup-metrics.sh:52` (puts the backup metrics) and
  `pgbackrest-pass-guard.sh:9` (lists the backup bucket). A reply from the metadata endpoint to a
  bridged container crosses two hops, so 1 would stop records, backups and their alarms.
- **The route is unverified (review round 3).** This plan does not know which Docker network carries
  the records writer's metadata traffic. `exchange` runs in the `net` service's namespace, which sits
  on `fbx_clock`, `fbx_default` and the internal `fbx_identity-admin`; a reviewer believes Docker
  before 28 takes the default route from the non-internal network whose name sorts first
  (`fbx_clock`), which would make the canonical `! -i fbx-default` rule cut the exchange off from
  its role. #496 must read `ip route` in the exchange container on the pilot, and its test row must
  probe from the exchange's own network namespace. Until then the canonical tasks below are
  provisional: #496 may change the exempt interface, and the spec changes with it.
- **The constraints this puts on #496's fix (issue #496's job, recorded here).** The rule drops
  traffic to 169.254.169.254 from every Docker network except the stack's `default` one, so the two
  `aws-cli` runs must move to host networking (`--network host`, as `seal-secrets.sh` does) or be
  exempted, or the backup alarms breach and the play's pass guard fails; and the exempt bridge's
  name must be pinned in Compose (`com.docker.network.bridge.name: fbx-default` on the `default`
  network), since the rule names it.
- **What P11 accepts (review round 2).** P11 does not judge a firewall by reading YAML cleverly. It
  accepts the work only when all three hold:
  1. the production play (`pilot.yml` and the files it imports, outside any block that adds
     keys) contains tasks equal, key for key after YAML parsing, to the canonical tasks below: any
     extra, missing or different key refuses, which rules out protocol, port, source, interface,
     tags, delegation and loop variants in one rule. The rule task uses `action: insert`, so it lands
     before Docker's `RETURN`;
  2. the persistence and verification tasks equal their canonical forms the same way;
  3. `check/pilot_play.py` holds the named row
     `the_metadata_guard_lets_only_the_exempt_network_reach_the_endpoint`, which on the test host with
     the stand-in metadata service proves the exempt network reaches the endpoint and every other
     network does not; the verification task runs the same probe on the real host.
  P11 checks that the row is a `check(...)` call with that name inside `main()` or a function
  `main()` calls; it does not run the row. CI runs `check/pilot_play.py`, so a failing row fails CI.
  The canonical tasks must sit in a play with no `check_mode`, no `tags` (review round 3) and no
  `ignore_errors` (review round 4). None of
  this exists on main, so P11 fails today, by design.

**Canonical #496 tasks (P11 compares the play with these, key for key).**

```yaml
- name: "The #496 metadata rule: no Docker network but fbx-default reaches the instance metadata endpoint"
  ansible.builtin.iptables:
    chain: DOCKER-USER
    action: insert
    in_interface: "!fbx-default"
    destination: 169.254.169.254/32
    jump: DROP
- name: "The #496 metadata rule survives a reboot"
  community.general.iptables_state:
    state: saved
    path: /etc/iptables/rules.v4
- name: "The #496 metadata guard holds on every Docker network but the exempt one"
  ansible.builtin.command:
    argv: [/opt/fbx/deploy/imds-guard-check.sh]
  changed_when: false
```

The names are quoted: ` #496` in a plain YAML scalar starts a comment. `rules.v4` is restored at
boot only with `netfilter-persistent` installed, which #496's play must also do.

- **Residual risk the rule cannot remove.** In the deployed stack `compose.cert.yaml` (lines 31 and
  45) puts both `exchange` and `front` (Caddy, internet-facing) in the `net` service's namespace
  (`network_mode: service:net`), and `net` sits on `default`. So Caddy is inside the exempt network
  and code execution in it still reaches the role. Ways out, for the owner: a token-checked
  credential endpoint mounted only into the role's users; Caddy on its own network; or split roles.
- **Verifier host: 1.** Nothing runs there yet. If plan 1zzd's container needs the role from a
  bridge network, that slice sets 2 under the same precondition, and P11 is widened then.

Terraform pins both (`local.exchange_metadata_hops`, `local.verifier_metadata_hops` in
`hosts.tf`); the tests assert each host takes its local, and P11 reads those locals offline, as
`pilot-inputs.yml` reads `test_expiry_days` from `stack.tf`.

## 6b. Alerts and paging (review rounds 1 and 2)

The owner's rule (2026-12-16): alarms go to the agent first, and to the owner only past 5 minutes in
production. Paging is slice 28's. This module hands it:

- the topics `fbx-production-alerts` (primary region) and `fbx-production-alerts-backup-region`
  (backup region), as outputs; every alarm publishes to one of them, and both exist in the module;
- `alert_subscription`, a variable with no default: `null` (no subscription) or one `https`, `sqs`
  or `lambda` endpoint that slice 28 sets, subscribed to both topics. Email is refused, so the
  owner's address is never the first target. The variable is sensitive;
- `alarms_armed` (default false): while false every alarm treats missing data as missing and has its
  actions off, so before any data exists each alarm sits in INSUFFICIENT_DATA, never ALARM, and
  nothing pages. Arming changes only `actions_enabled` and `treat_missing_data`, which
  `updates-allowed.json` lists, so slice 28 arms them through the wrapper;
- **custody cannot open with the alarms silent (review round 2):** `verifier_host = true`, the switch
  that lets the verifier publish positions and so opens custody, is refused unless `alarms_armed` is
  true and `alert_subscription` is set (plan 1zp 3.10: "the freshness alarm in place ... before the
  first deposit"). Set is not confirmed: an `https` endpoint that never confirms its subscription
  leaves both topics reaching no one. Slice 28 must prove the subscription is confirmed before
  `verifier_host` is turned on (review round 3; not built here).

The S3 replication events `OperationFailedReplication` and `OperationMissedThreshold` go to
`fbx-production-alerts`, as spec 1n section 4 names them the primary page for a failed copy; with
no subscriber until slice 28 they reach no one. The owner's address appears only as `budget_email`
(sensitive) for the budget's mails. The budget counts the whole account: production holds nothing
else, and a tag filter would read $0 in a new account until the tag is activated.

## 6c. A partial signal for B1 loss (review rounds 1 and 2)

The writer can add delete markers to B1 objects (pgBackRest's expiry needs that) and puts the backup
freshness metrics itself, so a stolen writer credential could hide B1's loss for the 40 days until
lifecycle removes the noncurrent versions. The signal built here: S3 itself publishes every
`s3:ObjectRemoved:DeleteMarkerCreated` event on the B1 bucket to the backup-region topic
`fbx-production-database-backup-events`, and an alarm on that topic's `NumberOfMessagesPublished`
(namespace `AWS/SNS`, which no role can write) fires above 20,000 in an hour.

**What it does not detect (review round 2):** a slow deletion (under 20,000 markers an hour; B1
holds about 50,000 objects, so a few hours of paced marking clears it), a targeted deletion (the
newest full backup and the WAL since it are far fewer than 20,000 objects), and an overwrite (a
`PutObject` over an object makes no delete marker). It is a partial signal, not a defence. The
threshold is an unmeasured estimate (pgBackRest's weekly expiry removes about a week of WAL at one
object a minute, about 10,080, plus one full backup's files). The follow-up, not built here, is an
independent B1 check that does not depend on the writer: for example, the verifier host's role
listing B1 and checking the newest full backup and WAL continuity (section 12a).

## 7. The wipe never reaches production

`pilot-wipe.sh` acts only on a host that proves it is the pilot's certification host (review
round 1, finding 2). Before it stops anything it requires all of: `/opt/fbx/phase` a regular file
(not a symlink) holding exactly `certification`; `/opt/fbx/host.env` a regular file with exactly one
`FBX_ENVIRONMENT=certification` line; and the instance's account, read through IMDSv2 with every
proxy ignored
(`instance-identity/document`), equal to 688090942172. Any other case refuses and names what is
missing: a missing, empty, unreadable or wrong-case marker, a symlink, no answer from the metadata
service, or another account. The play no longer tells an operator to wipe an unmarked host
(`pilot-inputs.yml`); an unmarked pilot host is marked first, as the runbook says. A production host is replaced and restored (plan 1zp 3.4), never wiped. The
rollout that calls the wipe (`pilot-rollout.sh` R1) already refuses any account but the pilot's, and
production has no test bucket and no lifecycle rule on its records.

## 8. Cost of the apply (owner must approve before it runs)

Rates as in spec 1n section 5 (AWS pricing pages, 2026-11-16) and AWS KMS pricing
(https://aws.amazon.com/kms/pricing/, $1 per key-month, $0.03 per 10,000 requests), 720 hours:

| Item | Rate | Per 30 days |
| --- | --- | ---: |
| Exchange `t3.small` | $0.0208 × 720 | $14.98 |
| Exchange 20 GB gp3 | $0.08 × 20 | $1.60 |
| Exchange public IPv4 | $0.005 × 720 | $3.60 |
| Six alarms | $0.10 each | $0.60 |
| Replication metrics, one rule | four at $0.30 | $1.20 |
| Backup custom metrics | three at $0.30 | $0.90 |
| Two disk keys | $1.00 each | $2.00 |
| B1 + B2 storage, requests, transfer (plan 1zp 3.3) | | $0.50 |
| B3 snapshots (plan 1zp 3.2) | | $0.45 |
| Fixed, `verifier_host` false | | $25.83 |
| Records storage, requests, transfer, RTC, first month (spec 1n: $28.46 - $21.58) | | $6.88 |
| First month, `verifier_host` false | | $32.71 |
| Verifier host `t4g.small`, disk, IPv4 (spec 1n) | $12.10 + $1.60 + $3.60 | $17.30 |
| First month, `verifier_host` true, before verifier reads (spec 1n: $6.58 more) | | $50.01 |

Review round 1 adds one alarm (the B1 delete-marker alarm, section 6c, $0.10) and removes the
budget's tag filter (no cost change). Six alarms: $0.60.

Derivation: `python3 -c 'f=14.98+1.60+3.60+0.60+1.20+0.90+2.00+0.50+0.45; print(round(f,2), round(f+28.46-21.58,2), round(f+28.46-21.58+17.30,2))'`
prints `25.83 32.71 50.01`.

Left out of the table (small, or unknowable before traffic): ECR storage (about $0.03 a month per
deployed commit), internet egress, `PutMetricData` requests, T3 Unlimited surplus credits, SNS
publishes past the free tier, and the KMS rotation surcharge (about $1 a key-month more after each
of a key's first two rotations; the year-seven figure omits it). Recheck each rate on the pricing pages before applying. Year seven grows
with retained records as spec 1n section 5 shows (about $169.69 a month of storage alone).

## 9. Tests first, then code, and wrong builds

Tests (own commit, red without the code): `deploy/aws/terraform/production/tests/*.tftest.hcl`,
`deploy/aws/terraform/production/guards/kept.tftest.hcl`, `check/production_deploy.sh` (module,
graph, providers, wrapper on fake tools), `check/production_preflight_selftest.py` (a valid control,
then one wrong setting at a time), `check/pilot_play.py` check 3.10 (the wipe on the production
play's host), and `check/runbook_tfvars.py`'s production entry. `check/pilot_deploy.sh infra` runs
the first four.

Measured 2026-12-23 on gurjar: each row planted alone into a copy of the module (or the
preflight's control), the named test file run with `terraform test -filter`; every plant exits 1.

| Guard removed or value planted | Goes red (measured) |
| --- | --- |
| records default retention 2556 | `records_buckets_lock_in_compliance_for_2557_days` |
| primary records lock GOVERNANCE | `records_buckets_lock_in_compliance_for_2557_days` |
| `record_retention_days` 2556 | that, `the_writer_band_is_one_day_around_the_rule`, `the_primary_takes_only_seven_year_compliance_locks_and_new_keys` |
| primary versioning Suspended | `records_buckets_are_versioned_private_and_owner_enforced` |
| replication time control Disabled | `replication_copies_every_key_with_rtc_in_15_minutes` |
| replication at 30 minutes | that, `replication_failure_and_latency_report_to_the_production_topic` |
| delete marker replication Disabled | `replication_copies_every_key_with_rtc_in_15_minutes` |
| a lifecycle rule on the primary records bucket | PD.2 (`check/production_deploy.sh`): "a lifecycle rule acts on a production records bucket" |
| the exchange disk without the production key | PD.2: the graph lacks `aws_instance.exchange -> aws_kms_key.disk_primary` |
| database backup lock 30 days | `database_backup_bucket_is_locked_35_days_in_the_backup_region`, `database_backup_lifecycle_removes_only_noncurrent_versions` |
| a current-object expiry on the database backup | `database_backup_lifecycle_removes_only_noncurrent_versions` |
| DLM keeps 6 | `daily_snapshots_keep_seven_of_the_encrypted_exchange_disk` |
| exchange root disk untagged | `daily_snapshots_keep_seven_of_the_encrypted_exchange_disk` |
| pilot account accepted as production | `the_pilot_account_is_refused_as_production` |
| management account accepted as production | `the_management_account_is_refused_as_production` |
| caller postcondition weakened to any account | `pilot_credentials_fail_the_plan` |
| primary bucket policy without the other-account deny | `every_bucket_policy_denies_other_accounts` |
| disk key policy without the other-account deny | `each_disk_key_denies_other_accounts_and_its_own_deletion` |
| disk key policy without the deletion deny | `each_disk_key_denies_other_accounts_and_its_own_deletion` |
| operator trusting the management account | `every_role_trusts_only_production`, `no_policy_names_the_pilot`, `the_operator_trusts_production_mfa_sign_ins_alone` |
| writer policy naming the pilot's test bucket | `no_policy_names_the_pilot` |
| each preflight item | its own planted case in `check/production_preflight_selftest.py` (PF.1) |
| verifier role allowed `s3:GetObject` on the primary | `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary` |
| verifier role without its SSM and Secrets Manager deny | `the_verifier_role_denies_ssm_secrets_and_the_database_backup_bucket` |
| verifier role allowed, not denied, the database-backup bucket | that, and `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary` |
| exchange hop limit 3 | `each_host_takes_its_metadata_hop_limit`, and P11 in the preflight selftest |
| verifier hop limit 2 | `each_host_takes_its_metadata_hop_limit`, and P11 in the preflight selftest |
| hop limit 2 without the #496 guard task, or a guard that drops nothing | P11 in `check/production_preflight_selftest.py` (hop limit 1 with no guard passes) |
| the wipe's phase and environment checks | `check/pilot_play.py` 3.10 (the tests-only commit's `pilot-wipe.sh` wipes the production play's host) |

Review round 1, measured 2026-12-23 the same way; every plant exits 1. Module plants run the named
test file; wrapper plants run `check/production_deploy.sh`'s wrapper section; preflight plants run
the preflight selftest; wipe plants run the stand-in host of check 3.10 (locally in an unprivileged
namespace with a stand-in metadata service, and for real in `check/pilot_play.py`).

| Guard removed or value planted | Goes red (measured) |
| --- | --- |
| an alarm breaching on silence while unarmed | `unarmed_alarms_sit_in_insufficient_data_and_page_nothing` |
| email accepted as the alert subscription | `an_email_alert_subscription_is_refused` |
| the budget's tag filter back | `the_records_have_their_own_production_budget` |
| a records bucket policy without its lifecycle deny | `no_records_bucket_takes_a_lifecycle_rule_by_policy` |
| termination protection off, or the disk deleted on termination | `daily_snapshots_keep_seven_of_the_encrypted_exchange_disk` |
| the B1 delete-marker alarm at 200,000, or the event not reported | `s3_reports_every_b1_delete_marker_to_an_alarm_the_writer_cannot_feed` |
| the replication trust without its source ARN | `every_role_trusts_only_production` |
| the wrapper's environment refusal removed | PD.6 |
| any second `plan` argument accepted | PD.6 |
| module-folder tfvars allowed | PD.6 |
| the provenance check skipped | PD.7 |
| the plan-action check skipped | PD.7 |
| P12 not judged | PF.1 |
| P11 ignoring `when` and `check_mode` | PF.1 |
| P10 blind to ignored files | PF.1 |
| P6 passing with no pilot key to compare | PF.1 |
| the wipe's account check removed | the "another account" case wipes the host |
| the wipe's symlink check removed | the symlink-to-certification case wipes the host |
| the wipe's missing-marker reason removed | the "both markers missing" case wipes the host |

The verification task's name contains ` #496`, which YAML reads as a comment in a plain scalar, so
#496's task must quote it: `name: "The #496 metadata guard holds on every Docker network but the
exempt one"`.

Review round 2, measured 2026-12-23 the same way; every plant exits 1.

| Guard removed or value planted | Goes red (measured) |
| --- | --- |
| `verifier_host` allowed with the alarms unarmed | `custody_cannot_open_with_the_alarms_unarmed` |
| the backup-region topic left unsubscribed | `the_alerts_go_to_the_agent_endpoint_slice_28_sets` |
| the S3 replication-failure event dropped | `s3_reports_failed_and_late_replication_to_the_alerts_topic` |
| the wrapper accepting `TF_CLI_CONFIG_FILE` and `AWS_ENDPOINT_URL*` | PD.6 |
| the wrapper ignoring `provider_installation` | PD.6 |
| the checker trusting the plan's own configuration block | PD.7 |
| the checker accepting any update | PD.7 |
| the checker writing a record when asked | PD.7 |
| P12 accepting organization membership | PF.1 |
| P12 ignoring identity providers | PF.1 |
| P12 accepting federated trusts | PF.1 |
| P11 comparing only task names | PF.1 |
| P11 skipping the `check/pilot_play.py` row | PF.1 |
| the wipe's metadata read honouring proxies | a proxy claiming the pilot account makes another account's certification-marked host wipe (local stand-in); check 3.10's proxy case refuses with the fix |

Review round 3, measured 2026-12-23 the same way; every plant exits 1.

| Guard removed | Goes red (measured) |
| --- | --- |
| shared-config endpoint refusal | PD.6 |
| `TF_CLI_CONFIG_FILE=/dev/null` for Terraform | PD.6 |
| `init -lockfile=readonly` | PD.6 |
| the checker comparing the operator input hashes | PD.7 |
| the checker comparing the checkout's real path | PD.7 |
| P11's play-level `check_mode` and `tags` refusal | PF.1 |
| P11's "row runs from `main()`" requirement | PF.1 |

Review round 4, measured 2026-12-24 the same way (PD.5 to PD.8 and PF.1 on a copy of the commit);
the control passes and every plant below exits 1.

| Guard removed | Goes red (measured) |
| --- | --- |
| the after-plan comparison of the live inputs with the snapshot | PD.7 (an input changed while planning is accepted) |
| planning from the live tfvars instead of the snapshot | PD.6 |
| removing the snapshot after the plan | PD.7 |
| the state-bucket script's call to `production-endpoints.sh` | PD.8 |
| the deprecated `AWS_S3_ENDPOINT`, `AWS_STS_ENDPOINT`, `AWS_IAM_ENDPOINT`, `AWS_DYNAMODB_ENDPOINT` refusal | PD.6 |
| P11's play-level `ignore_errors` refusal | PF.1 |

Hashing the live files instead of the snapshot for the record stays green, as expected: once the
comparison holds, the two are the same bytes, so it is not a separate guard.

## 10. What only an owner-authorised AWS run can prove

A real plan's resource count and Access Analyzer findings; that pilot and management credentials are
refused by `allowed_account_ids` (a mock provider never checks it); Object Lock and replication on a
real object; the KMS key policies at EC2 launch and DLM snapshot time; the alarms in a quiet hour;
the verifier gates (plan 1zzd); and that the production account is standalone, in no organization
(section 2; P12 reads it, but only the owner's account creation makes it so).

## 11. For the owner

Recorded here, not decided here:

1. Creating the production AWS account is the owner's action. It must be a standalone account, in no
   organization (section 2); its root email and payment method are his to supply.
2. The monthly figure in section 8 is shown to the owner before any apply: about $25.83 a month
   fixed, $32.71 in the first month, and $50.01 in the first month with the verifier host on.
3. The front container's residual reach to the instance role on the exchange host (section 6a).
4. The operator role trusts production sign-ins with MFA, so the owner's sign-in (an IAM user with
   MFA, since a standalone account has no IAM Identity Center) must carry MFA.

## 12. Review round 1 (Codex and Opus, 2026-12-23)

| Finding | Disposition |
| --- | --- |
| Codex P1-1, Opus P1-1: management credentials become production administrators | Fixed in round 1 with a sign-off path, which round 2 removed: P12 now refuses any organization membership, identity provider or outside trust (section 2); state bucket and table isolation; PD.5 renamed to what it tests |
| Codex P1-2, Opus P3-3: the wipe fails open with no markers | Fixed: affirmative identity (both markers regular files saying certification, IMDS account the pilot's); the play's message changed; runbook says how to mark a host; check 3.10 variants |
| Codex P2-3, Opus P2-1: `-var`, `-destroy=true`, `--var-file`, `TF_CLI_ARGS*`, `TF_WORKSPACE`, ignored tfvars override the checked values | Fixed: allowlist wrapper, refused environment, refused module-folder files, owner values as last `-var`, P10 sees ignored files |
| Codex P2-5, Opus P2-1.4: apply does not establish plan provenance | Fixed: provenance record checked at apply, and the plan's actions read from `terraform show -json` |
| Codex P2-4, Opus P2-2: P11 passes on words | Fixed: P11 parses the structure of section 6a, walking blocks |
| Opus P3-1: #496 as specified breaks the backup `aws-cli` runs | Fixed in the spec: section 6a records the constraint on #496 |
| Opus P3-2: wrong mechanism in the residual-risk text | Fixed: `compose.cert.yaml` `service:net` |
| Opus P3-4: B1 loss hidden by a stolen writer | Partial (lowered in round 2): section 6c's delete-marker alarm misses slow, targeted and overwrite losses; follow-up in section 12a |
| Opus P3-5: `prevent_destroy` gaps; records policies allow lifecycle changes | Fixed for the B1 policy and public access block, the exchange Elastic IP and the DLM policy; both records bucket policies deny `s3:PutLifecycleConfiguration`. Not denied: `s3:PutReplicationConfiguration`, because Terraform itself must put the replication rule after the policy exists; P12 and `prevent_destroy` cover it |
| Opus P3-6: termination deletes the live database | Fixed: `disable_api_termination`, root disk `delete_on_termination = false` |
| Opus P3-7: state bucket unguarded | Fixed: section 2's state isolation |
| Opus P3-8, decision 5: alerts page the owner directly; red from the first apply; per-object mail | Fixed: section 6b |
| Opus P3-9: budget tag filter reads zero | Fixed: filter dropped |
| Opus P3-10: plan prints the owner's address | Fixed: `budget_email` and `alert_subscription` are sensitive |
| Opus P3-11: preflight passes when a comparison file is unreadable or missing | Fixed: P6 and P8 fail when the pilot file cannot be read |
| Opus P3-12: regions and instance types unpinned | Fixed: no longer owner inputs (P4) |
| Opus P3-13: runbook row 11's cross-account simulation proves nothing | Fixed: the runbook simulates with the bucket policy and a pilot caller and requires `explicitDeny` naming `DenyOtherAccounts`, then a real call whose message says explicit deny in a resource-based policy |
| Opus P3-14: cost table leaves out small items | Fixed: section 8 lists them |
| Opus P3-15: hand-kept counts | Fixed in this spec (no plant count). Rebutted for `check/pilot_play.py`'s `len(results) != 20`: it predates this slice (it was 19) and guards that every check ran; replacing it changes that file's mechanism for every check, which is outside this slice |
| Opus P3-16: weakly tested properties | Fixed: the root disk's key by a static check of the instance block as well as the graph; the replication trust's `aws:SourceArn` asserted; bare twelve-digit account numbers caught |
| Opus P3-17, P3-18: section 4 overstates B2 and the service trusts | Fixed: wording in section 4 |
| Opus P3-19: the operator role may be unusable | Recorded: section 11 item 5 |
| Opus suspicions | `-lock=false` and `-refresh=false`: refused by the allowlist. Floor without ceiling: the writer's IAM band has the ceiling, so only an administrator could lock longer, which P12 bounds. Commented hop line: P11 needs exactly one match and the tests pin the instances' values, so the two cannot differ silently. No CloudTrail trail, replica retention extensions, `OperationsFailedReplication` with no data, KMS grant principal: recorded for the owner-authorised AWS run (section 10) |

## 12a. Review round 2 (Codex and Opus, 2026-12-23)

| Finding | Disposition |
| --- | --- |
| Codex P1-1, Opus P3-1: the sign-off proves nothing; identity providers and service-managed reaches pass P12 | Fixed: production is a standalone account; P12 refuses any organization membership, any SAML or OIDC provider, any federated or outside trust, and an `OrganizationAccountAccessRole` session; the sign-off path is deleted; section 2 lists what P12 cannot see |
| Codex P1-2: provenance forgeable; plan types judged against the plan's own configuration; provider overrides | Fixed within the stated scope (guard-rails, not a defence against the operator machine): the wrapper writes the record, the checker never does; addresses and types come from this checkout's `.tf` files; `TF_CLI_CONFIG_FILE`, `provider_installation` in `~/.terraformrc` and `AWS_ENDPOINT_URL*` are refused |
| Codex P2-3, Opus P2-1, Opus P3-3: alarms cannot be armed through the wrapper; custody can open with alarms silent; tainted resources | Fixed: `verifier_host` requires `alarms_armed` and `alert_subscription`; updates accepted only for pairs in `updates-allowed.json` (the arming attributes first); delete and replace never; the S3 replication event restored; both topics subscribed; the tainted-resource stop line written down |
| Codex P2-4, Opus P2-2: P11 accepts rules that do not protect | Fixed: P11 compares the play with canonical tasks key for key, and needs the named `check/pilot_play.py` row; #496's constraints recorded |
| Codex P2-5, Opus P3-2: the B1 signal misses losses | Corrected: section 6c says what it misses; round 1 entry lowered to partial; follow-up row below |
| Codex (wipe paragraph), Opus P3-6: proxies can redirect the wipe's metadata read | Fixed: the read ignores every proxy (`ProxyHandler({})`); check 3.10 plants a proxy that claims the pilot account |
| Opus P3-4: wrapper bypasses on a set-up machine; creates of singleton sub-resources | Fixed for `TF_CLI_CONFIG_FILE`, `.terraformrc` overrides and `AWS_ENDPOINT_URL*`; the singleton case is left to code review and said so (section 6) |
| Opus P3-5: replication configuration rebuttal | Kept: it relies on the replication alarms, which can no longer be silent once custody opens (section 6b) |
| Opus stale text (section 11 item 1, the sign-off example) | Fixed: section 11 rewritten; the sign-off example is gone with its path |

**Review round 4 (Codex and Opus, 2026-12-24).** Opus: merge. Codex: one P2, also Opus's
follow-up 1. The review cap is reached; this is the last change.

| Finding | Decision | Where fixed |
| --- | --- | --- |
| Codex P2, Opus follow-up 1: the wrapper reads the address and key before planning but hashes the inputs after, so a file edited while planning is recorded in its new form beside a plan holding the old value | Fixed: `plan` snapshots the three inputs before the preflight, plans from the snapshot, hashes the live files after the plan and writes no record if any differs | `production-tf.sh`; PD.7 changes each input while the stand-in plan runs |
| Opus follow-up 2: `production-state-bucket.sh` lacks the endpoint refusals | Fixed: both scripts run one refusal script, `production-endpoints.sh` | PD.8 cases |
| Opus follow-up 3: `AWS_S3_ENDPOINT`, `AWS_STS_ENDPOINT`, `AWS_IAM_ENDPOINT` | Fixed: the Terraform 1.9 S3 backend page still documents them, deprecated, beside `AWS_DYNAMODB_ENDPOINT`; all four are refused | `production-endpoints.sh`; PD.6 and PD.8 cases |
| Opus follow-up 4: a play-level `ignore_errors` still counts toward P11 | Fixed: such a play does not count, like `check_mode` and `tags` | `production-preflight.py`; PF.1 plant |
| Opus follow-up 5: the shared-config refusal fires on an unrelated profile's `endpoint_url` | Written down: the runbook names the way out, `AWS_CONFIG_FILE` pointing at a production-only config file | `docs/pilot-runbook.md` |

**Follow-ups (not built here):**

| Follow-up | Why |
| --- | --- |
| IAM Access Analyzer external-access analyzer, zone of trust the account, findings to the alerts topic | P12 is a snapshot; this watches roles and providers made after it |
| An independent B1 check from a role that cannot write: the newest full backup and WAL continuity, for example from the verifier host | The delete-marker alarm misses slow, targeted and overwrite losses |

## 12b. Review round 3 (Codex and Opus, 2026-12-23)

| Finding | Decision | Where fixed |
| --- | --- | --- |
| P2-1: a saved plan is not bound to the operator inputs or the checkout that made it | The record also binds the checkout's real path and the sha256 of `production.tfvars.json`, `production-operator-cidr` and `production-ssh.pub`; apply refuses when any differs | `production-tf.sh` (writes), `production-plan-check.py provenance` (compares); PD.7 |
| Opus P3-4: stale Terraform CLI config (`~/.terraform.d/*.tfrc`) still reaches Terraform | Fixed: after its refusals the wrapper exports `TF_CLI_CONFIG_FILE=/dev/null`; spiked on Terraform 1.9.8: a `dev_overrides` in `~/.terraform.d/x.tfrc` warns without it and is not applied with it | `production-tf.sh`; PD.6 |
| Opus P3-6: `init` may rewrite the lock file on another platform | Fixed: `init -lockfile=readonly`. The lock file holds the `zh:` hash of every one of the provider's 16 published platform packages and one `h1:` hash, made on linux_amd64 (this box and the build server). Another platform is a stop line: run `terraform providers lock -platform=<os_arch>` in a reviewed pull request (it needs the registry, so it was not run here) | `production-tf.sh`; PD.6; runbook |
| Opus P3-3: P11 ignores play-level keys | Fixed: the canonical tasks count only in a `hosts: pilot` play with no `check_mode` and no `tags` | `production-preflight.py`; PF.1 plants |
| Opus P3-2: P11 only sees that the row exists | Fixed: the row must be a `check(...)` call inside `main()` or a function `main()` calls (Python's `ast`); section 6a now says what P11 checks and that CI runs it | `production-preflight.py`; PF.1 plant |
| Opus P3-1: the canonical exemption may cut the exchange off from its role | Spec only: section 6a says the route is unverified, #496 must read `ip route` in the exchange container and probe from its namespace, and the canonical tasks are provisional until then | spec section 6a |
| Opus P3-7: "set" is not "confirmed" | Recorded as a slice 28 requirement: prove the subscription is confirmed before `verifier_host` | spec section 6b |
| Opus P3-8: stale spec text | Fixed: sections 9 and 10 | spec |
| Opus P3-5 (= Codex P2-2): shared-config endpoints | One fix covers both (next row) | |
| P2-2: shared AWS config can redirect service endpoints | Refuse, not ignore: the operator's AWS CLI is not pinned, and whether the pinned AWS provider honours `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS` is not confirmed here, so the wrapper refuses any `endpoint_url` or `[services ...]` section in the shared config or credentials file before any AWS call. The preflight's calls run inside the wrapper after that check, and the preflight reads no profile itself | `production-tf.sh`; PD.6 |

Sources for the endpoint settings: the AWS SDKs and Tools reference guide, [Service-specific endpoints](https://docs.aws.amazon.com/sdkref/latest/guide/feature-ss-endpoints.html), and the AWS CLI guide, [Using endpoints](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-endpoints.html).

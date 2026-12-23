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
that account could stop them for sure. A separate account makes "pilot credentials cannot reach
production" true by construction: every trust policy names only production principals, and every
bucket and key policy denies a principal of any other account.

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
- **Wipe guard:** the existing `pilot-wipe.sh` reads the host's own phase marker; no new tool.
- **The preflight:** no existing tool checks these repo-specific inputs (account file, phase
  settings, recipients). It is a short Python script on the standard library and PyYAML, which
  `check/deploy_split.py` already needs.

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
  only; WAL-age (300 s), full-age (8 days) and disk-exhaustion (12 h) alarms treat silence as breaching.
  B2 is the same bucket's `secrets/` prefix (plan 1zp 3.2), sealed to the production recipients.
- B3: daily Data Lifecycle Manager snapshots of volumes tagged `fbx-backup=daily`, keep 7; the
  exchange root disk carries the tag and is encrypted with the production disk key.
- `FBX_BACKUP_POSITION=verifier`, `FBX_ENVIRONMENT=production`, `FBX_RETENTION_DAYS=2557` and the
  primary records bucket come from the existing production phase in
  `deploy/aws/ansible/pilot-phase.yml` (about line 93), and production adds no archive expiry (line 44).
  The preflight refuses any other value.
- Isolation: the account variable refuses 688090942172 and 361248982964; a caller identity of either
  fails the plan; every role trusts only production principals or an AWS service bound to the
  production account; every policy names no `fbx-pilot` resource and no pilot or management account;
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
`production-recovery-recipients`. The state bucket and lock table: `bash deploy/aws/production-state-bucket.sh`.

The apply, from a clean checkout of a commit whose CI is green:

```bash
AWS_PROFILE=fbx-production bash deploy/aws/production-tf.sh plan -detailed-exitcode
AWS_PROFILE=fbx-production bash deploy/aws/production-tf.sh show
AWS_PROFILE=fbx-production bash deploy/aws/production-tf.sh apply
```

`production-tf.sh` refuses any caller account but the production account before it calls anything
else, then runs the preflight before `init`, `plan` and `apply`. `apply` takes no argument and applies
only the saved plan. The preflight, each item failing closed (exit 1, naming the item):

| Item | Refuses |
| --- | --- |
| P1 | a missing or non-12-digit `production-account-id` |
| P2 | the pilot or the management account as the production account |
| P3 | a caller account other than the production account |
| P4 | a missing `production.tfvars.json`, one readable by group or others, not an object, with an unknown key, or without `alert_email`, `budget_usd`, `exchange_ami`, `production_domain` |
| P5 | a `production_domain` that is the pilot's, under it, the certification host's, or a staging name |
| P6 | a missing or malformed `production-ssh.pub`, or the pilot's `try-host-ssh.pub` |
| P7 | a `production-operator-cidr` that is not one IPv4 /32 |
| P8 | missing or invalid `production-recovery-recipients`, or one sharing a key with `pilot-recovery-recipients` |
| P9 | a production phase in `pilot-phase.yml` other than environment production, retention 2557, `backup_position` verifier and the primary records bucket, or production settings that set an archive expiry |
| P10 | a checkout with changes |
| P11 | an exchange host metadata hop limit other than 1 or 2; 2 without the #496 metadata guard in the exchange play (a task adding a `DOCKER-USER` rule that drops 169.254.169.254); a verifier host hop limit other than 1 |

## 6a. Instance metadata hop limit (issue #496)

A security audit (issue #496) found that with hop limit 2 any container on a bridge network can
reach the instance metadata endpoint and take the host's role, the internet-facing Kratos
container included. Decision for production:

- **Exchange host: 2, with a precondition.** Three containers use the instance role from the
  Compose `default` bridge network: `exchange` and `install` read and write the records buckets
  (`deploy/aws/compose.pilot.yaml` gives them `AWS_REGION` and no keys), and `postgres` runs
  pgBackRest with `PGBACKREST_REPO1_S3_KEY_TYPE: auto` for B1 and B2
  (`deploy/aws/compose.pilot-backup.yaml`). A reply from the metadata endpoint to a bridged
  container crosses two hops, so 1 would stop records and backups. The precondition is #496's host
  firewall rule: a `DOCKER-USER` rule that drops traffic to 169.254.169.254 from every Docker
  network except the stack's `default` one. Preflight P11 refuses hop limit 2 unless a task in the
  exchange play (`deploy/aws/ansible/pilot.yml` and the files it imports) adds such a rule. No such
  task exists on main today, so P11 fails and the production apply stays blocked until #496 is
  fixed. That is intended.
- **Residual risk the rule cannot remove:** `front` (Caddy, internet-facing) runs in the
  `exchange` container's network namespace (`network_mode: service:exchange` in
  `deploy/compose.yaml`), so it is inside the allowed network. Code execution in Caddy still reaches
  the role. Removing that needs the role's credentials delivered another way (an owner decision,
  not taken here).
- **Verifier host: 1.** Nothing runs there yet. Plan 1zzd's deployment runs the verifier as a
  container; if it needs the role from a bridge network, that slice sets 2 under the same #496
  precondition, and P11 is widened then.

Terraform pins both (`local.exchange_metadata_hops`, `local.verifier_metadata_hops` in
`hosts.tf`); the tests assert each host takes its local, and P11 reads those locals offline, as
`pilot-inputs.yml` reads `test_expiry_days` from `stack.tf`.

## 7. The wipe never reaches production

`pilot-wipe.sh` refuses, before it stops anything, on a host whose `/opt/fbx/phase` holds anything
but `certification`, or whose `/opt/fbx/host.env` names an `FBX_ENVIRONMENT` other than
`certification`. A production host is replaced and restored (plan 1zp 3.4), never wiped. The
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
| Five alarms | $0.10 each | $0.50 |
| Replication metrics, one rule | four at $0.30 | $1.20 |
| Backup custom metrics | three at $0.30 | $0.90 |
| Two disk keys | $1.00 each | $2.00 |
| B1 + B2 storage, requests, transfer (plan 1zp 3.3) | | $0.50 |
| B3 snapshots (plan 1zp 3.2) | | $0.45 |
| Fixed, `verifier_host` false | | $25.73 |
| Records storage, requests, transfer, RTC, first month (spec 1n: $28.46 - $21.58) | | $6.88 |
| First month, `verifier_host` false | | $32.61 |
| Verifier host `t4g.small`, disk, IPv4 (spec 1n) | $12.10 + $1.60 + $3.60 | $17.30 |
| First month, `verifier_host` true, before verifier reads (spec 1n: $6.58 more) | | $49.91 |

Derivation: `python3 -c 'f=14.98+1.60+3.60+0.50+1.20+0.90+2.00+0.50+0.45; print(round(f,2), round(f+28.46-21.58,2), round(f+28.46-21.58+17.30,2))'`
prints `25.73 32.61 49.91`. Recheck each rate on the pricing pages before applying. Year seven grows
with retained records as spec 1n section 5 shows (about $169.69 a month of storage alone).

## 9. Tests first, then code, and wrong builds

Tests (own commit, red without the code): `deploy/aws/terraform/production/tests/*.tftest.hcl`,
`deploy/aws/terraform/production/guards/kept.tftest.hcl`, `check/production_deploy.sh` (module,
graph, providers, wrapper on fake tools), `check/production_preflight_selftest.py` (a valid control,
then one wrong setting at a time), `check/pilot_play.py` check 3.9 (the wipe on the production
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
| replication at 30 minutes | that, `replication_failure_and_latency_page_the_production_topic` |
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
| each preflight item, 43 plants | its own planted case in `check/production_preflight_selftest.py` (PF.1) |
| verifier role allowed `s3:GetObject` on the primary | `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary` |
| verifier role without its SSM and Secrets Manager deny | `the_verifier_role_denies_ssm_secrets_and_the_database_backup_bucket` |
| verifier role allowed, not denied, the database-backup bucket | that, and `the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary` |
| exchange hop limit 3 | `each_host_takes_its_metadata_hop_limit`, and P11 in the preflight selftest |
| verifier hop limit 2 | `each_host_takes_its_metadata_hop_limit`, and P11 in the preflight selftest |
| hop limit 2 without the #496 guard task, or a guard that drops nothing | P11 in `check/production_preflight_selftest.py` (hop limit 1 with no guard passes) |
| the wipe's phase and environment checks | `check/pilot_play.py` 3.9 (the tests-only commit's `pilot-wipe.sh` wipes the production play's host) |

## 10. What only an owner-authorised AWS run can prove

A real plan's resource count and Access Analyzer findings; that pilot and management credentials are
refused by `allowed_account_ids` (a mock provider never checks it); Object Lock and replication on a
real object; the KMS key policies at EC2 launch and DLM snapshot time; the alarms in a quiet hour;
the verifier gates (plan 1zzd); and that the management account's
`OrganizationAccountAccessRole` into the new account is handled by an owner decision (section 11).

## 11. For the owner

Recorded here, not decided here:

1. Creating the production AWS account, and choosing how its administrators sign in, is the
   owner's action. Whatever is chosen should leave the build machine's management-account keys
   unable to reach production (`OrganizationAccountAccessRole` is the case to settle).
2. The monthly figure in section 8 is shown to the owner before any apply: about $25.73 a month
   fixed, $32.61 in the first month, and $49.91 in the first month with the verifier host on.
3. The front container's residual reach to the instance role on the exchange host (section 6a).

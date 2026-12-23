# Plan 1zzd: the isolated production records, recovery backups and backup-region verifier (slice 27)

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

## 5. The verifier: what exists and what a later slice needs

Wired now: the verifier role `fbx-production-verifier` (reads both records buckets, their versions,
retention, holds and replication settings; nothing else), its instance profile, and the verifier host
in the backup region behind `verifier_host` (default false), with its own security group (SSH from the
operator only) and the disk key of the backup region. `deploy/aws/ansible/verifier.yml` already makes
`/opt/fbx/state/verifier` on any host in group `verifier`, and stops there.

Not invented here: `crates/fbx-verifier` is a library with no binary. A later slice ("verifier
service") must deliver, and this plan proposes:

1. **Binary** `fbx-verifier` in its own image `fbx-verifier`, pushed to the production account's ECR.
2. **Inputs:** both bucket names and regions, the backup account ID, the exchange's verifier listener
   address, a client certificate under `verifier_ca` (spec 1n section 3; trust anchors distinct from
   `custody_ca` and `operator_ca`), the launch hash, and a trusted clock (chrony, as on the exchange host).
3. **Outputs:** `POST /internal/v1/verified_run` to the exchange; the checkpoint file in
   `/opt/fbx/state/verifier` (write, fsync, rename, fsync the directory); CloudWatch metrics for its
   heartbeat, position age and findings, with alarms that treat silence as breaching; pages on a gap,
   mismatch, second version or delete marker.
4. **Deployment:** `verifier.yml` gains the unit, the image pinned by digest, the client certificate
   and the listener address; the ECR repository `fbx-verifier` and a pull grant for the verifier role
   are added to this module; `verifier_host` becomes true.
5. **Proofs (AWS):** a locked replicated object, a published remote checkpoint; stop the verifier and
   show each gate (address disclosure, cursor advance, signing authorization, first broadcast) holds
   against the candidate on wrong generation, a position short by one, or age over five minutes;
   restart it and show the exact waiting record enters the run.

Until then the production exchange runs with `FBX_BACKUP_POSITION=verifier` and no verifier, so no
position is ever published and every custody gate stays closed. That is the fail-closed state.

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
| each preflight item, 38 plants | its own planted case in `check/production_preflight_selftest.py` (PF.1) |
| the wipe's phase and environment checks | `check/pilot_play.py` 3.9 (the tests-only commit's `pilot-wipe.sh` wipes the production play's host) |

## 10. What only an owner-authorised AWS run can prove

A real plan's resource count and Access Analyzer findings; that pilot and management credentials are
refused by `allowed_account_ids` (a mock provider never checks it); Object Lock and replication on a
real object; the KMS key policies at EC2 launch and DLM snapshot time; the alarms in a quiet hour;
the verifier gates (section 5, later slice); and that the management account's
`OrganizationAccountAccessRole` into the new account is handled by an owner decision (section 11).

## 11. For the owner

1. Create the production account and decide how its administrators sign in. Recommended default:
   an IAM Identity Center permission set with MFA, and delete or restrict `OrganizationAccountAccessRole`
   once it works, so the build machine's management keys cannot reach production.
2. Approve the monthly cost in section 8 before the apply.
3. Re-accept for production the pilot's IMDSv2 hop limit of 2 (spec 1n section 6), or rule otherwise.

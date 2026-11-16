# Pilot records in AWS: operator runbook

This runbook applies `deploy/aws/terraform/pilot` and `deploy/aws/ansible/pilot-site.yml`, then proves
Done when rows 1, 6, 9 and 11 of `specs/001n-records-in-aws.md` on real AWS. `check/pilot_deploy.sh`
checks the same files offline; it proves nothing about AWS itself.

## Applying costs money

**Applying this Terraform spends the owner's money. Applying is the owner's decision; this runbook
does not make it.** The US$100 funding limit is not an AWS spend cap. Review actual spend monthly.

What one apply creates, before any record is written (rates and sources in spec 1n section 5):

| Item | Where | Rate | Per 30 days |
| --- | --- | --- | ---: |
| Exchange host `t3.small` | us-east-1 | $0.0208/hour × 720 | $14.98 |
| Exchange 20 GB gp3 root disk | us-east-1 | $0.08/GB-month | $1.60 |
| Exchange Elastic IP (public IPv4) | us-east-1 | $0.005/hour × 720 | $3.60 |
| Two CloudWatch alarms | us-east-1 | $0.10 each | $0.20 |
| Replication metrics for one rule | us-east-1 | four metrics at $0.30 | $1.20 |
| Budget and alert email | global | $0.00 | $0.00 |
| Fixed subtotal, `verifier_host` false | | | about $21.58 |
| Verifier host `t4g.small`, its disk and Elastic IP | us-west-2 | $0.0168/hour × 720, $1.60, $3.60 | $17.30 |
| Fixed subtotal, `verifier_host` true | | | about $38.88 |

Storage, requests, transfer and RTC then follow spec 1n section 5's workload estimate: about
$28.46 in the first month with `verifier_host` false and $52.34 with it true. Recheck every rate on
the AWS pricing pages before applying. The budget `fbx-pilot-monthly` emails `alert_email` at 50,
80 and 100% of `budget_usd`. It filters on the tag `fbx-env=pilot` and counts nothing until
`fbx-env` is an active cost allocation tag; see "Activate the cost tag" below.

**Terraform keeps the records.** Both buckets and their policy, Object Lock, versioning,
replication and public-access settings carry `prevent_destroy`, as does the exchange host. A plan
that would destroy one of them fails. The exchange host ignores AMI changes; to move it to a new
image, follow a planned migration of its journal, never a replace.

**Object Lock is permanent.** The exchange locks each segment and snapshot in COMPLIANCE mode until
`fbx_budget::RECORD_RETENTION` (2555 days) after the later of its last record and the put. The
primary's policy denies a put without lock headers, so the buckets' 2557-day default locks no
record; it would only cover a put that carried none. No one, the account root included, can
shorten a lock or delete a locked version. `terraform destroy`
cannot remove a bucket that holds a locked version. Each test object below stays seven years.

## Names and regions

| What | Value |
| --- | --- |
| Primary bucket | `fbx-pilot-records-primary`, us-east-1 |
| Backup bucket | `fbx-pilot-records-backup`, us-west-2 |
| Replication rule | `pilot-records`, every key, RTC 15 minutes, metrics, delete markers |
| Roles | `fbx-pilot-writer` (exchange host), `fbx-pilot-verifier` (verifier host), `fbx-pilot-replication` (S3), `fbx-pilot-operator` (holds) |
| Alerts | SNS topic `fbx-pilot-alerts`; alarms `fbx-pilot-replication-failure` and `fbx-pilot-replication-latency`; S3 events `s3:Replication:OperationFailedReplication` and `s3:Replication:OperationMissedThreshold` on the primary |
| Hosts | `fbx-pilot-exchange` (us-east-1); `fbx-pilot-verifier` (us-west-2) only with `verifier_host = true` |
| Budget | `fbx-pilot-monthly`, `budget_usd` a month, emails at 50, 80 and 100% |

## Not yet provable

These parts of the rows wait on spec 1n slice 6a's verifier binary and spec 1o slice 4b's
verifier listener. No verifier image exists yet, so `verifier_host` stays false and no verifier
host is built. When it is turned on, the host gets only its base setup and the checkpoint
directory `/opt/fbx/state/verifier`:

- row 6: pending over 60 seconds and the missing verifier heartbeat (the verifier pages those);
- row 6: "verify before advance" after a repair;
- row 11: the listener CAs cannot cross roles.

## Prerequisites

- AWS credentials for the pilot account, able to create everything in `deploy/aws/terraform/pilot`.
- `deploy/aws/state-bucket.sh` run once. The pilot's state key is `fbx-exchange/pilot.tfstate`
  in the try host's state bucket and lock table.
- `$HOME/.config/fbx/try-host-operator-cidr` and `try-host-ssh.pub`, as for the try host.
- `$HOME/.config/fbx/pilot.tfvars`, outside the repository, holding the owner's values. Never commit it:

  ```hcl
  alert_email = "<the owner's paging address>"
  budget_usd  = "<the approved monthly AWS spend in USD>"
  ```

- An MFA device on the principal that assumes `fbx-pilot-operator`; the role trusts the account
  only with MFA.
- A Debian AMI with an `admin` user: `exchange_ami` in us-east-1 (x86_64) and `verifier_ami` in
  us-west-2 (arm64, for `t4g.small`). `verifier_ami` is needed only with `verifier_host = true`;
  the plan refuses that switch without it.
- The images `fbx-exchange`, `fbx-minio`, `fbx-chrony` and `fbx-front` at the deployed commit in
  the try host's ECR (ap-southeast-2): `deploy/aws/push-images.sh <commit>`.

## Apply

`pilot-tf.sh plan` saves the plan to `$HOME/.config/fbx/pilot.plan`, outside the repository,
because it holds `alert_email`; it refuses an `-out` of its own. `show` and `apply` with no other
argument read that saved plan. Review it before applying:

```bash
bash deploy/aws/pilot-tf.sh plan -detailed-exitcode -var-file="$HOME/.config/fbx/pilot.tfvars" -var exchange_ami=AMI_EAST
bash deploy/aws/pilot-tf.sh show
```

Expected: the plan exits 2 and lists only `fbx-pilot-*` resources; `show` prints the same plan.

Before the first apply, have IAM Access Analyzer check both bucket policies from the saved plan.
`validate-policy` only reads the policy text and changes nothing:

```bash
for r in primary backup; do
  bash deploy/aws/pilot-tf.sh show -json "$HOME/.config/fbx/pilot.plan" \
    | jq -r --arg a "aws_s3_bucket_policy.$r" '.planned_values.root_module.resources[] | select(.address == $a) | .values.policy' \
    > "$HOME/.config/fbx/pilot-$r-policy.json"
  aws accessanalyzer validate-policy --region us-east-1 --policy-type RESOURCE_POLICY \
    --validate-policy-resource-type AWS::S3::Bucket --policy-document "file://$HOME/.config/fbx/pilot-$r-policy.json" \
    --query 'findings[].[findingType,issueCode,findingDetails]' --output text
done
```

Expected: no `ERROR` or `SECURITY_WARNING` finding for either bucket. Stop on one and fix the
module; do not apply. Then:

```bash
bash deploy/aws/pilot-tf.sh apply
bash deploy/aws/pilot-tf.sh output
```

Expected: `apply` ends `Apply complete!`; a second plan exits 0.

### Activate the cost tag

The budget counts only costs tagged `fbx-env=pilot`, and AWS shows a new tag key to Billing up to
24 hours after the first tagged resource. Once it appears, activate it:

```bash
aws ce list-cost-allocation-tags --region us-east-1 --tag-keys fbx-env --query 'CostAllocationTags[].[TagKey,Status]'
aws ce update-cost-allocation-tags-status --region us-east-1 --cost-allocation-tags-status TagKey=fbx-env,Status=Active
```

Expected: the first call lists `fbx-env`, `Inactive` before activation; after the second, it
answers `Active`. Until it is listed, wait and retry; the budget reads $0 meanwhile. A day or two
after activation, confirm the budget sees spend:

```bash
aws budgets describe-budget --account-id "$(aws sts get-caller-identity --query Account --output text)" --budget-name fbx-pilot-monthly --query 'Budget.CalculatedSpend.ActualSpend'
```

Expected: an `Amount` above zero. If it stays at zero while Cost Explorer shows pilot spend, the
tag is not active or a resource is untagged; fix that before relying on the budget alerts.

Point the pilot's DNS name at `exchange_public_ip`, then configure the hosts. The script reads
the buckets, regions and `verifier_host` from `terraform output`:

```bash
export FBX_PILOT_DOMAIN=<pilot hostname>
bash deploy/aws/pilot-play.sh <commit>
bash deploy/aws/pilot-play.sh <commit>
```

Expected: both runs end with `failed=0` for every host; the second shows `changed=0`.

Prove a page arrives (spec 1n, For the owner item 2). The apply subscribed `alert_email` to the
alerts topic. **The owner must click the link in the "AWS Notification - Subscription
Confirmation" mail**; until then nothing is delivered. Then:

```bash
TOPIC="$(bash deploy/aws/pilot-tf.sh output -raw alerts_topic_arn)"
aws sns list-subscriptions-by-topic --region us-east-1 --topic-arn "$TOPIC" --query 'Subscriptions[].[Protocol,SubscriptionArn]'
aws cloudwatch set-alarm-state --region us-east-1 --alarm-name fbx-pilot-replication-failure --state-value ALARM --state-reason "paging proof"
aws budgets describe-budget --account-id "$(aws sts get-caller-identity --query Account --output text)" --budget-name fbx-pilot-monthly --query 'Budget.[BudgetLimit,TimeUnit]'
```

Expected: one `email` subscription whose ARN is not `PendingConfirmation`; the forced alarm reaches
the mailbox; the budget shows `budget_usd` USD and `MONTHLY`.

Watch both alarms through a quiet hour after apply, with no records written:

```bash
aws cloudwatch describe-alarm-history --region us-east-1 --alarm-name fbx-pilot-replication-latency --history-item-type StateUpdate --max-items 10
aws cloudwatch describe-alarms --region us-east-1 --alarm-names fbx-pilot-replication-failure fbx-pilot-replication-latency --query 'MetricAlarms[].[AlarmName,StateValue]'
```

Record both states each quarter hour. Both alarms treat missing data as breaching (spec 1n section
4). If either stays in `ALARM` only because S3 emitted no replication metrics, record it and take it
to the owner before funding; do not change the rule here. The S3 `OperationFailedReplication`
event is the primary page for a failed copy either way.

## Turning the verifier host on

Once slice 6a's verifier image exists, add `verifier_host = true` to
`$HOME/.config/fbx/pilot.tfvars`, then plan, apply and configure again:

```bash
bash deploy/aws/pilot-tf.sh plan -detailed-exitcode -var-file="$HOME/.config/fbx/pilot.tfvars" -var exchange_ami=AMI_EAST -var verifier_ami=AMI_WEST
bash deploy/aws/pilot-tf.sh show
bash deploy/aws/pilot-tf.sh apply
bash deploy/aws/pilot-play.sh <commit>
```

Expected: the plan adds only the verifier instance, its Elastic IP, key pair, security group with
its two rules and instance profile, and changes nothing else; `pilot-play.sh` then configures both
hosts. This adds about $17.30 a month.

## Shell helpers

The proofs switch roles. Run them from a shell holding the account's own credentials:

```bash
P=fbx-pilot-records-primary
B=fbx-pilot-records-backup
MFA_ARN=<the ARN of your MFA device>
as_role() {
  local creds code
  read -r -p "MFA code: " code
  creds="$(aws sts assume-role --role-arn "$(bash deploy/aws/pilot-tf.sh output -raw "$1_role_arn")" --role-session-name "pilot-$1" \
    --serial-number "$MFA_ARN" --token-code "$code" --query Credentials --output json)"
  AWS_ACCESS_KEY_ID="$(jq -r .AccessKeyId <<<"$creds")" \
  AWS_SECRET_ACCESS_KEY="$(jq -r .SecretAccessKey <<<"$creds")" \
  AWS_SESSION_TOKEN="$(jq -r .SessionToken <<<"$creds")" "${@:2}"
}
```

`as_role operator aws s3api ...` runs one call as the operator; your principal needs
`sts:AssumeRole` on it and an MFA code. The writer and verifier roles trust EC2 alone, so their calls run on their
hosts with the instance role. The hosts have no AWS CLI; there, use the pinned CLI image:

```bash
aws() { sudo docker run --rm -v /tmp:/tmp public.ecr.aws/aws-cli/aws-cli:2.22.0 "$@"; }
```

Copy `P`, `B`, `KEY` and `V` between the shells as the proofs set them.

## Row 1: distinct private locked buckets and replication

```bash
for b in "$P" "$B"; do
  aws s3api get-bucket-location --bucket "$b"
  aws s3api get-public-access-block --bucket "$b"
  aws s3api get-bucket-versioning --bucket "$b"
  aws s3api get-object-lock-configuration --bucket "$b"
  aws s3api get-bucket-encryption --bucket "$b"
  aws s3api get-bucket-policy --bucket "$b" --query Policy --output text | jq .
done
aws s3api get-bucket-replication --bucket "$P"
```

Expected: locations `us-east-1` (shown as `null`) and `us-west-2`; all four public-access settings
`true`; versioning `Enabled`; Object Lock `Enabled` with `COMPLIANCE` and `Days: 2557`; `AES256`;
policies with `DenyInsecureTransport` and `DenyDeletes`, the primary's `RequireIfNoneMatch` and the
backup's `OnlyReplicasWrite`; one `Enabled` rule `pilot-records` to `arn:aws:s3:::fbx-pilot-records-backup`
with an empty prefix, `DeleteMarkerReplication` and `ReplicationTime` `Enabled` with 15 minutes,
and `Metrics` `Enabled` with a 15-minute threshold.

On the exchange host, write one locked object as the writer:

```bash
KEY="runbook/row-1-$(date -u +%Y%m%dT%H%M%SZ)"
printf 'row 1\n' > /tmp/row-1
UNTIL="$(date -u -d '+2555 days' +%Y-%m-%dT%H:%M:%SZ)"
aws s3api put-object --bucket "$P" --key "$KEY" --body /tmp/row-1 --if-none-match '*' \
  --checksum-algorithm SHA256 --object-lock-mode COMPLIANCE --object-lock-retain-until-date "$UNTIL"
aws s3api put-object --bucket "$P" --key "$KEY" --body /tmp/row-1 --if-none-match '*' \
  --checksum-algorithm SHA256 --object-lock-mode COMPLIANCE --object-lock-retain-until-date "$UNTIL"
```

Expected: the first call answers a `VersionId`; the second fails `PreconditionFailed` (row 2's
second create). Then, from the operator shell, after at most 15 minutes:

```bash
V="$(aws s3api head-object --bucket "$P" --key "$KEY" --query VersionId --output text)"
aws s3api head-object --bucket "$P" --key "$KEY" --query '[ReplicationStatus,ObjectLockMode,ObjectLockRetainUntilDate]'
aws s3api head-object --bucket "$B" --key "$KEY" --version-id "$V" --query '[ReplicationStatus,ObjectLockMode,ObjectLockRetainUntilDate]'
as_role operator aws s3api put-object-legal-hold --bucket "$P" --key "$KEY" --version-id "$V" --legal-hold Status=ON
as_role operator aws s3api put-object-legal-hold --bucket "$B" --key "$KEY" --version-id "$V" --legal-hold Status=ON
for b in "$P" "$B"; do as_role operator aws s3api get-object-legal-hold --bucket "$b" --key "$KEY" --version-id "$V"; done
for b in "$P" "$B"; do aws s3api delete-object --bucket "$b" --key "$KEY" --version-id "$V"; done
```

Expected: the primary answers `COMPLETED` and the backup `REPLICA`, both `COMPLIANCE` with the same
retain-until date, so the replica keeps seven years; both holds answer `Status: ON`; both deletes
fail `AccessDenied`, even with the account's own credentials. Release both holds with
`Status=OFF` afterwards and record the key, version and answers.

## Row 6: replication alarms, events and repair

```bash
aws cloudwatch describe-alarms --region us-east-1 --alarm-names fbx-pilot-replication-failure fbx-pilot-replication-latency \
  --query 'MetricAlarms[].[AlarmName,MetricName,Threshold,TreatMissingData]'
aws s3api get-bucket-notification-configuration --bucket "$P"
```

Expected: `OperationsFailedReplication` at 1 and `ReplicationLatency` at 900 seconds, both
`breaching` on missing data; one topic configuration on `fbx-pilot-alerts` with the two
replication events.

Controlled alarm input for the RTC threshold:

```bash
aws cloudwatch set-alarm-state --region us-east-1 --alarm-name fbx-pilot-replication-latency --state-value ALARM --state-reason "RTC drill"
```

Expected: the page arrives.

Induce a failed copy. From the operator shell, deny the replication role its writes for a while:

```bash
aws iam put-role-policy --role-name fbx-pilot-replication --policy-name pilot-failure-drill \
  --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Deny","Action":"s3:ReplicateObject","Resource":"arn:aws:s3:::fbx-pilot-records-backup/*"}]}'
```

Wait one minute, write a second object on the exchange host as in row 1, then:

```bash
aws s3api head-object --bucket "$P" --key "$KEY2" --query ReplicationStatus
aws cloudwatch describe-alarms --region us-east-1 --alarm-names fbx-pilot-replication-failure --query 'MetricAlarms[0].StateValue'
aws iam delete-role-policy --role-name fbx-pilot-replication --policy-name pilot-failure-drill
```

Expected: `FAILED`; the alarm `ALARM`; the destination receives the alarm and the
`OperationFailedReplication` event. Remove the deny as soon as both arrive.

Repair with S3 Batch Replication. It needs a drill-only role and report bucket, made here and
removed after the report is kept:

```bash
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)"
OPS="fbx-pilot-batch-drill-$ACCOUNT"
aws s3api create-bucket --bucket "$OPS" --region us-east-1
aws iam create-role --role-name fbx-pilot-batch-drill --assume-role-policy-document \
  '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"sts:AssumeRole","Principal":{"Service":"batchoperations.s3.amazonaws.com"}}]}'
aws iam put-role-policy --role-name fbx-pilot-batch-drill --policy-name drill --policy-document \
  '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:InitiateReplication","Resource":"arn:aws:s3:::'"$P"'/*"},{"Effect":"Allow","Action":["s3:GetReplicationConfiguration","s3:PutInventoryConfiguration"],"Resource":"arn:aws:s3:::'"$P"'"},{"Effect":"Allow","Action":["s3:GetObject","s3:GetObjectVersion","s3:PutObject"],"Resource":"arn:aws:s3:::'"$OPS"'/*"}]}'
aws s3control create-job --region us-east-1 --account-id "$ACCOUNT" --no-confirmation-required \
  --operation '{"S3ReplicateObject":{}}' --priority 1 \
  --role-arn "arn:aws:iam::$ACCOUNT:role/fbx-pilot-batch-drill" \
  --report '{"Bucket":"arn:aws:s3:::'"$OPS"'","Prefix":"reports","Format":"Report_CSV_20180820","Enabled":true,"ReportScope":"AllTasks"}' \
  --manifest-generator '{"S3JobManifestGenerator":{"SourceBucket":"arn:aws:s3:::'"$P"'","EnableManifestOutput":false,"Filter":{"EligibleForReplication":true,"ObjectReplicationStatuses":["FAILED"]}}}'
aws s3control describe-job --region us-east-1 --account-id "$ACCOUNT" --job-id <JobId> --query 'Job.[Status,ProgressSummary]'
aws s3 cp --recursive "s3://$OPS/reports" ./pilot-batch-report
aws s3api head-object --bucket "$B" --key "$KEY2" --query '[ReplicationStatus,ObjectLockMode,ObjectLockRetainUntilDate]'
```

Expected: the job ends `Complete` with `NumberOfTasksFailed: 0`; the report lists `$KEY2` as
succeeded; the backup now holds `$KEY2` as `REPLICA` with the same retention. Keep the job ID and
report with the drill evidence, then remove `$OPS` and `fbx-pilot-batch-drill`.

## Row 9: start-up refuses bad pilot storage

On the exchange host, each case edits `/opt/fbx/host.env`, restarts and reads the logs, then
restores the file:

```bash
sudo cp /opt/fbx/host.env /root/host.env.good
sudo systemctl restart fbx-pilot
cd /opt/fbx/deploy && sudo docker compose -p fbx -f compose.yaml -f compose.cert.yaml -f compose.pilot.yaml logs --since 5m install exchange
sudo cp /root/host.env.good /opt/fbx/host.env && sudo systemctl restart fbx-pilot
```

| Case | Edit before the restart | Expected refusal |
| --- | --- | --- |
| Same regions | `FBX_BACKUP_REGION=us-east-1` | `pilot requires distinct AWS buckets in distinct regions` |
| Same buckets | `FBX_BACKUP_BUCKET=fbx-pilot-records-primary` | the same |
| Unreadable bucket | `FBX_BACKUP_BUCKET=fbx-pilot-records-missing` | `bucket fbx-pilot-records-missing: ...` |
| Wrong account | `FBX_BACKUP_ACCOUNT_ID=000000000000` | `bucket fbx-pilot-records-backup: ...` |
| MinIO or any custom endpoint | add `AWS_ENDPOINT_URL: http://127.0.0.1:9000` under `exchange.environment` in a copy of `compose.pilot.yaml` | `pilot requires distinct AWS buckets in distinct regions` |

Expected in each: the exchange exits before serving, `curl -fsS https://<pilot hostname>/v1/markets`
fails, and no new object appears in `$P`. Restore the file and confirm the stack serves again.

Absent lock, weak retention and absent replication use scratch buckets, never the pilot's. As the
operator, make them and let the writer read them for the drill:

```bash
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)"
NOLOCK="fbx-pilot-nolock-$ACCOUNT"
NOREPL="fbx-pilot-norepl-$ACCOUNT"
aws s3api create-bucket --bucket "$NOLOCK" --region us-east-1
aws s3api put-bucket-versioning --bucket "$NOLOCK" --versioning-configuration Status=Enabled
aws s3api create-bucket --bucket "$NOREPL" --region us-east-1 --object-lock-enabled-for-bucket
aws s3api put-object-lock-configuration --bucket "$NOREPL" \
  --object-lock-configuration '{"ObjectLockEnabled":"Enabled","Rule":{"DefaultRetention":{"Mode":"COMPLIANCE","Days":2557}}}'
aws iam put-role-policy --role-name fbx-pilot-writer --policy-name pilot-startup-drill --policy-document \
  '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListBucket","s3:GetBucketLocation","s3:GetBucketVersioning","s3:GetBucketObjectLockConfiguration","s3:GetReplicationConfiguration"],"Resource":["arn:aws:s3:::'"$NOLOCK"'","arn:aws:s3:::'"$NOREPL"'"]}]}'
```

| Case | Edit before the restart | Expected refusal |
| --- | --- | --- |
| Absent lock | `FBX_PRIMARY_BUCKET=$NOLOCK` | `install` exits non-zero naming `bucket fbx-pilot-nolock-...`; the exchange never starts |
| Absent replication | `FBX_PRIMARY_BUCKET=$NOREPL` | the exchange exits naming `bucket fbx-pilot-norepl-... replication` |

Restore the file, then remove the drill policy and both empty scratch buckets. Weak retention and
suspended versioning cannot be shown on a locked pilot bucket, and S3 forbids both changes there;
slice 6b's tests prove the checks refuse them.

## Row 11: separate privileges

Simulation first, from the operator shell:

```bash
PARN="arn:aws:s3:::$P/runbook/x"
BARN="arn:aws:s3:::$B/runbook/x"
for role in writer verifier operator; do
  aws iam simulate-principal-policy --policy-source-arn "$(bash deploy/aws/pilot-tf.sh output -raw "${role}_role_arn")" \
    --action-names s3:PutObject s3:GetObject s3:DeleteObject s3:DeleteObjectVersion s3:BypassGovernanceRetention \
      s3:PutObjectRetention s3:PutObjectLegalHold s3:PutBucketPolicy s3:ReplicateObject \
    --resource-arns "$PARN" "$BARN" --query 'EvaluationResults[].[EvalActionName,EvalResourceName,EvalDecision]' --output text
done
```

Expected, `allowed` only for: the writer's `PutObject` and `GetObject` on the primary (its
`PutObjectRetention` is allowed only inside a create, which the simulator does not model); the
verifier's `GetObject` on both; the operator's `PutObjectLegalHold` on both. Everything else is
`implicitDeny`.

Real calls. On the exchange host (writer):

```bash
aws s3api put-object-retention --bucket "$P" --key "$KEY" --version-id "$V" \
  --retention "Mode=COMPLIANCE,RetainUntilDate=$(date -u -d '+3000 days' +%Y-%m-%dT%H:%M:%SZ)"
aws s3api put-object-legal-hold --bucket "$P" --key "$KEY" --version-id "$V" --legal-hold Status=ON
aws s3api put-bucket-policy --bucket "$P" --policy '{"Version":"2012-10-17","Statement":[]}'
aws s3api put-object --bucket "$B" --key runbook/writer --body /tmp/row-1 --if-none-match '*'
aws s3api delete-object --bucket "$P" --key "$KEY" --version-id "$V"
SHORT="$(date -u -d '+30 days' +%Y-%m-%dT%H:%M:%SZ)"
aws s3api put-object --bucket "$P" --key "runbook/weak-$(date -u +%s)" --body /tmp/row-1 --if-none-match '*' \
  --checksum-algorithm SHA256 --object-lock-mode GOVERNANCE --object-lock-retain-until-date "$UNTIL"
aws s3api put-object --bucket "$P" --key "runbook/short-$(date -u +%s)" --body /tmp/row-1 --if-none-match '*' \
  --checksum-algorithm SHA256 --object-lock-mode COMPLIANCE --object-lock-retain-until-date "$SHORT"
aws s3api put-object --bucket "$P" --key "runbook/bare-$(date -u +%s)" --body /tmp/row-1 --if-none-match '*' \
  --checksum-algorithm SHA256
```

The last three are the primary bucket policy's lock rules: a `GOVERNANCE` lock, a 30-day lock and a
put with no lock headers. Row 1's put with a seven-year `COMPLIANCE` lock succeeded, so the
exchange's own put passes them.

On the verifier host (verifier), only with `verifier_host = true`:

```bash
aws s3api get-object --bucket "$B" --key "$KEY" /tmp/row-11
aws s3api list-object-versions --bucket "$P" --prefix "$KEY"
aws s3api put-object --bucket "$B" --key runbook/verifier --body /tmp/row-11
aws s3api delete-object --bucket "$B" --key "$KEY" --version-id "$V"
aws s3api put-object-legal-hold --bucket "$B" --key "$KEY" --version-id "$V" --legal-hold Status=OFF
```

Expected: every writer call fails `AccessDenied`; the verifier's two reads succeed and its three
writes fail `AccessDenied`. Row 1 showed the operator alone sets and releases holds.

## Operating the pilot

- Pages come from the two alarms, the two replication events and, later, the verifier.
- Never run `terraform destroy` expecting the buckets to go: retention outlives the stack, and
  `prevent_destroy` refuses the plan.
- Keep the row evidence (keys, versions, answers, job ID and report) with the pilot records.

# Pilot records in AWS: operator runbook

This runbook applies `deploy/aws/terraform/pilot` and `deploy/aws/ansible/pilot-site.yml` in the
pilot's own AWS account, 688090942172, then proves Done when rows 1, 6, 9 and 11 of
`specs/001n-records-in-aws.md` on real AWS. Spec 1n section 7 says why the slice lives there.
`check/pilot_deploy.sh` checks the same files offline; it proves nothing about AWS itself.

Every command runs with `export AWS_PROFILE=fbx-pilot`, which assumes `OrganizationAccountAccessRole`
in the pilot account, unless it says `AWS_PROFILE=default`. The default profile is the
organization's management account, 361248982964. `pilot-tf.sh`, `pilot-play.sh` and
`push-images.sh pilot` refuse any other account before they call anything else.

## Applying costs money

**Applying this Terraform spends the owner's money. Applying is the owner's decision; this runbook
does not make it.** The US$100 funding limit is not an AWS spend cap. Review actual spend monthly.

What one apply creates, before any record is written (rates and sources in spec 1n section 5):

| Item | Where | Rate | Per 30 days |
| --- | --- | --- | ---: |
| Exchange host `t3.small` | us-east-1 | $0.0208/hour × 720 | $14.98 |
| Exchange 40 GB gp3 root disk | us-east-1 | $0.08/GB-month | $3.20 |
| Exchange Elastic IP (public IPv4) | us-east-1 | $0.005/hour × 720 | $3.60 |
| Two CloudWatch alarms | us-east-1 | $0.10 each | $0.20 |
| Replication metrics for one rule | us-east-1 | four metrics at $0.30 | $1.20 |
| Budget and alert email | global | $0.00 | $0.00 |
| Image registry, four repositories | us-east-1 | $0.10/GB-month, 0.27 GB per deployed commit | about $0.03 per commit |
| Fixed subtotal, `verifier_host` false | | | about $23.18 |
| Verifier host `t4g.small`, its disk and Elastic IP | us-west-2 | $0.0168/hour × 720, $1.60, $3.60 | $17.30 |
| Fixed subtotal, `verifier_host` true | | | about $40.48 |

Storage, requests, transfer and RTC then follow spec 1n section 5's workload estimate, plus $1.60
for the exchange disk's second 20 GB (issue #524): about $30.06 in the first month with
`verifier_host` false and $53.94 with it true. Recheck every rate on
the AWS pricing pages before applying. The budget `fbx-pilot-records-monthly` emails `alert_email`
at 50, 80 and 100% of `budget_usd`. It filters on the tag `fbx-part=records` and counts nothing
until `fbx-part` is an active cost allocation tag; see "Activate the cost tag" below. Spec 1p's
account budget `fbx-pilot-monthly` counts the whole account, these resources too.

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
| Account | 688090942172 (profile `fbx-pilot`); the organization's management account is 361248982964 |
| State | `fbx-pilot/records.tfstate` in `fbx-pilot-tfstate-688090942172`, lock table `fbx-pilot-tflock`, us-east-1; local data in `$HOME/.config/fbx/pilot-records-terraform` |
| Primary bucket | `fbx-pilot-records-primary-688090942172-us-east-1-an`, us-east-1, account regional namespace |
| Backup bucket | `fbx-pilot-records-backup-688090942172-us-west-2-an`, us-west-2, account regional namespace |
| Images | `688090942172.dkr.ecr.us-east-1.amazonaws.com`: `fbx-exchange`, `fbx-minio`, `fbx-chrony`, `fbx-front`, immutable tags |
| Replication rule | `pilot-records`, every key, RTC 15 minutes, metrics, delete markers |
| Roles | `fbx-pilot-writer` (exchange host), `fbx-pilot-verifier` (verifier host), `fbx-pilot-replication` (S3), `fbx-pilot-operator` (holds; trusts the management account's MFA sign-ins) |
| Alerts | SNS topic `fbx-pilot-alerts`; alarms `fbx-pilot-replication-failure` and `fbx-pilot-replication-latency`; S3 events `s3:Replication:OperationFailedReplication` and `s3:Replication:OperationMissedThreshold` on the primary |
| Hosts | `fbx-pilot-exchange` (us-east-1); `fbx-pilot-verifier` (us-west-2) only with `verifier_host = true` |
| Budget | `fbx-pilot-records-monthly`, `budget_usd` a month on the tag `fbx-part=records`, emails at 50, 80 and 100% |

## Not yet provable

These parts of the rows wait on spec 1n slice 6a's verifier binary and spec 1o slice 4b's
verifier listener. No verifier image exists yet, so `verifier_host` stays false and no verifier
host is built. When it is turned on, the host gets only its base setup and the checkpoint
directory `/opt/fbx/state/verifier`:

- row 6: pending over 60 seconds and the missing verifier heartbeat (the verifier pages those);
- row 6: "verify before advance" after a repair;
- row 11: the listener CAs cannot cross roles.

## Prerequisites

- The profile `fbx-pilot`: `aws sts get-caller-identity --query Account --output text` answers
  `688090942172`.
- The pilot account's state bucket and lock table, made once by `deploy/pilot/state-bucket.sh`
  (spec 1p). This module's key is `fbx-pilot/records.tfstate` beside the node's.
- `$HOME/.config/fbx/try-host-operator-cidr` and `try-host-ssh.pub`, as for the try host.
- `$HOME/.config/fbx/pilot.tfvars`, outside the repository, holding the owner's values. Never commit it:

  ```hcl
  alert_email      = "<the owner's paging address>"
  budget_usd       = "<the approved monthly AWS spend in USD>"
  exchange_ami     = "<the Debian AMI in us-east-1, below>"
  phase            = "certification"
  tester_addresses = ["<each tester's address>"]
  ```

  Every variable of `deploy/aws/terraform/pilot` without a default is here, or set by
  `pilot-tf.sh` (`operator_cidr`, `ssh_public_key`), and `check/runbook_tfvars.py` keeps it so.
  `pilot-tf.sh` runs `plan`, `apply` and `destroy` with `-input=false`, so a missing one fails at
  once with "No value for required variable" (issue #203), never a prompt.

- A management-account sign-in with MFA for `fbx-pilot-operator`. The role trusts account
  361248982964 only with MFA. A role session of `OrganizationAccountAccessRole` carries no MFA, so it
  cannot take the role. A security key works only in the console ("Switch role"); the CLI helper
  below needs a TOTP device.
- A Debian AMI with an `admin` user: `exchange_ami` in us-east-1 (x86_64) and `verifier_ami` in
  us-west-2 (arm64, for `t4g.small`). `verifier_ami` is needed only with `verifier_host = true`;
  the plan refuses that switch without it.
- The images `fbx-exchange`, `fbx-minio`, `fbx-chrony` and `fbx-front` at the deployed commit in
  the pilot account's own ECR (us-east-1), pushed after the first apply makes the repositories:
  `deploy/aws/push-images.sh <commit> pilot`. The try host's registry is not used.

## Move from the default account

Slice 6 was first applied on 2026-11-16 in the default account, 361248982964: 41 resources, the
exchange host `i-0984d6f9d31745020`, and the buckets `fbx-pilot-records-primary` (us-east-1) and
`fbx-pilot-records-backup` (us-west-2). Its state is `fbx-exchange/pilot.tfstate` in the try host's
state bucket, with local data in `$HOME/.config/fbx/pilot-terraform`. Do these steps once, in order.
Steps 1 and 3 only read. Steps 2, 4, 5 and 6 change AWS, and each has a stop line.

**Step 0. Both profiles reach the right accounts.**

```bash
AWS_PROFILE=default aws sts get-caller-identity --query Account --output text
AWS_PROFILE=fbx-pilot aws sts get-caller-identity --query Account --output text
```

Expected: `361248982964`, then `688090942172`.

**Step 1. Prove the old deployment holds nothing to keep (read-only).**

```bash
for b in fbx-pilot-records-primary:us-east-1 fbx-pilot-records-backup:us-west-2; do
  AWS_PROFILE=default aws s3api list-object-versions --region "${b#*:}" --bucket "${b%%:*}" \
    --query '{versions: length(Versions || `[]`), markers: length(DeleteMarkers || `[]`)}' --output json
  AWS_PROFILE=default aws s3api list-multipart-uploads --region "${b#*:}" --bucket "${b%%:*}" \
    --query 'length(Uploads || `[]`)' --output text
done
ls "$HOME"/.config/fbx/pilot-ansible-*.log "$HOME/.config/fbx/pilot-exchange-known_hosts"
```

Expected, as measured on 2026-11-18: `"versions": 0` and `"markers": 0` and then `0` for each
bucket; `ls` finds neither file, so `pilot-play.sh` never configured the host. **Stop if any count
is not zero.** A locked version cannot be deleted for seven years, so that bucket must stay; take
it to the owner. Then look at the host itself. Its SSH is open to `try-host-operator-cidr` only:

```bash
IP="$(AWS_PROFILE=default aws ec2 describe-instances --region us-east-1 --instance-ids i-0984d6f9d31745020 --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)"
AWS_PROFILE=default bash deploy/aws/host-key.sh "$IP" i-0984d6f9d31745020 "$HOME/.config/fbx/old-pilot-exchange-known_hosts" us-east-1
ssh -i "$HOME/.config/fbx/try-host-ssh" -o UserKnownHostsFile="$HOME/.config/fbx/old-pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes \
  "admin@$IP" 'sudo ls -A /opt; command -v docker || echo no-docker; sudo test -e /var/lib/postgresql && echo postgresql || echo no-postgresql'
```

Expected, as measured on 2026-11-18: `/opt` lists nothing, then `no-docker` and `no-postgresql`.
The journal lives in PostgreSQL under `/opt/fbx/state`, so there is none. **Stop if `/opt` lists
`fbx` or PostgreSQL exists**, and copy the journal off first.

**Step 2. Remove the old resources (destroys; stop line).** `prevent_destroy` cannot be overridden
from the command line, so remove it in a throwaway checkout of the code that made them, commit
`36afcf4c`, and destroy through that checkout's `pilot-tf.sh` with the default profile:

```bash
git -C ~/claude/fbx-exchange worktree add --detach ~/claude/fbx-pilot-old 36afcf4c
cd ~/claude/fbx-pilot-old
sed -i 's/prevent_destroy = true/prevent_destroy = false/' deploy/aws/terraform/pilot/main.tf
grep -c 'prevent_destroy = false' deploy/aws/terraform/pilot/main.tf
AWS_PROFILE=default bash deploy/aws/pilot-tf.sh plan -destroy -var-file="$HOME/.config/fbx/pilot.tfvars" -var exchange_ami=ami-0aa74bed6520568b7
AWS_PROFILE=default bash deploy/aws/pilot-tf.sh show | grep -c 'will be destroyed'
```

Expected: `12`; the plan ends `Plan: 0 to add, 0 to change, 41 to destroy.`; the count is `41`.
**Stop if the plan adds or changes anything, or destroys any other number.** Then:

```bash
AWS_PROFILE=default bash deploy/aws/pilot-tf.sh apply
AWS_PROFILE=default bash deploy/aws/pilot-tf.sh state list
```

Expected: `Apply complete! Resources: 0 added, 0 changed, 41 destroyed.`, and `state list` prints
nothing. Check from outside Terraform:

```bash
for b in fbx-pilot-records-primary fbx-pilot-records-backup; do AWS_PROFILE=default aws s3api head-bucket --bucket "$b"; done
AWS_PROFILE=default aws ec2 describe-instances --region us-east-1 --instance-ids i-0984d6f9d31745020 --query 'Reservations[0].Instances[0].State.Name' --output text
AWS_PROFILE=default aws iam list-roles --query 'Roles[?starts_with(RoleName, `fbx-pilot-`)].RoleName' --output text
AWS_PROFILE=default aws budgets describe-budgets --account-id 361248982964 --query 'Budgets[?BudgetName==`fbx-pilot-monthly`].BudgetName' --output text
cd - && git -C ~/claude/fbx-exchange worktree remove --force ~/claude/fbx-pilot-old
rm -rf "$HOME/.config/fbx/pilot-terraform" "$HOME/.config/fbx/old-pilot-exchange-known_hosts"
```

Expected: each `head-bucket` fails `(404) ... Not Found`; the host is `terminated` or
`shutting-down`; no role and no budget is listed. The empty old state stays in the try host's
versioned state bucket as history. If the destroy stops part-way, fix the cause and run the plan
and apply again; never delete the old resources by hand while the old state still lists them.

**Step 3. The state in the pilot account (read-only).** Spec 1p made the bucket and table:

```bash
aws s3api head-bucket --region us-east-1 --bucket fbx-pilot-tfstate-688090942172 --query BucketRegion --output text
aws dynamodb describe-table --region us-east-1 --table-name fbx-pilot-tflock --query Table.TableStatus --output text
aws s3api list-objects-v2 --bucket fbx-pilot-tfstate-688090942172 --query 'Contents[].Key' --output text
```

Expected, as measured on 2026-11-18: `us-east-1`, `ACTIVE`, and the one key `fbx-pilot/node.tfstate`.
If the bucket or table is missing, run `bash deploy/pilot/state-bucket.sh`. The key
`fbx-pilot/records.tfstate` appears with the first apply.

**Step 4. Plan, check the policies and apply (costs money; stop line).** From a clean checkout of
the commit to deploy, follow "Apply" below with `exchange_ami=ami-0aa74bed6520568b7` (Debian 13,
`debian-13-amd64-20261111-2659`, the image the old host used):

```bash
bash deploy/aws/pilot-tf.sh plan -detailed-exitcode -var exchange_ami=ami-0aa74bed6520568b7
```

Expected: exit 2 and `Plan: 45 to add, 0 to change, 0 to destroy.`: the 41 resources of before
and the four image repositories. A plan of this module against an empty local state gave that count
on 2026-11-18, and a plan with the default profile failed `AWS account ID not allowed:
361248982964`. **Stop if the count differs or anything would change or be destroyed.** Run the
Access Analyzer loop of "Apply", then `bash deploy/aws/pilot-tf.sh apply`. Expected:
`Apply complete! Resources: 45 added, 0 changed, 0 destroyed.`; a second plan exits 0. From here the
pilot account pays the fixed costs in "Applying costs money".

**Step 5. Images (costs money; stop line).** The apply made the repositories; push the deployed
commit to them:

```bash
bash deploy/aws/push-images.sh <commit> pilot
```

Expected: four lines `fbx-<service> 688090942172.dkr.ecr.us-east-1.amazonaws.com/fbx-<service>@sha256:...`.
**Stop if a line names another registry.** Storage is about $0.03 a month per commit. Then point the
pilot's DNS name at the new `exchange_public_ip` and run `pilot-play.sh` twice, as in "Apply".

**Step 6. The owner confirms the alerts mail again.** The new topic in the pilot account has a new
subscription; the old confirmation does not carry over. **Rahul must click the link in the new "AWS
Notification - Subscription Confirmation" mail.** Then run the paging proof in "Apply". Expected:
the subscription ARN is not `PendingConfirmation`, and the forced alarm reaches the mailbox.

**Step 7. The cost tag.** Activate `fbx-part` from the management account once it appears; see
"Activate the cost tag". Spec 1n For the owner item 4: spec 1p's account budget `fbx-pilot-monthly`
(US$150) now counts this slice too, so the owner raises its `budget_usd` in
`$HOME/.config/fbx/pilot-node.tfvars` and applies `deploy/pilot/tf.sh`, or accepts its alerts.

## Apply

`pilot-tf.sh plan` reads `$HOME/.config/fbx/pilot.tfvars` itself and saves the plan to
`$HOME/.config/fbx/pilot.plan`, outside the repository, because it holds `alert_email`; it refuses an
`-out` of its own. `apply` with no other argument, and `show` alone or with `-json`, read that saved
plan. Review it before applying:

```bash
bash deploy/aws/pilot-tf.sh plan -detailed-exitcode -var exchange_ami=AMI_EAST
bash deploy/aws/pilot-tf.sh show
```

Expected: the plan exits 2 and lists only `fbx-pilot-*` resources and the four image
repositories; `show` prints the same plan.

Before the first apply, have IAM Access Analyzer check both bucket policies from the saved plan.
`validate-policy` only reads the policy text and changes nothing:

```bash
for r in primary backup; do
  bash deploy/aws/pilot-tf.sh show -json \
    | jq -r --arg a "aws_s3_bucket_policy.$r" '.planned_values.root_module.resources[] | select(.address == $a) | .values.policy' \
    > "$HOME/.config/fbx/pilot-$r-policy.json"
  aws accessanalyzer validate-policy --region us-east-1 --policy-type RESOURCE_POLICY \
    --validate-policy-resource-type AWS::S3::Bucket --policy-document "file://$HOME/.config/fbx/pilot-$r-policy.json" \
    --query 'findings[].[findingType,issueCode,findingDetails]' --output text
done
```

Expected: no `ERROR` or `SECURITY_WARNING` finding for either bucket. The primary shows one
`WARNING WILDCARD_WITHOUT_LIKE_OPERATOR`: its `RequireIfNoneMatch` compares `s3:if-none-match` with
the literal header value `*`, which is meant. Stop on any other finding and fix the module; do not
apply. Then:

```bash
bash deploy/aws/pilot-tf.sh apply
bash deploy/aws/pilot-tf.sh output
```

Expected: `apply` ends `Apply complete!`; a second plan exits 0.

### Automatic applies and drift

`.github/workflows/infra-pilot.yml` runs on the `fbx-deploy` runner, in the `deploy-pilot` queue, so
it never overlaps a rollout. A push to main that touches the module or `pilot-tf.sh` runs
`deploy/aws/tf-auto.sh plan`, then `apply`. The plan is judged by `deploy/aws/pilot-plan-class.py`.
Only a plan judged `safe` is applied, from its saved file, and the next plan must then be empty. Any
other change stops the run and opens a `deploy-halt` issue. That issue holds every automatic deploy
until it is closed. To clear it, run the steps above by hand from the same commit, then close the
issue. Each day the same plan runs, and never applies. A plan that is not empty opens or updates the
one `infra-drift` issue; an empty plan closes it. The log and the issues show only counts, resource
types and names. The full plan JSON stays in `$HOME/.config/fbx/pilot-auto/` on the runner.

### The GitHub release role

`deploy/aws/terraform/release` makes what a GitHub-hosted job needs in the pilot account: GitHub's identity
provider, the roles `fbx-pilot-images` and `fbx-pilot-release`, the private bucket for the build cache and
release files, and the endpoint a release reaches the host's SSH through. The module has its own state,
so the automatic applies above never touch it, and an IAM change is always a person's:

```
AWS_PROFILE=fbx-pilot deploy/aws/release-tf.sh plan
AWS_PROFILE=fbx-pilot deploy/aws/release-tf.sh apply
gh variable set FBX_PILOT_IMAGES --body hosted
```

The images role and bucket added 10 resources (9 when the account already held the provider). The release
role and its tunnel add 7 and change none. From then on `pilot-images.yml` builds the images of each merge.
To go back, delete the variable: `gh variable delete
FBX_PILOT_IMAGES`; the deploy runner builds them again.

**Releases from a hosted runner.** Put the inputs in the bucket, then switch:

```
AWS_PROFILE=fbx-pilot deploy/aws/release-runner.sh seed
gh variable set FBX_RELEASE_RUNNER --body hosted
gh workflow run deploy-pilot.yml --ref main
```

`seed` copies the host's pinned key, the SSH key, the invite list, the SMTP file, the age recipients, the Terraform
outputs and the last three rollouts' records. Run it again when one of them changes, such as a new invite. The records
and full logs of hosted releases are in the bucket under `state/`; read them with
`AWS_PROFILE=fbx-pilot aws s3 cp --recursive s3://fbx-pilot-release-688090942172-us-east-1-an/state/logs/ .`.
To go back to the home runner, delete the variable: `gh variable delete FBX_RELEASE_RUNNER`. Keep the home runner until
one hosted release was live and closed.

### Activate the cost tag

The budget counts only costs tagged `fbx-part=records`, and AWS shows a new tag key to Billing up to
24 hours after the first tagged resource. Only the organization's management account can activate
a cost allocation tag, so these two calls use the default profile. Once the key appears, activate it:

```bash
AWS_PROFILE=default aws ce list-cost-allocation-tags --region us-east-1 --tag-keys fbx-part --query 'CostAllocationTags[].[TagKey,Status]' --output text
AWS_PROFILE=default aws ce update-cost-allocation-tags-status --region us-east-1 --cost-allocation-tags-status TagKey=fbx-part,Status=Active
```

Expected: the first call lists `fbx-part`, `Inactive` before activation; after the second, it
answers `Active`. Until it is listed, wait and retry; the budget reads $0 meanwhile. A day or two
after activation, confirm the budget sees spend:

```bash
aws budgets describe-budget --account-id 688090942172 --budget-name fbx-pilot-records-monthly --query 'Budget.CalculatedSpend.ActualSpend'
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
aws budgets describe-budget --account-id 688090942172 --budget-name fbx-pilot-records-monthly --query 'Budget.[BudgetLimit,TimeUnit]'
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
bash deploy/aws/pilot-tf.sh plan -detailed-exitcode -var exchange_ami=AMI_EAST -var verifier_ami=AMI_WEST
bash deploy/aws/pilot-tf.sh show
bash deploy/aws/pilot-tf.sh apply
bash deploy/aws/pilot-play.sh <commit>
```

Expected: the plan adds only the verifier instance, its Elastic IP, key pair, security group with
its two rules and instance profile, and changes nothing else; `pilot-play.sh` then configures both
hosts. This adds about $17.30 a month. **Stop if the plan destroys or replaces anything** (it must
say `0 to destroy`): a command-line `-var` now wins over `pilot.tfvars`, and
`aws_instance.verifier` has no `ignore_changes`, so a `verifier_ami` other than the running
verifier's would replace it.

## Shell helpers

The proofs switch roles. Run them from a shell with `export AWS_PROFILE=fbx-pilot`:

```bash
export AWS_PROFILE=fbx-pilot
P=fbx-pilot-records-primary-688090942172-us-east-1-an
B=fbx-pilot-records-backup-688090942172-us-west-2-an
MFA_ARN=<the ARN of a TOTP device on your management-account user>
as_role() {
  local creds code
  read -r -p "MFA code: " code
  creds="$(AWS_PROFILE=default aws sts assume-role --role-arn "$(bash deploy/aws/pilot-tf.sh output -raw "$1_role_arn")" --role-session-name "pilot-$1" \
    --serial-number "$MFA_ARN" --token-code "$code" --query Credentials --output json)"
  env -u AWS_PROFILE \
  AWS_ACCESS_KEY_ID="$(jq -r .AccessKeyId <<<"$creds")" \
  AWS_SECRET_ACCESS_KEY="$(jq -r .SecretAccessKey <<<"$creds")" \
  AWS_SESSION_TOKEN="$(jq -r .SessionToken <<<"$creds")" "${@:2}"
}
```

`as_role operator aws s3api ...` runs one call as the operator. Your management-account user needs
`sts:AssumeRole` on the role and a TOTP code. With only a security key, switch to the role in the
console and run the same call in CloudShell. The writer and verifier roles trust EC2 alone, so their calls run on their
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
backup's `OnlyReplicasWrite`; one `Enabled` rule `pilot-records` to `arn:aws:s3:::fbx-pilot-records-backup-688090942172-us-west-2-an`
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
fail `AccessDenied`, even with the `fbx-pilot` profile's administrator role. Release both holds with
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
  --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Deny","Action":"s3:ReplicateObject","Resource":"arn:aws:s3:::'"$B"'/*"}]}'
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
| Same buckets | `FBX_BACKUP_BUCKET=fbx-pilot-records-primary-688090942172-us-east-1-an` | the same |
| Unreadable bucket | `FBX_BACKUP_BUCKET=fbx-pilot-records-missing` | `bucket fbx-pilot-records-missing: ...` |
| Wrong account | `FBX_BACKUP_ACCOUNT_ID=000000000000` | `bucket fbx-pilot-records-backup-688090942172-us-west-2-an: ...` |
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

## Production records (plan 1zze)

The real-money instance is not the pilot. It has its own AWS account, its own module
`deploy/aws/terraform/production`, its own state `fbx-production/records.tfstate` and its own
wrapper `deploy/aws/production-tf.sh`. **Applying it costs about $25.83 a month fixed and about
$32.71 in the first month with `verifier_host` false** (plan 1zze section 8). The owner approves
that spend before the first apply; this runbook does not make the decision. Nothing in the pilot's
sections above runs against production: `pilot-tf.sh`, `pilot-play.sh`, `pilot-rollout.sh` and
`push-images.sh pilot` refuse every account but 688090942172, and `pilot-wipe.sh` acts only on a
host that proves it is the pilot's certification host.

**The account.** Production is a standalone AWS account, in no organization (plan 1zze section 2).
Creating it, with its own root email and payment method, is the owner's action. Preflight P12
refuses organization membership, any SAML or OIDC identity provider in the account, any role that
trusts anything outside it, and an `OrganizationAccountAccessRole` session. The owner signs in as an
IAM user with MFA.

**What the wrapper and preflight are.** Guard-rails against mistakes, stale inputs and drift, not a
defence against someone who controls this machine: that person can run `terraform` directly.

**Owner inputs**, in `$HOME/.config/fbx`, outside the repository:

- `production-account-id`: the production account's twelve-digit ID (never 688090942172 or 361248982964);
- `production-ssh.pub` (not the pilot's `try-host-ssh.pub`, which must be present to compare) and
  `production-operator-cidr` (one /32);
- `production-recovery-recipients`: the owner's age public keys for the sealed secrets (B2), none
  shared with `pilot-recovery-recipients`, which must be present to compare;
- `$HOME/.config/fbx/production.tfvars.json`, mode 0600, outside the repository:

  ```json
  {
    "budget_email": "<the address the monthly budget mails>",
    "budget_usd": "<the approved monthly AWS spend in USD>",
    "exchange_ami": "<a Debian x86_64 AMI in us-east-1 in the production account>",
    "production_domain": "<the production origin's host name>",
    "alert_subscription": null
  }
  ```

  `alert_subscription` stays `null` until slice 28 sets the agent's endpoint (plan 1zze section
  6b); alarms stay unarmed (`alarms_armed` false) until then. `verifier_host = true`, which opens
  custody, is refused until both are set. `production-tf.sh` passes
  `production_account`, `operator_cidr` and `ssh_public_key` from the files above as the last
  `-var`, and `check/runbook_tfvars.py` keeps this list complete.

**State, once:** with a profile `fbx-production` whose session P12 accepts,
`AWS_PROFILE=fbx-production bash deploy/aws/production-state-bucket.sh`. Expected:
`fbx-production-tfstate-<account>`, with TLS-only and other-account denies on the bucket, and a
lock table with deletion protection and point-in-time recovery. It refuses the same endpoint
settings as the wrapper below.

**The apply** (the one owner-authorised command; the first two lines only read):

```bash
export AWS_PROFILE=fbx-production
bash deploy/aws/production-tf.sh plan -detailed-exitcode
bash deploy/aws/production-tf.sh show
bash deploy/aws/production-tf.sh apply
```

The wrapper accepts exactly these commands, `show -json` and `output`. It refuses to run with
`TF_CLI_ARGS*`, `TF_WORKSPACE`, `TF_VAR_*`, `TF_CLI_CONFIG_FILE`, `AWS_ENDPOINT_URL*`,
`AWS_S3_ENDPOINT`, `AWS_STS_ENDPOINT`, `AWS_IAM_ENDPOINT` or `AWS_DYNAMODB_ENDPOINT` set, with a
`provider_installation` block in `~/.terraformrc` or `~/terraform.rc`, or with any `endpoint_url` or
`[services ...]` section in the shared AWS config or credentials file it would use, even in a
profile it does not use; if yours has one for local work, point `AWS_CONFIG_FILE` (and, if needed,
`AWS_SHARED_CREDENTIALS_FILE`) at a production-only file that holds just `[profile fbx-production]`. It runs
Terraform with `TF_CLI_CONFIG_FILE=/dev/null` and `init -lockfile=readonly`. The lock file covers
linux_amd64 (this machine and the build server) by `h1:` hash and every published platform package
by `zh:` hash; on another platform, stop: add it with `terraform providers lock -platform=<os_arch>`
in a reviewed pull request first. Each call refuses other
accounts first, then runs `deploy/aws/production-preflight.py`, which prints
`PASS` or `FAIL` for items P1 to P12 (plan 1zze section 6) and stops on any `FAIL` before
Terraform runs. P11 fails on main today, by design: the exchange host keeps metadata hop limit 2
for its bridged containers, so the apply waits for issue #496's guard in the play (plan 1zze
section 6a). `plan` writes `production.plan.provenance.json` beside the plan (the checker never
does); `apply` refuses unless it matches this clean checkout (commit, module tree and real path),
the account, the three operator input files as they were at plan time, and the plan file. Plan
again after changing any input; `plan` itself refuses, keeping no plan, if an input changes while
Terraform plans. It accepts
creates, and updates only of the attributes `deploy/aws/terraform/production/updates-allowed.json`
lists for an address (arming the alarms is the first entry); any other update needs a reviewed pull
request adding its pair, and a delete or replace is never applied. A resource left tainted by a
partial first apply plans as a replace: stop, record the plan and open an issue; if a reviewer and
the owner agree the resource is intact, the owner runs `terraform untaint <address>` once by hand,
recorded with the evidence, and plans again through the wrapper.
Expected: the plan exits 2 and lists only `fbx-production-*` names and the five image repositories;
`apply` ends `Apply complete!`; a second `plan -detailed-exitcode` exits 0 (no drift). Run the Access
Analyzer loop of "Apply" above on the saved plan's three bucket policies first, with
`production-tf.sh show -json`.

**Rows 1, 6, 9 and 11 on production.** Run each row above with `P`, `B` and the role names from
`production-tf.sh output` (`fbx-production-records-primary-<account>-us-east-1-an`,
`fbx-production-records-backup-<account>-us-west-2-an`, roles `fbx-production-*`, alarms
`fbx-production-replication-*`, topic `fbx-production-alerts`, rule `production-records`). For row
11, prove the other-account deny is explicit, from the production operator shell:

```bash
aws s3api get-bucket-policy --bucket "$P" --query Policy --output text > /tmp/primary-policy.json
aws iam simulate-custom-policy --policy-input-list '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:*","Resource":"*"}]}' \
  --resource-policy file:///tmp/primary-policy.json --resource-arns "arn:aws:s3:::$P/runbook/x" --action-names s3:GetObject s3:PutObject \
  --caller-arn arn:aws:iam::688090942172:role/fbx-pilot-writer --resource-owner "arn:aws:iam::$(aws sts get-caller-identity --query Account --output text):root" \
  --context-entries ContextKeyName=aws:PrincipalAccount,ContextKeyValues=688090942172,ContextKeyType=string \
  --query 'EvaluationResults[].[EvalActionName,EvalDecision,MatchedStatements[].SourcePolicyId]' --output text
```

Expected: `explicitDeny` for each action, the matched statement being the bucket policy's
`DenyOtherAccounts`; `implicitDeny` would not prove the deny. Then, with the pilot's credentials,
`aws s3api get-object --bucket "$P" --key runbook/x /tmp/x` fails `AccessDenied` with a message
naming an explicit deny in a resource-based policy. Row 9's start-up drill runs on the production
host only before its first deposit.

**Not yet true on production:** the production host play and image push (a later slice); paging
(slice 28); the verifier (plan 1zzd, `specs/001zzd-verifier.md`), so `verifier_host` stays false
and no backup position is published: with `FBX_BACKUP_POSITION=verifier` every custody gate stays
closed.

### Marking an unmarked pilot host

`pilot-wipe.sh` wipes only a host that proves it is the pilot's certification host: `/opt/fbx/phase`
a regular file saying `certification`, `/opt/fbx/host.env` a regular file with exactly one
`FBX_ENVIRONMENT=certification`, and the instance metadata naming account 688090942172. A host the
play refused as unmarked has neither file. Mark it only after checking it is the pilot's, on the
host:

```bash
python3 -c 'import json, urllib.request as u; b = "http://169.254.169.254/latest"; t = u.urlopen(u.Request(b + "/api/token", method="PUT", headers={"X-aws-ec2-metadata-token-ttl-seconds": "60"})).read().decode(); print(json.loads(u.urlopen(u.Request(b + "/dynamic/instance-identity/document", headers={"X-aws-ec2-metadata-token": t})).read())["accountId"])'
sudo sh -c "printf 'certification\n' > /opt/fbx/phase; [ -e /opt/fbx/host.env ] || printf 'FBX_ENVIRONMENT=certification\n' > /opt/fbx/host.env"
sudo /opt/fbx/deploy/pilot-wipe.sh
```

Expected: `688090942172`; then the wipe's `wiped:` line. If the account is any
other, stop: that host is not the pilot's.

## Operating the pilot

- Pages come from the two alarms, the two replication events and, later, the verifier.
- Never run `terraform destroy` expecting the buckets to go: retention outlives the stack, and
  `prevent_destroy` refuses the plan.
- Keep the row evidence (keys, versions, answers, job ID and report) with the pilot records.
- A test journal that ran with `FBX_BACKUP_POSITION=primary` is never recovered from backup: a
  region loss ends it (spec 1c, 'The recovery cut').

### A recorded archive breach

The archive walk (plan 1j section 4.2) found a segment missing, changed or weakly locked. It
recorded the breach in the journal's `archive_walk` row and stopped the exchange. Every later
start refuses with `a walk recorded a breach at segment <key>`. No command clears the row, so a
restart cannot help: the on-call clears one proven to be the bucket's lifecycle expiry, on
certification only, as below. Any other breach goes to the owner.

These steps run on the pilot host from `/opt/fbx/deploy`. Load the stack's settings once, the
same set the recovery's R4 uses, so `$FBX_COMPOSE` is defined for every command below:

```bash
cd /opt/fbx/deploy && set -a && . /opt/fbx/host.env && set +a
export FBX_COMPOSE="-p fbx -f compose.yaml -f compose.identity.yaml -f compose.invites.yaml -f compose.cert.yaml -f compose.pilot.yaml -f compose.pilot-identity.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml"
```

1. Do not restart the exchange or edit the row. Keep the evidence: the row, the refusal lines,
   the exchange's log since the last start, and every version at that key
   (`aws s3api list-object-versions --bucket <bucket> --prefix <key>`).

2. A breach is the lifecycle's, not a deletion or a tamper, only when the versions show:
   - the current version is a delete marker stamped `00:00:00Z` (the lifecycle writes one at a
     midnight; a hand delete carries no such stamp);
   - that midnight is the first at or after the object's creation (`LastModified`, whole
     seconds) plus `FBX_ARCHIVE_EXPIRY_DAYS` days, with no round-up when creation plus the days
     is already a midnight;
   - the exchange host's clock is not behind S3's: `chronyc tracking` on the host reports an
     offset within a second of UTC. The walk counts from the segment's last-record time on the
     exchange's clock while `LastModified` is S3's, so a host clock behind S3's would call a
     removal lawful before S3 could write it. Keep the output with the evidence;
   - no other version of the key holds other bytes or an earlier delete marker.

   The breach recorded at 21:20:45Z on 2026-12-13 met this for `.../00000000000004100197`:
   `LastModified` 2026-12-11T00:00:00Z and the lifecycle's delete marker at
   2026-12-13T00:00:00Z, two days later.

3. On certification only, stop the exchange's own container and leave PostgreSQL up for the
   `psql` below (stopping the `fbx-pilot` unit would take PostgreSQL down too):

   ```bash
   sudo -E docker compose $FBX_COMPOSE stop exchange
   ```

   Then clear exactly that row as the postgres superuser, substituting the recorded values (the
   `WHERE` refuses any other breach; exactly one row must change):

   ```bash
   sudo -E docker compose $FBX_COMPOSE exec -T postgres psql -X -At -v ON_ERROR_STOP=1 \
     -U postgres -d journal -c \
     "UPDATE archive_walk SET breach = NULL, breach_first = NULL, breach_generation = NULL \
      WHERE id = 1 AND breach_first = <n> AND breach = '<the recorded text>' RETURNING id;"
   ```

4. The exchange also latched the same breach in `FBX_DATA_DIR/archive-breach` (the stack's
   `exchange-data` volume, `/var/lib/fbx/archive-breach`) before it tried to record the row. It
   holds `generation=`, `segment=` and `time_unix_micros=`, and is written once and fsynced
   (`crates/fbx-server/src/writer.rs`, `latch_archive_breach`). Keep its output with the evidence.
   Every start reads the file (`with_archive_breach_marker`): present, it logs that rail resumes
   stay refused and latches the startup audit, and a clean walk never clears that latch. A rail
   resume re-reads it, and a file that cannot be read counts as present. Remove it, for the same
   proven case and only with the exchange stopped, using the stack's Compose settings:

   ```bash
   sudo -E docker compose $FBX_COMPOSE run --rm --no-deps -T --entrypoint /bin/sh exchange \
     -ec 'cat /var/lib/fbx/archive-breach; rm -- /var/lib/fbx/archive-breach && sync -f /var/lib/fbx'
   ```

   Clear both the row and the marker, or neither. With the row cleared and the marker left, the
   exchange serves, but every rail resume stays refused until the marker is removed and the
   exchange is restarted: a start latches the marker, and a running writer never clears that
   latch. With the marker removed and the row left, every start still refuses with `a walk
   recorded a breach at segment <key>` and serves nothing. A marker a recovery found is R12's,
   not this step. Once both are clear, restart the whole stack with
   `sudo systemctl restart fbx-pilot` (its unit carries the custody overlay and launch terms that a
   bare Compose command would drop) and wait for its clean startup walk (`archive walk: ... done
   in ... ms` in `sudo -E docker compose $FBX_COMPOSE logs exchange`) before trading resumes.

5. Any other breach — another version, an object that is not the segment's bytes, a weak lock, a
   missing object younger than the expiry, or a marker not at a lawful midnight — is not cleared.
   Tell the owner with the evidence. Production clears nothing yet (a go-live condition): the
   owner decides.

### The database backup disk is filling

The alarm `fbx-pilot-database-backup-disk-exhaustion` fires when the free disk divided by the
recent WAL growth is under 12 hours (`WalExhaustionHours`). The metric
`/opt/fbx/deploy/database-backup-metrics.sh` measures the `pg_wal` directory twice, two minutes
apart, pushes the projection every five minutes, and treats no growth or a checkpoint that shrank
the directory as 100000 hours, so a healthy archive never alarms. It publishes that projection
even when `pgbackrest check` fails (and then exits non-zero), so an archive failure still records
how long the disk has. The alarm means pgBackRest cannot push WAL to S3, usually because S3 or the
CA path is blocked, and PostgreSQL will fill its disk.

1. Read the fault before changing anything:
   `sudo -n /opt/fbx/deploy/database-backup.sh check`, then
   `sudo docker exec -u postgres fbx-postgres-1 df -Pk /var/lib/postgresql/data` and the postgres
   log's `archive-push` lines. The exchange log names the same failure.
2. Restore S3 access: the instance role's `s3:PutObject` on the database backup bucket, the bucket,
   region and endpoint in `/opt/fbx/host.env`, and the resolved endpoint. Or restore the CA path:
   the image's `/etc/ssl/certs/ca-certificates.crt`, and no `PGBACKREST_REPO1_STORAGE_CA_FILE` or
   `PGBACKREST_REPO1_STORAGE_VERIFY_TLS=n` override.
3. Never discard WAL and never turn archiving off: do not delete `pg_wal`, do not run
   `pg_archivecleanup`, and do not set `archive_mode=off` or point `archive_command` at a no-op. A
   missing segment breaks the archive, and the exchange's startup walk refuses to serve.
4. When access returns, repeat step 1 until `check` passes and the next forced WAL archives
   (`/opt/fbx/deploy/database-backup.sh info` shows it). The alarm clears with the next metric. If
   access cannot return before the projection, expand the volume and page the owner; keep the
   stack running so the WAL stays in one place.
5. Confirm: `aws cloudwatch describe-alarms --region us-east-1 --alarm-names fbx-pilot-database-backup-disk-exhaustion --query 'MetricAlarms[0].StateValue'`
   is `OK`, and `WalAgeSeconds` is reported again.

### Archived host backups

Each release leaves a backup in `/var/backups/fbx-<rollout id>` on the pilot host. At the end of a
release (U10, after the smoke passed) the rollout moves backups whose newest file is
older than two days (`backup_archive_after_days` in `pilot-rollout.sh`) and which are not among the
newest ten (`backup_keep_newest`), at most three a release, or six while the local backups total more
than 15 GB (`backup_backlog_gb`), to the database backup
bucket under `host-backups/`, oldest first: `<name>.tar.gz` and `<name>.manifest.json` (name,
compression, bytes, sha256, files, uploaded_at, rollout). The local directory goes only after the object was
downloaded again and its SHA-256 and byte count matched. The backup of the release just made and the
one it replaced stay whatever their age. Any failure leaves the directory in place and says why in the
rollout log; a role without permission skips with `no permission`. It calls AWS as the pilot's other host scripts do: `docker run` of the pinned
`public.ecr.aws/aws-cli/aws-cli` image with the instance role, and packs with `tar` and `gzip`.

List both places: `pilot-ops.sh backup-list`. Fetch one back to the host and check it (set `name`,
`bucket` and `region` from `backup-list` and `/opt/fbx/host.env`; the commands refuse a file whose
checksum differs from the manifest, and a directory that already exists):

```bash restore-archived-backup
dest="${dest:-/var/backups}"
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0}"
tmp="$(mktemp -d)"
docker run --rm "$cli" s3 cp "s3://$bucket/host-backups/$name.manifest.json" - --region "$region" > "$tmp/manifest.json"
docker run --rm "$cli" s3 cp "s3://$bucket/host-backups/$name.tar.gz" - --region "$region" > "$tmp/archive.tar.gz"
want="$(sed -nE 's/.*"sha256":"([0-9a-f]{64})".*/\1/p' "$tmp/manifest.json")"
got="$(sha256sum "$tmp/archive.tar.gz" | cut -c1-64)"
[ -n "$want" ] && [ "$want" = "$got" ] || { echo "checksum differs: manifest $want, file $got" >&2; rm -rf "$tmp"; exit 1; }
echo "checksum verified: $got"
[ ! -e "$dest/$name" ] || { echo "$dest/$name exists already" >&2; rm -rf "$tmp"; exit 1; }
gzip -dc "$tmp/archive.tar.gz" | tar -C "$dest" -xf -
rm -rf "$tmp"
```

The archive needs room for one download in the temporary directory. `pilot-ops.sh health` prints the
backups' total size, count and oldest and newest dates.

Host backups are release-time rollback aids, not the durable record. The durable record of the
pilot's journal is the live PostgreSQL database with its pgBackRest backup in the database backup
bucket (full and differential backups on the `fbx-database-backup-full` and `-diff` timers, and WAL
pushed to S3 as it fills; see "The database backup disk is filling"), which "Recovery (plan 1zp)"
restores. The certification records archive cannot stand in for it: its segments expire after 2
days (`test_expiry_days` in `stack.tf`, `FBX_ARCHIVE_EXPIRY_DAYS=2`), so it cannot rebuild the
journal (spec 1zp section 1, row 2). "Operator changes still to apply" below still lists the backup
timers; confirm they run with `sudo -n /opt/fbx/deploy/database-backup.sh info` on the host.

### Growing the exchange root disk

The exchange host's root disk is `volume_size` in `aws_instance.exchange` (40 GB since issue #524).
A larger `volume_size` is an in-place EBS change: the plan must show `aws_instance.exchange` as
`update in-place`, never a replacement. The disk takes the new size at once, but the root
partition and its file system grow by themselves only at the next boot (cloud-init's `growpart`
and `resizefs`). Grow them online instead, with the stack running:

1. After the apply, wait until the change is `optimizing` or `completed`:
   `vol=$(aws ec2 describe-instances --region us-east-1 --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[0].Instances[0].BlockDeviceMappings[0].Ebs.VolumeId' --output text)`, then
   `aws ec2 describe-volumes-modifications --region us-east-1 --volume-ids "$vol" --query 'VolumesModifications[0].[ModificationState,TargetSize]'`.
2. On the host, read the layout: `lsblk /dev/nvme0n1` (the disk at the new size, `nvme0n1p1` still
   at the old one) and `findmnt -no SOURCE,FSTYPE /` (`/dev/nvme0n1p1 ext4`).
3. Grow the partition, then the file system: `sudo growpart /dev/nvme0n1 1`, then
   `sudo resize2fs /dev/nvme0n1p1` (for `xfs`, `sudo xfs_growfs /` instead).
4. Confirm: `df -h /` shows the new size.

## The pilot host stack (spec 1x)

Run these in order, after the owner's go, from a clean checkout of the commit to deploy, with
`AWS_PROFILE=fbx-pilot`. Each gate must pass before the next step. Pick one rollout id, such as
`pilot-1x-1`, and use it for every step: `deploy/aws/pilot-rollout.sh` records each step's begin
and end in `~/.config/fbx/pilot-rollout-<id>.jsonl`, and its `rollback` reads only that record
(spec 1x section 7).

**Owner inputs, before step 1.**

- `~/.config/fbx/pilot.tfvars` gains `phase = "certification"` and `tester_addresses = [...]`,
  beside `alert_email`, `budget_usd` and `exchange_ami` (W2's gate plans with the file alone).
- `~/.config/fbx/pilot-invites` lists the testers, one address a line, and nothing else.
- The budget ruling of spec 1x section 13 question 7.
- `AWS_PROFILE=default` works for the management account 361248982964; W3 and R3 write the one NS
  record there.

**CI evidence, before W1.** W1 and W8 run `check/ci_release_evidence.sh <commit>` first and refuse
the commit unless the latest FULL CI run on it, or on an ancestor with only docs and page changes
since, is green in every required release job (plan 1zh part 3), and a snapshot run covers it. With `FBX_PILOT_RELEASE`
set to the full commit the host runs, the same engine there also passes with no run. The script reads GitHub with `gh`, which takes the
token from `gh auth login` or from `GH_TOKEN` (`set -a; . ~/.config/fbx/env-host-gh.env; set +a`),
and resolves the repository from this checkout's `origin`. When GitHub cannot be reached, W1 and W8
refuse. FULL runs on every push to `main`; when that run was lost, start one by hand and wait for it:

```
gh workflow run ci.yml --repo rahulgurjar1983/fbx-exchange --ref main
gh run list --repo rahulgurjar1983/fbx-exchange --workflow ci.yml --event workflow_dispatch --limit 1
gh run watch --repo rahulgurjar1983/fbx-exchange <run id> --exit-status
check/ci_release_evidence.sh "$(git rev-parse HEAD)"
```

`--ref main` runs `main`'s head, so the commit to deploy is `main`'s head when the run starts. Push
and manual runs supply release evidence and can wake the deploy job when they pass. The nightly
run includes the suites of class `deep` and its reporter opens an issue when a job is red. To roll
out without evidence, set `FBX_ROLLOUT_WITHOUT_EVIDENCE="<why>"` for W1 and W8; the step records `"evidence":"override"`,
the reason and the script's answer in its `begin` line.

**The upgrade is part of that evidence (plan 1zv).** `upgrade-snapshots` upgrades the release the
pilot runs to the commit and rolls it back, on every push to `main`. The nightly job
`upgrade-rehearsal` tests that check itself. It builds the live stack release and the commit under
test, starts the first on volumes, stops it with the volumes kept, starts the second on them and
compares 15 named checks, then plants six breaks and requires each to fail. It reads the live
release from successful pilot stack deployments and uses `deploy/aws/pilot-release` before the first
deployment. Run `python3 -I check/upgrade_rehearsal.py --plants` to rehearse on an idle box.

### Automatic deploys: every merge to main deploys itself

Every push to `main` runs the release checks and starts `upgrade-snapshots` on a GitHub-hosted
runner. The snapshot job checks an upgrade from the pilot's live stack release to the merged commit
and a rollback (`check/upgrade_rehearsal.py --rollback`). When `FBX_PILOT_IMAGES` is `hosted`, the push
also starts `pilot-images`. A merge, a green release CI run, a green `upgrade-snapshots` or
`pilot-images` run on `main`, and the 15-minute schedule each wake `.github/workflows/deploy-pilot.yml`.
A manual run on `main` can also start it. It runs `deploy/aws/auto-deploy.sh` on the runner labelled
`fbx-deploy`, one run at a time. A run picks the newest eligible commit. The script:

- stops quietly while an open issue carries the label `deploy-halt` (issues titled
  `deploy-halt (plan):` from before this rule are ignored, never closed or edited by the runner);
- reads the newest `pilot` deployment first. If it ended `failure` or `error`, or still shows in
  progress, the run needs a closed `deploy-halt` issue whose title names `[rollout <id>]`. With none, it
  opens one and stops;
- deploys `main`'s head, or, while its checks still run or when they failed, the newest older commit
  whose evidence is all green. A merge during a release stops nothing. It goes from the last successful stack deployment, read across every page of the
  deployments. A deployment's kind is the first word of its `success` status description, `stack`
  or `page`. The pointer file `deploy/aws/pilot-release` counts only before the first deployment,
  and only once `pilot-rollout.sh <id> runs <commit>` confirms the host runs it. Otherwise the run
  opens a `deploy-halt (bootstrap)` issue and classes, rehearses and deploys nothing;
- classifies the change first with `deploy/aws/rollout/auto_input.py`, passing `--page-live` when a page
  release is live on top of the last stack deployment, so the stack input lists the task that removes
  it. With no BLOCKING stop `auto_input.py` answers `AUTO tooling`, `AUTO page` or `AUTO stack` and
  one `NOTE <name>:
  <why>` line per REVIEWED stop; any BLOCKING stop answers `PLAN <name>,<name>` with one `<name>:
  <why>` line per name below and stops;
- for `AUTO tooling`, does nothing on the host. The range changes only docs, specs, checks, CI
  workflows or the operator scripts named in `check/ci_release_evidence.py` (`INERT_OPERATOR`), with
  no image input, setting, migration, file shipped to the host or reviewed stop. The run records a
  deployment with the description `tooling <id>` and stops. It does not touch the exchange's
  container or database, the page or the host lock. A tooling deployment is not the base of the next
  release: the next range starts from the last page or stack release and includes the tooling
  commits. Anything the classifier cannot prove is tooling takes the page or stack path;
- for a page-only change, asks only the page evidence (`ci_release_evidence.sh page`). If that says
  the full path is needed, the change deploys as a stack. If `page-release.sh` itself exits 3, the
  page deployment is marked `inactive` and the change goes through the stack path below from its
  evidence checks, with its own deployment record, before any stack rollout;
- after a failure a person resolved (a closed halt for the newest deployment), reads the page state
  from the host with the read-only `pilot-rollout.sh <id> page-state` (the host's `page.env`) instead
  of the deployment history, and passes `--page-live` only when it names a page release;
- for a stack change, deploys only when `needs-snapshots` answers `no`: a fresh green snapshot run
  covers the change, or no run does and the pilot's release holds the same engine (the same exchange
  image sources, migrations, data services and settings files). A snapshot run on the head that is
  queued or running prints `WAIT` first, whatever the answer. On `yes`, one new run starts and
  prints `WAIT` when the head has no run, its newest one failed or was cancelled, it upgraded from
  a release the pilot has left, or it is older than the 36-hour freshness limit. After a second
  failed or cancelled run on the same head the run prints `PLAN upgrade-check`, opens one
  `deploy-plan` issue naming both runs and starts no third: a pull request removes the cause, or, for a
  fault of the runner, a person starts one more with `gh workflow run upgrade-snapshots.yml --ref main`,
  and a green one lets the head deploy. A green run started since the pilot moved that still does not
  cover the release ends the run 1. A red run and a green one after it on the head leave a
  `NOTE upgrade-check` in the deployment's payload. A check not started an hour after it was asked for
  opens one `deploy-plan` issue, and the runs keep waiting. The head's own run alone judges it, so a
  later merge's check never stops a rollout under way. Then the stack needs the CI evidence gate;
- pending CI prints `WAIT`; failed CI ends the run 1 with no halt, so a later green commit may deploy;
- waits while `pilot-images.yml` still builds the commit's images on a GitHub-hosted runner, and takes them as
  they are when it ended green;
- without such a build, while a stack change waits, pushes its images to the registry once (`images-ahead-<commit>.log` beside
  the other logs), so W1 finds them and builds nothing;
- runs `pilot-rollout.sh <id> all <commit> <input> --wait`, or `page-release.sh` for a page-only change;
- records the deployment as in progress, then success, failure, or inactive for a decline (below).

Before it looks for anything to deploy, a run makes the late reading, once per rollout:
`pilot-rollout.sh <id> late` for the last stack rollout, from 70 minutes after its restart (U7 began).
It changes nothing on the host, and no release waits for it. It is `ok` only when the exchange is the
process U7 saw (same start time, 0 restarts), the new process's own snapshot is in the journal and no
records snapshot failed. Anything else opens one `deploy-plan` issue, or updates the open one, and
deploys go on:

- `late-restarted`, `late-gone`, `late-failed`: check the host (`pilot-rollout.sh <new id> probe`,
  `/v1/markets` answers 200). A snapshot that failed under 20 minutes ago is only read again;
- `late-breach`: a snapshot failed, worked again and a newer one is in the journal (issue #384). The
  rollout's record keeps a `late breach`;
- `late-unread`: three or more runs in a row over at least 20 minutes had no readable answer. Each miss
  is a `late unread` line in the rollout's record, with the error.

Just before a newer stack rollout begins, the same reading is made of the older one whatever its age
(`late now`), because the restart takes its log away. A decline or a page release
restarts no exchange and leaves the late reading due. `~/.local/state/fbx-deploy/late-checks` names the rollouts already read, and
`late.log` beside it holds the answers. A rollout run by hand gets it only once it is recorded as a
deployment. A rollout that halted and was finished by hand is not read, because a halt names
it: from 70 minutes after U7 began run `AWS_PROFILE=fbx-pilot deploy/aws/pilot-rollout.sh <id> late`
yourself.

The beat of all this is `fbx-deploy-tick.timer`, a user timer on the deploy box that starts a run at
:07, :22, :37 and :52. GitHub's own schedule fires only every few hours. If the timer stops, only
merges start runs and a late reading waits. `systemctl --user list-timers fbx-deploy-tick.timer`
shows its last and next start, `gh run list --workflow deploy-pilot.yml --limit 5` the runs.

The Actions log shows no text from any tool: only `<step> PASS`, `<step> FAIL`, `<step> SKIP`,
`<step> STOP exit <n>`, `<step> DECLINED` from the rollout, for the step ids listed in `auto-deploy.sh` (every step
`pilot-rollout.sh` dispatches, and `page-release`), and the script's own fixed lines (`WAIT`, `AUTO`, `PLAN`,
`NOTE`).
The full log stays on the deploy runner in `~/.local/state/fbx-deploy/<id>.log`, mode 600 in a
directory of mode 700.

If W8 passed and a later check fails, the automatic rollout closes its id and drops its own host
lock. The deployment gets a `success` status with description `stack <rollout id>` to record the
commit the pilot runs. The workflow fails and opens a `deploy-plan` issue with the failing step and
exit. Later releases use that commit as their starting point while the issue is open. If the lock
drop cannot be confirmed, the deployment still records the live commit and a `deploy-halt` issue
asks a person to check the lock.

Other failures record a failed deployment and open a `deploy-halt` issue, which blocks later
deploys until a person closes it. Both kinds of issue carry the rollout id, the failing step, a
reason code, the run link and the log path. The runner leaves tool output in the log and performs
no automatic rollback.

A decline is not a failure. The steps before the play are the ones `all` runs before W8: U1, U2,
U3, W1, U4, U6 and C2. W8 runs the play. When `all` stops at one of them, it drops its own
host lock (`lock.sh drop rollout-<id>`) and prints `DECLINED <step>: <reason>` after the FAIL and
STOP lines. `LOCK none` also counts, for a stop before U1 took the lock. If another owner holds the
lock, or the host does not answer, it prints `NOT DECLINED <step>: ...` and the stop is a failure.
A U1 stop that says the host is not what the records say is a failure too, a blocking halt, never a
decline. These are the U1 refusals that start `live is not the release` or `the host's host.env names
an image variable` (`runs_from`), that start `the host does not say` (`readers_first` on
`compressed_snapshots`, `rules_first` on `journal_rules` and `ambiguous_not_paid`), and that end
`the owner decides` (`rules_first` on an ambiguous `not_paid`, `page_kept` on a `page.env` with no
page commit or with an image that is not ECR's for it). So are the `page_kept` refusals that start
`the host runs no page release`, `the host runs a page release` or `the pilot's page runs`, and the
`rules_first` refusals that contain `, but its writer image` or `, but its FBX_EXCHANGE_IMAGE is not
an fbx-exchange image named by its digest`. U1 prints `NOT DECLINED U1: the host is not what the
records say`; it took no lock, so there is none to drop. Every other stop before W8 declines: it
leaves the host untouched, and what it says about the host matches the records or is a check on
the commit or the input. Some of those U1 refusals no retry can fix, such as a release
without the readers or a capability marker it needs, or an input whose tasks do not match the diff.
They are retried under the back-off below with only the non-blocking notice, by design: the fix is a
new head, and a new head starts with no back-off.
A failed W8 keeps the lock, as does a stop at U6 or C2 when resuming a rollout whose W8 failed.
When the rollout's last step line is that
`DECLINED` line, right after the `STOP` of the same step, `auto-deploy.sh` records the deployment
`inactive`. The description is `declined <id> at <step>: <code>`, where the code is
`stale-before-record` or `refused`; no tool text
goes to GitHub. It opens no halt and ends 0, and the next run tries the head again with a new id.
The rollout journals a `declining` event before it asks the host to drop the lock, and a `declined`
event once the drop is done, so a kill between the two still leaves a record that refuses a resume.
That rollout id never runs again: `all`, any step from U1 to W8 or U9 run by itself, and every step
that takes the host lock refuse it and say to start a new rollout id, because the host may have
changed since its U1 and it may no longer hold the lock. Its STOP line says so too, and so does C2's
stale-record refusal before W8. After a `NOT DECLINED` stop (only `declining` journaled), a person
checks the host lock before a new rollout id starts.
A declined deployment is never a release, for `auto-deploy.sh` and for `pilot_release.py` alike, and
it does not end the pointer-file bootstrap. It is not the newest deployment either: after a failure a
person resolved, a decline leaves it resolved, so the next run still reads the page state from the host. After
three declines in a row of one head, the run opens one `deploy-plan` issue titled
`deploy-plan: <sha12> declined three times`. Later declines update its body with the count. It
blocks nothing, and the runs go on trying, with a back-off so that a decline that persists does not
leave a new backup directory on the host every 15 minutes: after one decline of a head the next run
tries at once; after two or more in a row it prints `WAIT decline back-off: ...`, ends 0 and starts
nothing until `decline_wait_s` (1800 s) has passed since the newest decline's status was created,
doubling with each further decline up to `decline_wait_max_s` (21600 s, 6 hours). The bounds are
named at the top of `auto-deploy.sh`, and the count and time come from the deployment records alone.
A new head starts with no back-off.

There is no acceptance step after merge. `auto_input.py` splits every stop by name alone:
REVIEWED stops are `stack-unit`, `sshd`, `chrony`, `resolver` and any `host-commands:*`; the deploy
goes on with no person and prints a `NOTE <name>: <why>` line for each, in the run log and in the
deployment record's payload under `reviewed_stops` (one `{name, why}` per stop, untruncated); the
deployment description keeps `stack rollout <id>` or `page rollout <id>` and the count of reviewed
stops. Changing `sign_up` between `open` and `invited` in `deploy/aws/pilot-settings.json` is an
`AUTO stack` release with one `NOTE sign-up` line. A declaration that is only ADDED (new `pub const` lines whose names hold `FORMAT` or `RULE_VERSION`, every old line still present and unchanged) is not a stop: it prints one `NOTE record-format-added` line that lists the new lines, as the code learns a version it does not yet use. It stays the BLOCKING stop `record-format` when an old line is changed or removed, an added line is in `crates/fbx-server/src/writer.rs` or reuses a name that exists, or a line in `writer.rs` that holds `FORMAT` or `RULE_VERSION` changes. The tool cannot see which value the live writer uses through other code, so a change that makes it use a new version elsewhere is left to review; the first start of a format-3 generation on the pilot (the activation) is still a planned step and is not automatic. All other stops are BLOCKING (record-format and any
`record-format:*`, launch-terms, wipe, sign-up (opened by a file, or neither `open` nor `invited`), unclassifiable-*, removed-setting:*,
unplaced-setting:*, edited-migration:*, non-additive-migration:*, unclassed-task:*,
protected-line:*, pilot-settings:*, format-switch (the `format3_switch` or `format2_step` key of `deploy/aws/pilot-settings.json` changes, on or off), first-backup, writer-path, approval-without-change, approval-invalid, and any future name; an exact approval turns a few of them into a NOTE, see "Approving a planned change"). A BLOCKING stop answers
`PLAN <names>` with its why lines and stops; the runner opens one issue per head and kind labelled
`deploy-plan`, titled `deploy-plan: <sha12> cannot deploy` for a PLAN, with the why lines and that
the only way on is a pull request that removes the cause. An open `deploy-plan` issue of the same
kind and head stops a second one; any other open `deploy-plan` issue never stops a run: every run
classifies main's head afresh, and the runner closes no issue. A classifier error before launch
(any exit other than 0 or 3, or a `PLAN` outside the names contract) opens its own per-head issue
titled `deploy-plan: <sha12> input error`. If the `deploy-plan` label or issue cannot be created,
the run ends non-zero with one line saying which call failed and launches nothing.

Pull request CI runs the same classifier on merge-base..head in both page states in the `docs` job:
a BLOCKING stop fails the job and prints its `PLAN` and why lines; `AUTO` and `NOTE` lines go to
the step summary. A pull request fixes a blocked head. The runner ignores legacy `deploy-halt (plan):`
issues. A `deploy-halt` for a failure blocks releases until a person closes it.

Two recorded gaps: a pull request that restores a BLOCKING change already on main fails the CI
step on its own diff; a first page-only release with no stack record strands the baseline.

#### Approving a planned change

A blocking stop cannot merge. When the owner approves ONE specific planned change, that change releases itself as an ordinary merge, and nothing else gets through. The approval is an entry in `deploy/aws/rollout/approved-stops.json` (a JSON list, empty by default):

```
{"stop": "format-switch", "evidence_sha256": "<64 hex>", "date": "2027-01-01", "reason": "one line", "rehearsal": "path or run id"}
```

1. Make the change in a pull request. CI prints the blocked stop names.
2. Print the evidence hash of each pending stop: `python3 -I deploy/aws/rollout/auto_input.py --evidence "$(git merge-base origin/main HEAD)" HEAD` prints `EVIDENCE <stop> <sha256>` and the evidence behind it. Only `format-switch`, `launch-terms`, `record-format`, `record-format:*`, `pilot-settings:*`, `non-additive-migration:*`, `writer-path` and `approval-rules` can be approved; every other stop cannot.
3. Add the entry in the SAME pull request as the change, commit, and re-run step 2 on the final tree (the hash covers the change, not the commit).
4. At pilot stage the entry is enough: nothing more is needed and nothing is re-run. For real money the owner opens the pull request on GitHub, signed in as `rahulgurjar1983`, chooses Review changes, Approve, and submits, on the latest commit. The approval counts only if the review is on the pull request's head commit, its state is still APPROVED (not dismissed, not followed by a change request), the reviewer is not the pull request's author, and the reviewer's login is listed for `deploy/aws/rollout/approved-stops.json` in `.github/CODEOWNERS` as it is on the base side of the range (a CODEOWNERS change in the same pull request does not count). A new push makes the review stale: approve again.
5. For real money, until the review exists the check `no blocking deploy stop may merge` is red with `approval-not-reviewed` and the reason. Approving does not start the check by itself: re-run it (Re-run jobs on the pull request's Actions run) and it passes.

Pilot stage and real money. The owner decided on 2027-01-01: "no owner review needed at pilot stage" (and "Don't worry about trust at pilot stage, you and I have access, others outside the network do not, so rely on environment segregation, identity access management to control this"). So while the pilot is a test-money exchange, a matching entry is enough: it must exist, match the evidence hash exactly, be new in the range and be at most 14 days old, and the deploy log and pull request summary print `NOTE approved-stop <name>: <reason> (approved <date>) (pilot stage: no owner review)`. The gate decides the stage from the range head alone (`pilot_stage` in `deploy/aws/rollout/approvals.py`), with no flag to set. The stage is pilot stage only when all of these hold at the head: `deploy/aws/launch-terms.sh` names a non-empty `faucet_assets` list (the faucet is on) and every `rail` it names is a test network (`BTC/bitcoin-testnet4`, `ETH/ethereum-sepolia`, `USDT/ethereum-sepolia` or the regtest and anvil rails; no rail at all also counts); every `FBX_PILOT_PHASE=` in `deploy/aws/pilot-rollout.sh` and `deploy/pilot-cert/rollout.sh` is `certification`; and every `FBX_ENVIRONMENT=` in `deploy/aws/ansible/host.yml` is `certification`. Any other fact, or a fact the gate cannot read, means real money: the owner's review described in step 4 is required again, by itself, with the reviewer `rahulgurjar1983`. A change that turns real money on (a real-money rail in the terms, the faucet off, the production phase) is itself a blocking stop, and its head already declares real money, so it needs the reviewed approval. The owner's approval of the change to this rule, given the same way, is the last one needed at pilot stage.

The gate checks the review itself and does not assume any repository setting. At pull-request time `check/ci_deploy_class.sh` gets the pull request number (`FBX_APPROVAL_PR`) and reads its reviews with `gh api`; the head of the pull request must be the head of the range. At deploy time (`auto-deploy.sh`, range since the last release) it finds the commit that added the entry, asks `gh api repos/{owner}/{repo}/commits/<sha>/pulls` for the merged pull request into `main` and applies the same rule to it. A direct push, no pull request, no review, an API error or an answer it cannot read blocks the release as `approval-not-reviewed`; nothing is skipped or warned about. Because the review is on the head commit, it is newer than every commit that changed the approval file or the approved lines, and the evidence hash is recomputed on the merged tree in the same run.

The CODEOWNERS entry adds a second guard: set the repository setting Settings, Branches, the rule for `main`, "Require review from Code Owners". Read on 2027-01-01 (`gh api repos/rahulgurjar1983/fbx-exchange/branches/main/protection`): the rule already requires a pull request with `required_approving_review_count` 0 and `require_code_owner_reviews` false. The documentation treats the two fields as separate, so the option should bind only pull requests that touch an owned file while others keep merging with no review, but this was not tried (no setting was changed); turn it on, open a pull request that touches nothing owned and check that it still merges by itself. The gate works without it.

Who can approve: the code owner is `@rahulgurjar1983`, the owner's own GitHub account. Every pull request from this machine is opened as the login `rahulgurjar`, and GitHub does not let an account approve its own pull request, so the approval comes from `rahulgurjar1983`: sign in to GitHub as that account in a browser, open the pull request and approve it on its latest commit.

The rules themselves are gated. A change to who owns `deploy/aws/rollout/approved-stops.json` or `.github/CODEOWNERS` (the effective owners of either path, read from `.github/CODEOWNERS`), to `deploy/aws/rollout/approvals.py` (the approval file's location, schema, expiry and the review check all live there), or to a line of `auto_input.py` that names `approvals` or `settle` (how the verifier is called) is the blocking stop `approval-rules`. It is approvable only through the same mechanism, and the reviewer must be an owner in the CODEOWNERS file on the BASE side of the range, so a pull request cannot name itself as its own approver. `python3 -I deploy/aws/rollout/auto_input.py --evidence <from> <to>` prints its hash. The stop is off for a range whose base does not hold `approvals.py` yet, which is how the pull request that introduced these rules merged: nothing existed to weaken. A comment or a change that leaves the owners of both paths the same is not a stop.

The limit that remains: the gate cannot tell the owner from a tool using his login; it only ensures that an approving review by a different code-owner login exists on the head commit. Agents cannot approve as long as no credential for `rahulgurjar1983` is ever placed on this machine: the `gh` logins here are `rahulgurjar`, which cannot approve its own pull requests and is not the code owner. Never store a `rahulgurjar1983` token, key or browser session here; that one rule is what keeps the barrier real.

What the hash covers, per stop: the stop name and a sorted list of parts, as canonical JSON (sorted keys, no spaces), hashed with SHA-256. A settings stop (`format-switch`, `pilot-settings:<key>`, `record-format:<key>`) holds the key with its old and new value. A declaration stop (`record-format`) and any stop caused by changed lines (`format-switch` places, `writer-path`) hold the sorted removed and added lines. `launch-terms` and `non-additive-migration` hold the SHA-256 of each changed file as it is in the commit. A different value, an extra changed key or line, or a different file gives a different hash and the stop blocks as before.

How it behaves: a matching entry turns the stop into `NOTE approved-stop <name>: <reason> (approved <date>)` in the deploy log and the pull request summary; the release runs as for any merge. An entry applies only when it is added in the range being classified, so it cannot be used again, and a pull request that adds an entry matching no stop in its range is blocked (`approval-without-change`). An entry already in the last release that matches nothing prints `NOTE unused approval`. An entry older than 14 days (`APPROVAL_DAYS` in `auto_input.py`, counted to the commit date) does not approve, and the self-test `the_committed_approval_file_holds_no_entry_older_than_the_approval_window` fails while one stays in the file: remove it in a follow-up (removing an entry needs no approval; it causes one stack release because the file is under `deploy/`).

Why the same pull request: the gate runs on the range of a pull request and again at deploy time on the range since the last release. An approval in the same pull request is in both ranges together with its change, is reviewed next to it, and cannot wait unused for a different change. An approval-only pull request would need its own rule and would leave an open approval in main.

The `writer-path` stop: host commands pass as NOTE lines, but a play task or host script runs as root and can write the reader floor or grant the writer a function (for example `psql` with `schema_floor` or `GRANT`), which changes what the live writer may write. An added line in `deploy/` that names `schema_floor`, a SQL `GRANT`, `fbx_append*`, `format_upgrade` or an insert, update or delete on `journal` is the blocking stop `writer-path`.

After a person recovers the host by hand, record what it runs if the deployment has no status for
the live release, then close the issue:

```
gh api -X POST "repos/{owner}/{repo}/deployments/<id>/statuses" -f state=success -f environment=pilot -f description="stack <rollout id>"
gh api "repos/{owner}/{repo}/deployments?environment=pilot&per_page=5"
```

The control on the deploy runner is its runner group. The group allows only `deploy-pilot.yml` and
`infra-pilot.yml` at `refs/heads/main` of this repository. Read it back with
`gh api orgs/<org>/actions/runner-groups/1`. `check/ci_jobs.py` is a second line: no other
workflow may name `fbx-deploy` or ask for labels that runner could match.

**An upgrade rollout is one command (plan 1zv).** From the owner's box, with the config directory
and `AWS_PROFILE=fbx-pilot`, and a clean checkout detached at the commit:

```
set -a; . ~/.config/fbx/env-host-gh.env; set +a
deploy/aws/pilot-rollout.sh <rollout id> probe
deploy/aws/pilot-rollout.sh <rollout id> all <commit> deploy/aws/rollout/inputs/<rollout id>.json
```

**A page-only change is one command too: the page release.** Use it when a commit on `main` changes
only the page's own files since what the pilot runs. It needs no input file and no pull request. It
never restarts the exchange and never touches the database, the journal, backups or snapshots. Run it
from a clean checkout with `AWS_PROFILE=fbx-pilot` and the GitHub token set, as above:

```
deploy/aws/page-release.sh <commit>
```

The files a page release may change are listed in `check/ci_release_evidence.py` (`PAGE_FILES`):
`index.html`, `app.js`, `app.css`, the icon and logos and `vendor/qrcode.js` under `deploy/front/site`.
`README.md`, `specs/*.md` and the page's browser checks (`check/page_e2e/*.py`) may change too, as
the pilot never reads them. Any other path since the commits the pilot's exchange and page run means
exit 3, "use the full rollout". That includes `openapi.json` (the route check and `openapi_check.py`
read it), `docs/` and `llms.txt` (`openapi_check.py` checks them against the server),
`terms/` (it states what the server does) and `deploy/aws/pilot-release`.

It refuses (exit 1) unless the pull request that made the commit passed `page-main` and
`page-funds`, or a FULL run on it passed `page-walk`, on the same page job inputs as the commit: `crates`, the Rust build
files, `deploy/` (not `aws`, `pilot`, `pilot-cert`, `staging` or `recovery`) and the page checks. If
main moved under the pull request, start a FULL run on the commit and run the command again.

It takes the host lock `/opt/fbx/release.lock` first. A full rollout takes the same lock as
`rollout-<rollout id>` at U1, holds it again at each step that changes the host (U3, U4, U6, W8,
U9) and drops it at U12. `W8 <commit>` without an input file takes it before the play and drops it
when it passes. So a page release refuses while a rollout is open, a second rollout refuses while
the first is open, and a rollout refuses while a page release runs. A failed W8, a manual rollout
that stops after W8, and a page release whose rollback did not prove (exit 2) keep the lock.
An automatic rollout that fails after W8 passed drops its lock and requires a new rollout id.
U1 takes the lock only after its own checks pass. When a W8 failed and the stack was recovered by hand, the later rollout cannot pass
U1 while the failed rollout's lock is held: drop that lock first, then run the later rollout, and
close the failed one as superseded after it. Drop a lock only when no rollout or page release is
running. Read the owner first, then drop exactly that owner:

```
ip="$(deploy/aws/pilot-tf.sh output -raw exchange_public_ip)"
s=(ssh -i ~/.config/fbx/try-host-ssh -o UserKnownHostsFile=~/.config/fbx/pilot-exchange-known_hosts -o StrictHostKeyChecking=yes "admin@$ip")
"${s[@]}" sudo -n cat /opt/fbx/release.lock
"${s[@]}" sudo -n bash -s -- drop <owner> < deploy/aws/rollout/host/lock.sh
```

A `rollback` (R1 wipes the host) leaves `/opt/fbx/release.lock`; drop it as above before the next
rollout. Never run a bare `W8 <commit>` with the id of an open rollout: it drops that rollout's lock
when it passes. Ctrl-C on a page release before the switch drops its lock; after the switch began it
keeps it, as the host is in an unknown state, so drop it by hand once the front is checked.

The first full rollout after a page release must list the task "A rollout runs its own front image,
so no page release outlives it" in its input's `expected_changed_tasks`, and no other rollout may
list it. U1 and W8 refuse the input otherwise, before anything changes. A page release also needs
ECR to keep the front image of the page it put on the host, which `page_kept` checks.

Then it builds and pushes the front image alone, writes `/opt/fbx/page.env` on the host and makes
only the `front` container again. Before that it checks that every container runs what the Compose
files and settings give, with the image's own user where the files name none, and that no container
is missing or left over. If Compose fails, it puts `page.env` back as it was. It proves that `/` and
every address the built `index.html` loads answer 200 with `Cache-Control: no-cache`, byte for byte
what the image build makes, and that every route in `deploy/aws/rollout/routes.json` answers. If a
proof fails, it puts the previous front image back, proves that too and exits 1 with `ROLLED BACK`.
Exit 2 means the rollback did not prove, and the owner decides. Each run adds one line to
`~/.config/fbx/pilot-page-releases.jsonl`. At U1 a full rollout refuses a commit that does not hold
the page release, and its play removes `page.env`, so the rollout's own front image takes over. The
first page release needs a full rollout of a commit that holds this command, so that the host's unit
reads `/opt/fbx/page.env`.

**Before upgrading any pilot-rules journal (a mainnet or rehearsal journal) to a release with
plan 1zs's unprepared age, scan it.** A preparation more than 60 minutes of record time after its
authorization fails replay under R1 after the upgrade, so the new writer would not start; an
unprepared send or bump past 60 minutes holds its rail under R2 and R3 until a cancel. Run, with
psql reaching the journal's database (the libpq `PG*` variables, or a psql command after `--`):

```
python3 -I check/unprepared_age_scan.py -- docker exec -i <postgres container> psql -U postgres -d <journal database>
```

It must print one `PASS` line and exit 0. Each `FAIL withdrawal <id> attempt <n>` line names a
withdrawal to resolve before the upgrade; do not upgrade over one. A `FAIL snapshot at seq <n>`
line is conservative: it can flag a snapshot record the new release's replay accepts. Then run the
upgrade rehearsal (replay the journal from its launch with the new release on a copy); if replay
takes the journal, upgrade; if it refuses, the journal waits for plan 1zs's slice 15. It fails hard when psql or the
journal table is missing. The AWS pilot's test journal holds no authorization (only a pilot-rules
journal may), so it passes by construction; no pilot-rules journal is deployed today.

The input file is reviewed in a pull request before the run. It holds exactly: `from` (the commit in
`deploy/aws/pilot-release`), `expected_changed_tasks` (the Ansible tasks and handlers W8 may change),
`expected_migrations` (`journal` and `identity` versions the release adds), `expected_new_settings`
(names new in `host.env`; they may also appear in the phase file and the exchange's environment),
`expected_changed_files` (which of `Caddyfile.pilot`, the six compose files, `kratos.yml` and
`invites` the release may change) and, if needed, `new_routes` (path, status, content type) and
`"first_backup": true` (only when the host holds no earlier backup). The standing route
expectations are `deploy/aws/rollout/routes.json`; `/v1/markets`, `/v1/status` and `/v1/live` must
also have the shape the commit's `deploy/front/site/openapi.json` gives them (every required key,
no key it does not list).

The changed-task truth is recorded, not fixed: the comparison runs at U7, after W8, so a mismatch
stops the rollout there rather than before it. Extending `check/pilot_play.py` to replay an upgrade
from the previous release's host state would close that gap. Part of the gap is closed earlier: U1,
and CI on a pull request that adds or changes an input, check `expected_changed_tasks` against the
diff from `from` to the commit (`deploy/aws/rollout/tasks.py`). A task whose source files changed must
be listed; a task none of whose sources changed, or one the play never reports changed, must not be.
Each play task is classed in `deploy/aws/rollout/tasks.json`, and an unclassed task fails the check.
The CI check runs on the pull request that adds the input. When the host will not follow the diff (a
template comment that renders nothing, or a host copy with the wrong mode that the play repairs), name
the task in the optional `expected_task_exceptions`, mapped to the reason; U1 then does not judge it.

The journal's first record pins the commit and the input's sha256. A later run under the same id
with another commit or input stops at once with exit 42 and names both; a new commit takes a new id.
`all` is the only supported path. W1 and W8 can be run directly without a pin; that is for recovery
by someone who has read the journal `pilot-rollout-<id>.jsonl`, not for a rollout.

`probe` runs every read-only host script (facts, chain, disk, feedback-count, settings, snapshots,
sessions, pgstate, record, and the backup's checks without a backup), prints each one's output and
`PROBE <script> PASS` only when it ran and returned every required fact non-empty
(`deploy/aws/rollout/required.py`), and changes nothing: no journal step, and on the host only
`record.sh`'s temporary directory under `/tmp`, removed when it exits. When `pgstate.sh` gives no
journal head the probe does not run `chain.sh` and counts it failed. Run it
before the first rollout with these scripts. It checks these host-side assumptions: `python3` and
`nsenter` on the host; `docker exec fbx-exchange-1 cat /proc/net/tcp` works in the exchange container;
`refinery_schema_history` exists in the identity database; chain.sh's hash rule, `sha256(line)`,
holds (`bad_hash=0`); `public.feedback.listed_at` exists; `timeout`, `ionice` and `pg_dump` exist in
the postgres container; `df -Pk` gives a figure; an earlier backup with journal rows is on the host;
and `TZ=Australia/Sydney` resolves on this box (`PROBE operator-tz`). `nsenter` is used only by the
watcher after the restart; the probe sees it only if `facts.sh` reports a `serve_seconds` later.

The command runs, in order, U1 preconditions (clean checkout at the commit, `origin/main`
not past it, CI evidence yes, `pilot-release` equal to `from`, `host.env` naming `from`'s images
and the running exchange, front and net containers on them by image id), U2 before-record, U3 backup,
W1 (one retry only when the output holds `context deadline exceeded` or `lease does not exist`,
after a wait of up to `io_calm_wait_s` 300 s, polling every
`io_calm_every_s` 10 s, for the box's own io pressure avg60 to fall under 20; anything else stops), U4 pre-pull of the five digests, U6 warm loop and watcher, C2, W8, U7 after-record and
comparison, U8 public routes, U9 temporary-identity smoke (API level: the browser journey is covered
by the page jobs on the same commit), U10 feedback count, F3 (skipped when `FBX_PILOT_RELEASE` is set, as
`auto-deploy.sh` does: the release closes and is read later; by hand, no restart, no failed snapshot, and the new
process's own hourly snapshot in the journal; asked once at its start, then from 2 minutes after the
first hour since U7 began, and it fails when that snapshot is not there 70 minutes after U7 began; it
exits 75 while there is time left, and `all <commit> <input> --wait` (or `F3` with `--wait`) asks again
every `follow_every_s` 30 s, also while a failed snapshot has no newer one; a restart or an exchange
that does not run stops it at once), and U12: Kratos
identities counted again, the record file `~/.config/fbx/rollout-<id>.txt` and a draft
`pilot-release` pull request, whose number it prints. It never merges. U12 can run again after a
push without a pull request: it reuses the branch on `origin` and an open pull request.

U3 needs more than 3 GiB free on the host. The backup starts after the last journal row of the
newest earlier backup on the host (`/var/backups/fbx-*/journal-rows-from-*.copy`), checks that
row's hash against the journal, and refuses when there is none (unless the input says
`first_backup`), when the journal head is not past it, or when the copy's first row is not the next
one (a gap). All six backup checks must pass. No step looks at the load, the hour or the containers
of the box the command runs on: those have nothing to do with the exchange. C2 stops with exit 43 when the before-record is older than
`before_age_max_s` or the journal head is more than `backup_rows_behind_max` rows past the backup's
last row; then run U2 and U3 again by hand and the same `all` command. C2 also prints how many rows the start will replay. U6 and C2 run again on
every resume until W8 has ended; U6 stops any earlier watcher before it arms a new one, and a refused
U6, C2 or W8, or an `all` run that stops before W8 ends, stops the watcher on the host.

#### The rollout's journal reads

On 2027-01-01 the record's `J_GEN` statement read all 11.5 million journal rows, twice per rollout.
IO pressure rose to 91% and the writer broke its 2 s bound five times (plan 1zzo). Now every read of
the live journal by a rollout host script goes through `deploy/aws/rollout/journal.sh`. It reads by
an index key range or a limited index walk, never the whole table. Each session is read-only and
runs with `statement_timeout` `HOST_ROLLOUT_JOURNAL_STATEMENT` and `lock_timeout`
`HOST_ROLLOUT_JOURNAL_LOCK`, with sequential scans off, at nice 19 and idle IO class.
`check/rollout_journal_selftest.py` fails CI if any of these statements plans a `Seq Scan` on the
journal, or if a host script holds journal SQL outside the helper.

What the record now says:

- `J_GEN` lists the generations of the start records (`launch`, `format_upgrade`,
  `region_loss_recovery`) and the head row's generation.
- `J_HEAD <head> count <n>` adds the rows above the archive walk's `through` to `through`. When the
  walk lags more than `HOST_ROLLOUT_JOURNAL_TAIL_ROWS` rows, or has no row, it says
  `J_HEAD <head> count unproven beyond <through> tail <n> of <tail>`. The comparison passes it with a
  note when `n` equals `tail`, and fails it as a gap otherwise. A walk that far behind is its own
  finding: check it with `pilot-ops.sh status`.
- `SEG max_last <n>` holds no segment count any more.
- `ORDERS_WINDOW first <seq> head <seq>` names the rows that `OPEN_GTC_ORDERS` and
  `JOURNAL_ACCOUNTS_OPENED` were replayed from: the last `HOST_ROLLOUT_JOURNAL_ROWS` rows.

A journal dump and a rollout never run together. `pilot-ops.sh journal-dump --apply` holds a `flock`
on `/opt/fbx/release.lock.journal-dump` from its own ssh session for the whole dump. The kernel drops
the lock when that session ends, so a lock is never left behind. The empty file can stay. The dump
refuses while `release.lock` exists. A rollout waits up to `HOST_ROLLOUT_DUMP_WAIT` for a running
dump. Then it stops before it reads anything, with `STOP journal-dump: ...` or
`LOCK refused: a journal dump is running`. Run it again after the dump.

To check a plan on the live database by hand, print a statement with
`FBX_ROLLOUT_JOURNAL_ROWS=24000 FBX_ROLLOUT_JOURNAL_TAIL_ROWS=200000 bash -c '. deploy/aws/rollout/journal.sh; journal_statement record'`
and run it after `EXPLAIN` in a read-only session on the host.

W8 polls `GET /v1/live` from this box through the play and writes the outage to `w8-outage.txt` and
the record file: the downtime (the sum of the gaps between an answer that is not 200 and the next 200),
the number of gaps, and the span (first failed answer to last 200). No bound is enforced, because no
budget names one. U7 expects the exchange to start once if its image or settings changed, and not at
all otherwise; Postgres and Kratos start only if their image or files changed. U7 also reads the logs after the restart: the exchange says `listening FBX_LISTEN
127.0.0.1:8080`, the install container says `migrations applied`, and neither holds SQLSTATE 25P04.
A destructive migration is not checked here: `check/migrations_additive.py` in the `quick` job and the
rollback in `upgrade-snapshots`, which the CI evidence needs, refuse one on the same commit.

It stops at the first failure and says where; the journal `pilot-rollout-<id>.jsonl` holds each
step's begin and end. Run the same command again to resume: finished steps are skipped. F3
exits 75 until the snapshot is in; run it again then. Stop conditions of U7 are exit codes: 21 restart count
not 0, 22 time to serve over `START_BOUND`, not measured, measured for another process than the
one running, 23 chain gap, bad hash or
bad prev, head not the row count, generation or archive walk changed, 24 an identity or key store
account of the before-record gone, 25 the session table lost, or every session of three or more
people ended early, 26 open orders changed in a way no journal row explains (plan 1zv 7.1), 27 an uninvited
registration not refused (403), or with `sign_up` open not answered 400 by Kratos or by a full day's 429, 28 listening sockets other than exactly `127.0.0.1:8080` (exchange)
and `*:8000`, `*:8443` (Caddy), a `*_LISTEN` setting or open registration not as `sign_up` says, 29 `host.env` or a
running container not on W1's digests or the lease not plus 1, 30 migrations not exactly the input's,
31 a setting name, a `SET` count, a file hash or a systemd drop-in changed that the input does not
expect, 32 the play recap failed or changed other tasks than the input's, 33 the logs after the
restart (above). A fact a family compares that is missing or empty, before or after, fails that
family with its code. A host script that exits non-zero or does not end with `DONE` stops its step
with exit 1. U10 passes whoever wrote the unread feedback: it prints how many rows are not the smoke's,
the record file keeps that count, and nothing is marked read; the overseer reads them with
`pilot-feedback.sh`. It fails with exit 1 when the host gives no count. U12 exits 24 when an identity of U7's after-record is gone, and 1 unless F3
passed or recorded a snapshot breach (46, below).

**When W8's restart fails (issue #380, rollout p12-20261211).** The play's handler `Restart the
stack` fails and systemd retries every 30 s. Before this fix the stack's three identity networks
had no fixed range, Docker could give one of them 172.20.0.0/16 first, and then `fbx_default` or
`fbx_clock` failed with `Pool overlaps with other one on this address space`; the failed `up` left
its networks, so every retry failed the same way. Since the fix every network of the stack has a
fixed range in 10.231.0.0/16, outside Docker's pools, and the unit's `ExecStartPre` removes the
project's networks before each start when no container of the project exists. On the host, as it
was done at 20:27:37Z on 2026-12-10 (2 min 20 s down in all):

```
sudo systemctl stop fbx-pilot
sudo docker ps -aq --filter label=com.docker.compose.project=fbx          # must print nothing
sudo docker network ls --filter label=com.docker.compose.project=fbx      # the networks the failed up left
sudo docker network rm fbx_identity-admin fbx_identity-store fbx_mail-out # the leftovers listed above
sudo sh -c 'set -a; . /opt/fbx/host.env; set +a; cd /opt/fbx/deploy && docker compose -p fbx -f compose.yaml -f compose.identity.yaml -f compose.invites.yaml -f compose.cert.yaml -f compose.pilot.yaml -f compose.pilot-identity.yaml $FBX_TERMS_COMPOSE create --no-build databases'
sudo systemctl start fbx-pilot
curl -s -o /dev/null -w '%{http_code}\n' https://pilot.fbatchex.com/v1/markets   # 200
```

`create databases` makes `fbx_default` first, before any network without a range; it is needed only
on a release before the fix. With the fix, `systemctl stop fbx-pilot` then `systemctl start
fbx-pilot` is enough. Note each command with its time in a file as you go.

Then close the rollout with the command, not by hand. W8 refuses to run again once its play reached
`Restart the stack` and failed (exit 44): a rerun would replace `w8.log` and `w8-outage.txt` with a
play that changes nothing. Instead run

```
deploy/aws/pilot-rollout.sh <rollout id> W8R <commit> deploy/aws/rollout/inputs/<rollout id>.json <file saying what was done>
deploy/aws/pilot-rollout.sh <rollout id> all <commit> deploy/aws/rollout/inputs/<rollout id>.json --wait
```

W8R refuses unless W8's play changed the input's tasks and failed at `Restart the stack`, at a
task before it with the forced restart handler running afterwards, or at a task after it
(`deploy/aws/rollout/recovered.py`; a restart that passed and a front that did not answer is not
this case, and the owner decides), the file is there and not empty, the host
runs W1's images (host.env and the exchange, front and net containers) and `/` and `/v1/markets`
answer 200 past `RECORDS_OUTAGE`. A handler block with no result means the handler did not run, and
W8R refuses; a handler that failed is accepted but recorded as failed, so the record says the
restart did not complete. It keeps W8's log and outage lines, adds `OUTAGE /v1/live budget
breached: down from <first non-200>, not back by the end of W8; back by <now> (W8R)`, copies the
file to `w8-recovery.txt` and journals `W8R recovered` with `"budget":"breached"`, the failed task,
`"handler"` (`after`, `before` or `failed`) and `"skipped"`, every later task the play skipped.
`all` then skips
W8, and U7 compares as always: when every family but the play passes it exits 45, which is not a
pass; `all` goes on only after a 45 that follows W8R, so U8, U9, U10 and F3 still run. U12's
record and the `pilot-release` pull request say where the forced restart ran and which task failed
(the journal's `"handler"` and failed task), the budget was breached, U7
did not pass and what was done. Any other failing family stops U7 with its own code as before. U7 refuses outright after a failed W8
without W8R.
W8 does not try to foresee this failure before the restart: with every range fixed and outside
Docker's pools, the only way left to fail is a network someone made by hand in 10.231.0.0/16, and
check 1.8 keeps the stack's own ranges apart.

**When a records snapshot failed and recovered (issue #384, rollout p13-20261211).** F3
reads every snapshot line the running exchange logged (`host/snapshots.sh`) and judges them with
`deploy/aws/rollout/snapshots.py`. No `records snapshot failed` line: pass. A breach, exit 46, only
when every failed line has the exchange's form, the last snapshot line is `records snapshot works
again`, the newest snapshot in the journal is stamped after the last failure, and it is from the new
process. The step journals `<step> breach` with the times, writes the judge's words to
`snapshots-70-verdict.txt` and exits 46: not a pass. A failure with no recovery after it, a
recovery with no newer snapshot, an old-process snapshot, a line it cannot read or a restart still
exits 1. A rerun keeps the earlier evidence as `snapshots-70-<time>.txt`. `all` goes on after
a journaled breach; U12's record and the `pilot-release` pull request name it, and `all` ends with
`CLOSED all ... not a pass` and exit 46. After a refusal run F3 again at least ten minutes past an
hour: the hourly snapshot's first try is on the hour.

To close p13-20261211 (stopped at F2 with exit 1 while the 07:00 failure had not yet recovered),
from a clean checkout of the commit that carries this section, with `AWS_PROFILE=fbx-pilot`:

```
deploy/aws/pilot-rollout.sh p13-20261211 all 6795c4921d2b365fda53ed36d54bd0cf5b59b7b5 deploy/aws/rollout/inputs/p13-20261211.json
```

**When a later rollout moved the host on before a failed W8 was closed (p12-20261211).** W8R checks
that the host runs this rollout's images, so it refuses once a later rollout replaced them. Write
the hand recovery's commands and times in a file, then run

```
deploy/aws/pilot-rollout.sh <rollout id> superseded <commit> <input> <file saying what was done> <later rollout id> <later input>
```

It refuses unless W8's play failed at the same tasks W8R accepts (a handler block with no result is
still refused), no W8R and no U12 passed, the file is not empty, and the later rollout is pinned to
another commit and to the later input, whose `from` is this commit, with its U1 passed (it proved
the host ran this commit) and its W8 passed or recorded by W8R. It keeps W8's log, adds the
breached outage line `(superseded by <later id>)`, copies the file to `w8-recovery.txt`, writes
`~/.config/fbx/rollout-<id>.txt` with the failed task, the handler's place and every later skipped
task, journals `superseded closed` with `"budget":"breached"`, the same sequence and exits 47:
closed, not a pass. It touches no host
and opens no pull request; `all` on that rollout refuses afterwards.

The first restart with the fix (rollout p13, input `deploy/aws/rollout/inputs/p13-20261211.json`):
the play restarts chrony early with both the new ranges and the old 172.20.0.0/24 and
172.20.1.0/24, so the running exchange keeps reading the clock; then `Restart the stack` runs the
new unit's `down` (removes the five old networks with their containers), `ExecStartPre` (nothing
left to remove), and `up`, which makes all five in 10.231.0.0/16 (proved in
`check/pilot_networks.py` N.2 from the old layout). The release after p13 drops the two old ranges
from `chrony.host.conf`.

Identities, key store accounts and sessions are compared as "none lost": every one in the earlier
record must still be there; new ones (a tester invited or signing in during the run, which can
last 75 minutes before W8) pass, and their count is printed (`NOTE` lines of `compare.txt`, and U12's
line). The records hold only the first 16 hex digits of each one's SHA-256, never a session
token, cookie or address. Open orders stay an exact comparison: an order a tester places or
cancels between U2 and W8 stops U7 with 26. Then compare `OPEN_GTC_ORDERS` in `before/record.txt`
and `after/record.txt` with the journal's `order_accepted`, `order_cancelled` and `fill` rows
after the before-record's `J_HEAD`: if every difference is a tester's own order, nothing was
lost and the owner decides how to go on; the command has no override. There is no rollback or wipe in this command, and it changes sign-up only as the input's `sign_up` says; section G of the p9
procedure stays a manual one-way door.

The time to serve counts only an exchange whose start differs from the start of the exchange that
was running when U6 armed the watcher (read once, at arming): while the unit is `deactivating` the
old exchange still answers for a moment, and its 200 is not the new process's (p10's first run,
2026-12-08, stopped at U7 with 82,527 s for that reason; the true figure was 3.83 s). Comparing
start times, not clocks, also counts a new exchange that starts within the second the unit leaves
active. `facts.sh` reports `serve_started`, and U7 needs it to be the running exchange's start. If
systemd restarts the stack a second time after W8, or W8 is run again without U6 arming the
watcher again, the first 200 the watcher saw belongs to an exchange that is no longer running: U7
exits 22 saying the time was measured for another process. Then check `docker inspect
fbx-exchange-1` (StartedAt, RestartCount), `journalctl -u fbx-pilot` for the second restart and the
watcher's `watch.log` on the host (`facts.sh` reads the last `WATCH armed` line and the first
`FIRST markets 200` after it, so a second arming in one rollout is measured on its own); the time to serve of the running exchange was not measured.

When U7 stops on a comparison, read `compare.txt` and the files under `after/`. Running the same
`all` command again takes `facts.sh` and the read-only sign-up probe again and compares again, so a
fact that was not ready yet (the watcher had not seen the new exchange) or a probe that got no answer can pass; a
retaken fact or probe that is bad fails as before. The rest of the after-record (record, settings,
pgstate, sessions, snapshots, chain), taken right after the restart, is kept, so a later take
cannot hide a loss; that holds once the first take completed (the `after/taken` marker is written
after its last file); before that, the whole take is simply repeated. The earlier `facts.txt`,
`signup-after.txt` and `compare.txt` are kept beside the new ones with their time. There is no flag that skips
a check. The scripts come from the pinned commit, so a bug in a measurement script found during a
rollout is not fixed in that rollout: the owner closes it by hand with the direct steps (U8 to U12,
F3) and writes in the record file why U7 was passed by hand and what was checked instead; the
fix ships in the next release.

The smoke's own feedback rows stay unread: `pilot-feedback.sh` marks every new row listed and cannot
select the smoke's. After the run, the overseer reads the feedback, which marks it read, by hand on the host:
`sudo /opt/fbx/deploy/pilot-feedback.sh`. It shows the smoke's rows too (tagged `rollout smoke`).

The waits and bounds are named variables. In `deploy/aws/pilot-rollout.sh`: `watch_wait_s` 420 (the watcher's `watch_after_s`, 300 s, plus 120 s for U7's reads; U7 ends the wait as soon as the watcher has timed the new exchange) with
`watch_every_s` 10; `io_calm_wait_s` 300 with `io_calm_every_s` 10 (W1's retry waits up to 5 minutes
for the build's own io load to fall); `follow_every_s` 30 (`FBX_PILOT_IO_EVERY` and
`FBX_PILOT_FOLLOW_EVERY` must be positive whole seconds, else the command refuses before it starts);
`ready_wait_s` 300 with `ready_every_s` 5 (the front and `/v1/markets` answer
within 5 minutes of the play; p9's whole outage was 25.7 s); `before_age_max_s` 7200 (the longest
W1 that ran, 40 minutes, with its retry, the retry's io wait of up to `io_calm_wait_s`, 5 minutes, and
about 5 minutes for the rest is 90 minutes; the next whole hour is 2 hours); `backup_rows_behind_max` 60000 (p9's
journal grew 6,893 rows in 28.1 minutes, 245 rows a minute, from 3,030,483 at 21:58:51Z to
3,037,376 at 22:26:56Z: about 29,400 rows in 7200 s, doubled for a busy hour and rounded up);
`ssh_connect_s` 30, `ssh_alive_s` 15 and `ssh_alive_count` 4 (a dead connection ends after 60 s of
no keepalive answer); `outage_poll_s` 0.5 and `outage_poll_timeout_s` 2 (as p9's poller). In
`deploy/aws/rollout/host/watch.sh`: `watch_armed_max_s` 1800 (armed about a minute before W8; p8's
play took 17 minutes with the restart about 7 minutes in, p9's 10.7; the watcher ends itself after 30
minutes if no restart came) and `watch_after_s` 300 (five times `START_BOUND`, 60 s). In
`deploy/aws/rollout/host/backup.sh`: `dump_max_s` 600 and `dump_kill_after_s` 10 for each `pg_dump`
and the journal copy (p9's largest step, the copy of 1,549,483 rows, took 24.8 s); a copy moves
into place only when every backup check passed, so a refused backup is never taken as the previous
one. In `deploy/aws/rollout/host/chain.sh`: `chain_rows_max` 100000, the most rows it hashes; it
refuses a start below 1 or more rows than that below the head. U7 asks from 1,000 rows below the
before-record's head: those 1,000, plus at most `backup_rows_behind_max` (60,000) rows between the
backup and W8, plus the rows written through W8 and U7 (p9: 11,511 from J_HEAD 3,030,045 to
3,041,556), is about 72,500.

**Steps.**

1. **Offline.** `check/pilot_deploy.sh` and `python3 -I check/pilot_identity_local.py`. Gate: every
   line `PASS`, both exit 0.
2. **Read the plan.** `deploy/aws/pilot-tf.sh plan`. Gate: it adds the spec 1x resources, changes
   the exchange's instance profile, and destroys nothing.
3. **W1.** `deploy/aws/pilot-rollout.sh <id> W1 <commit>`. Gate: `PASS W1: five digests`.
4. **W2.** `deploy/aws/pilot-rollout.sh <id> W2` applies the saved plan. Gate: `PASS W2: the plan
   is empty after the apply`.
5. **W3.** `deploy/aws/pilot-rollout.sh <id> W3`. Gate: `PASS W3: the parent zone delegates
   pilot.fbatchex.com`. Until the TTL passes it fails on `dig`; run it again.
6. **W4.** `deploy/aws/pilot-rollout.sh <id> W4`. Gate: `PASS W4`. DKIM can take hours; run it
   again until it passes.
7. **W5.** The testers click the SES verification mail. Then `deploy/aws/pilot-rollout.sh <id> W5`.
   Gate: `PASS W5: <n> tester addresses are verified`.
8. **W6.** `deploy/aws/pilot-rollout.sh <id> W6`. Gate: `PASS W6: the SMTP file is there, mode 0600,
   with the key this rollout made`. A rerun reuses that key while it is active. It stops if
   `~/.config/fbx/pilot-ses-smtp.yml` holds a key another rollout made: rotate or remove it first.
   It also stops, saying `ownership unclear`, if an earlier W6 died while making a key and IAM
   now holds a key nobody journaled: find out whose it is before you delete it.
9. **W7.** `deploy/aws/pilot-rollout.sh <id> W7`. Gate: thirteen `PASS` lines (4.7 three
   `explicitDeny`; 4.9 four `allowed`, `s3:PutObject` and `s3:PutObjectRetention` for each writer role
   on its own bucket; 4.8 five `allowed` and one `implicitDeny`), then `PASS W7`. `check/pilot_deploy.sh`
   counts the thirteen against `deploy/aws/pilot-iam-check.sh`.
10. **W8 and W9.** Start spike 3's memory log on the host, then
    `deploy/aws/pilot-rollout.sh <id> W8 <commit>`. Gate: `PASS W8: https://pilot.fbatchex.com/
    answers 200 with a verified certificate`. Then `FBX_PILOT_DOMAIN=pilot.fbatchex.com
    FBX_PILOT_PHASE=certification deploy/aws/pilot-play.sh <commit>` again. Gate: `changed=0`.
11. **Expiry run, before testers.** `deploy/aws/pilot-play.sh <commit> session_lifespan=2m`, then
    `python3 -I check/pilot_smoke.py https://pilot.fbatchex.com --lifespan 2m`. Gate: sixteen `PASS`
    lines, exit 0. 5.14-5.17 (spec 1zc section 9) check `/v1/rails` and the host's
    `/opt/fbx/state/secrets/launch-terms.json` against the values the smoke pins from spec 1zc, a
    ready testnet4 deposit address within 120 s (the custody service must run, spec 1zb), the
    refusals of a mainnet address and an unfunded amount from the smoke account, which must hold
    no BTC, and the pinned `/vendor/qrcode.js` under the page's CSP. A `FAIL 5.16` naming an
    unresolved withdrawal means a request was taken: cancel it before testers. Its first mail
    settles spikes 1 and 4: save the stored object's headers.
12. **Breaks, one at a time** (spec 1x slice 5 table). Each break, its expected red line, its
    restore, then a full green run. The play breaks are
    `pilot-play.sh <commit> invites_enforced=false`, `totp_enabled=false`,
    `seal_interval_ms=600000` and `session_lifespan=24h` (with `--lifespan 2m`); 5.12's is
    `pilot_smoke.py ... --skip-cleanup`; 5.13's is `pilot_smoke.py ... --phase production`.
13. **Back to 24 hours.** `deploy/aws/pilot-play.sh <commit>`, then
    `python3 -I check/pilot_smoke.py https://pilot.fbatchex.com` twice. Gate: each run sixteen `PASS`
    lines, exit 0.
14. **Leaks and records.** `python3 -I check/pilot_secret_paths.py`. Gate: every line `PASS`.
    `aws s3api list-object-versions --bucket fbx-pilot-records-primary-688090942172-us-east-1-an
    --query 'length(Versions[] || `[]`)'`. Gate: `0`.
15. **Testers.** Only now tell the testers the origin.

To roll back after any failed step: `deploy/aws/pilot-rollout.sh <id> rollback`. Run it only for
a rollout you ran. It undoes only what the record shows this rollout made. It stops on R1 if the host held state before this
rollout, on R2 if a key's owner is unclear, on R3 if the NS record is none W3 wrote, on R4 if a
bucket was there before W2, is not the one this stack's state names, or is older than W2,
with exit 3 on R4 while a version is still locked, and on R5 while state holds a spec 1x resource.
Any AWS error other than "not found" stops the step too. Fix that and run it again.

**Going back one release** (plan 1zn). The previous image starts against the newer release's
databases: its start line says `key store schema is at V<n>; this release knows up to V<m>;
continuing`, and the install job's says the same of the journal. That is safe because every
migration is additive for one release (`check/migrations_additive.py`). It is not safe, and the
start refuses, when a migration the previous release knows was changed (`divergent`) or one it
knows is missing below the newest (`a hole`): roll forward instead. A release that contracts the
schema (drops, renames or narrows anything an older release reads) marks the migration `--
contract:` and raises `schema_floor`; every release below the floor then refuses to start
(`the schema floor is V<n> ... roll forward`). Such a release needs its own plan with its
rollback in it, and ships one release after the expand that stopped the use. A migration with an
`-- additive:` line was judged safe by review only: read its reason before going back.

To wipe the host's state (spec 1x section 6, R1): `ssh admin@<ip> sudo /opt/fbx/deploy/pilot-wipe.sh`.
Identity resets for testers (spec 1x section 6):
`ssh admin@<ip> sudo /opt/fbx/deploy/pilot-reset-identity.sh totp|password|revoke|abandon <address>`.
A lost password keeps the account (`password`). A lost TOTP device keeps the sign-in only while
the identity holds no exchange account (`totp`). Once it holds one, `totp` refuses and names the
account: tell the tester a lost device on an open account means a new account and its faucet
balance is lost, have them cancel open orders, then run `abandon`. A way back in that keeps the
account is issue #187.

To open sign-up, merge `"sign_up": "open"` in `deploy/aws/pilot-settings.json`. To close it, merge
`"sign_up": "invited"`. The automatic stack release uses the setting from the commit it rolls out
(plan 1zv 7.2). W8 passes `invites_enforced=false` to the play to open sign-up, which writes
`FBX_OPEN_REGISTRATION=true` to `/opt/fbx/host.env`. Invited mode uses the play's default.
U7 checks the host's setting and reports a transition such as `sign-up: closed -> open`. Its probe
sends one registration of a `.invalid` address with a
one-character password, which Kratos refuses, so no identity or mail is made. Open passes only on
Kratos's 400 for the probe's own flow with an error on the password node; invited passes only on
the proxy's 403 `invite`. With sign-up open the probe still uses limits: one of the 5 hourly
registrations of the operator's network, one of its 15 hourly emailed codes and one of the
address's 5; U9's smoke uses two more registrations and four more emailed codes. Only the day counts
are given back for the refused probe. Two U7 and U9 runs within an hour use 6 registrations, so
the second U9 fails 429 `signup_rate`. Wait an hour. U1 and W8 refuse `"open"` when the host runs
custody listeners. Input validation refuses any other value of `sign_up` before the first step.
W8 checks the input against the pinned one before the play and exits 42 on a mismatch.
`pilot-rollout.sh <id> probe` prints `PROBE sign-up open` or
`closed`. The invite list stays mounted and is not read while sign-up is open.

What to watch in the first days (numbers in `crates/fbx-budget`, enforced in
`crates/fbx-api/src/sign_up.rs`). The day ceilings are 200 sign-ups, 1,000 emailed codes to strangers,
100 to signed-in testers who change their address, 500 faucet claims and 2,000 feedback
messages, counted per UTC day in the identity database; read
today's with `ssh admin@<ip> "sudo docker exec -u postgres fbx-postgres-1 psql -X -At -d identity -c
\"SELECT kind, n FROM daily_count WHERE day = (now() AT TIME ZONE 'UTC')::date\""` (the day the code
counts by, `crates/fbx-api/src/support.rs`; kinds `registrations`, `emails`,
`tester_emails`, `faucet`, `feedback`). A full day answers "paused, try again tomorrow" until 00:00 UTC. Check SES
sending statistics (`aws --profile fbx-pilot sesv2 get-account` for the sending quota and
`aws --profile fbx-pilot cloudwatch get-metric-statistics` for Bounce and Complaint, or the SES
console's reputation page) each day before widening anything. The per-network and per-address hourly
limits are in memory and reset when the stack restarts.

Feedback is in the identity database, not the journal. Read what is new, once:
`ssh admin@<ip> sudo /opt/fbx/deploy/pilot-feedback.sh`; everything again with `... pilot-feedback.sh all`.
A signed-in tester who ticked "may reply" shows their account email there. A signed-out visitor who
wants an answer writes an address in the message. How many wait, and since when, is in
`~/.local/state/fbx-deploy/feedback-unread.log` on the deploy runner after every run; the owner gets a
mail when something waits over a day (plan 1zv 7.1).

#### IO pressure during a rollout

On 2027-01-01 the pre-release backup, its upload and the image pull held the host's IO pressure
(`/proc/pressure/io`, `some avg10`) at 20% to 37% for about five minutes before the exchange was
replaced. A quiet host reads under 6%. The writer stops when one of its transactions lasts over 2 s,
so that margin is thin.

Every heavy host step of a rollout now runs through `deploy/aws/rollout/heavy.sh`. The operator's
script sends that file to the host in front of the step. The steps are the pre-release backup with its
dumps and journal copy (`backup.sh`), the image pulls (`prepull.sh`), the full replay when a release
needs one (`full_replay.sh`), and after the smoke the image prune (`prune.sh`) and the backup archive
with its upload and read-back (`archive.sh`). What the helper does:

- It takes the host lock `/run/fbx-rollout-heavy.lock` first, so two heavy steps never run at once.
  The lock goes when the step's session ends.
- It lowers the step's own priority with `renice -n 19` and `ionice -c 3`. Each heavy command also
  runs under `nice -n 19 ionice -c 3`. Commands inside the postgres container keep their own `nice`
  and `ionice` from the backup script. A `docker pull` does its work in the Docker daemon, so the
  client's `nice` does not slow it; the guard and the lock are what protect the host there.
- Before each heavy command it reads `some avg10`. Above `HOST_ROLLOUT_IO_AVG10_MAX` (10%) it waits
  and reads again every `HOST_ROLLOUT_IO_POLL`. All waits of one host script together may last
  `HOST_ROLLOUT_IO_WAIT` (120 s). The bound sits above the 6% of a quiet host and under the 20% that
  the incident's gentlest minutes measured. The cap is long enough for a burst to pass and short
  enough that a busy host stops the release instead of holding it.
- On a quiet host it adds one file read and no wait: the extra wall time is near zero.

What happens at the cap depends on where the step sits. The point of no return is the play of W8,
which replaces the exchange. `backup.sh`, `prepull.sh` and `full_replay.sh` run before it (U3, U4 and
the replay check in W8), so at the cap they stop before the next heavy command. The host script
prints `STOP io-pressure: <step> not started: IO pressure some avg10=<n> stayed above 10 for <ms> ms`
and exits 75, nothing is half applied, and the rollout declines before the play. The next run tries
again. `prune.sh` and `archive.sh` run after the smoke (U10). At the cap they print
`PRUNE skipped: ...` or `ARCHIVE skipped: ...` and finish with `DONE`, so a busy host never fails a
release that already passed. The archive leaves its old backups on the host for the next rollout.

`warm.sh` and `watch.sh` are not guarded. They belong to the restart itself: they read the journal's
index files back into memory while the exchange starts, and holding them back would lengthen the
outage. If a named `STOP io-pressure` line shows up, read `/proc/pressure/io` on the host and look for
what else runs (`docker stats`, the backup timers, a journal dump) before starting again.
`check/rollout_heavy_selftest.py` runs the helper against stand-ins for `nice`, `ionice`, `renice` and
`docker`, and fails CI when a heavy command in these scripts runs outside it.

#### Writer stops during a rollout

The exchange logs `fbx-exchange: the writer stopped: <cause>` and exits when the writer fails, and
Docker restarts the container. U7 reads this as its own finding, not through the lease epoch. The host's
`facts.sh` gives the container id, the time of the reading, the restart count and the time stamp of
each such log line. The rollout takes that reading at U2, again at C2 just before the play, and at U7.
The comparison then counts:

- restarts of one container between two readings, and
- log lines of one container between the first and the last reading,

and takes the larger number for each container. A planned replacement is not a writer stop: the new
container has a new id, its restart count starts at 0, and it logs no such line. The old container's
history is not counted against the new one, and lines older than the rollout are not counted. If the
old container crashes before the play, its restarts and lines show up in the C2 reading.

The comparison fails with `FAIL writer-stops: <n> during the rollout at <times>` and exit 35. The
run records the release as live with a finding and opens a `deploy-plan` issue titled
`deploy-plan: stack rollout <id> is live, writer stopped during the rollout`, with that line in its
body. Start with the times: compare them with `/proc/pressure/io`, the backup and the image pulls of
that run (`IO pressure during a rollout`), and the chain and journal checks of the same U7.

`pilot-ops.sh health` also ends with one line about open `deploy-plan` issues, read with the
operator's own `gh` (`deploy-plan    2 open: #812 #813`). When `gh` cannot reach GitHub it says
`deploy-plan    not read: ... (skipped)` and the rest of the health report is the same.

## Abuse on the pilot: one command

Run these from a checkout on the operator's computer. They need `~/.config/fbx/try-host-ssh` and
`~/.config/fbx/pilot-exchange-known_hosts`, and no AWS credentials. Nothing is installed on the host:
the script sends itself over SSH. It prints account ids, never an address.

| Command | What it does |
|---|---|
| `deploy/aws/pilot-ops.sh who` | accounts by open orders, their share of the book, orders and fills since 00:00 UTC, faucet claims and live keys; sign-ups, codes and faucet claims today against the limits. Reads only |
| `deploy/aws/pilot-ops.sh stop <account>` | sets the sign-in inactive, ends its sessions, revokes every key, cancels every open order, in that order. If it fails, run it again |
| `deploy/aws/pilot-ops.sh start <account>` | lets the person sign in again. Revoked keys and cancelled orders do not come back |
| `deploy/aws/pilot-ops.sh pause-sign-up` | refuses new sign-ups at once, with no restart, until `resume-sign-up`; it does not end at midnight |
| `deploy/aws/pilot-ops.sh resume-sign-up` | opens sign-up again and puts back the day's count |
| `deploy/aws/pilot-ops.sh health` | one screen: writer, clearing time, mail, 5xx (front, Kratos and exchange), disk, memory, load |
| `deploy/aws/pilot-ops.sh funnel [hours]` | per UTC hour of sign-up and in total: started sign-up, verified the email code, enrolled the authenticator, opened an account, claimed test money, placed a first order, got a first fill; where people stop; median time between steps. Reads only; counts only, never an address or email |
| `deploy/aws/pilot-ops.sh agents [hours]` | the guest funnel per UTC day of creation, split ours and outside: guest keys made through `POST /v1/guest` (API) and browser guests, placed an order, got a fill, active on 2+ days, upgraded; refused guest creations by day, route kind, status and code; machine-readable files (`/llms.txt`, `/llms-full.txt`, `/agents/`, `/openapi.json`, `/api-index.json`, `/robots.txt`, `/sitemap.xml`, `/.well-known/api-catalog`) fetched by outside clients per day, file and client family (GPTBot, ClaudeBot, PerplexityBot, CCBot, Google-Extended, python-requests, curl, MCP clients and others). Ours = an operator-marked account, an account upgraded with a release-smoke address, or one whose every network is private, loopback or listed in `/opt/fbx/ours-networks` (one CIDR a line); fetches from private or loopback addresses count as ours. What the host does not keep prints `not recorded`. Reads only; counts only, never an id, address, email or key |
| `deploy/aws/pilot-ops.sh errors [hours]` | the refusal codes the API answered by status, code and route template (429 by limit, 5xx), the page errors stored by view, status and code, and the front log's 5xx count. Reads only; counts only |

`hours` is 1 to 720 (default 24). The exchange logs one JSON line for every refused or failed
answer (route template, method, status, code, account id when signed in; never an address or a
body); `errors` counts those lines and the page errors `POST /v1/page-error` stores. Set
`OTEL_EXPORTER_OTLP_ENDPOINT` on the exchange to export the answer counts and recent request
traces as OTLP/HTTP JSON to any collector; without it nothing is exported.

`stop` does not stop the same person from making another account; for a wave, run `pause-sign-up`
first. Run `resume-sign-up` before a rollout: its sign-up checks (U7, U9) fail while sign-up is paused.
The pause fills the `registrations` rows of `daily_count` for today and the next ten years, and the
page then says "sign-up is paused for today". `stop` works only on the certification host: in
production `fbx-exchange key` is refused, so it stops after the lock and says so. Mail that
bounces after SES took it shows only in SES.

## House accounts

Run from the exchange checkout after the pilot has the updated Kratos admin helper. Use a private
directory for the credential files. Preview each command by omitting `--apply`. The preview makes
no connection to the host. Run one creation at a time, outside a rollout or smoke invite update.

```sh
install -d -m 700 "$HOME/.config/fbx/house-accounts"
deploy/aws/pilot-ops.sh house-account house-momentum --out "$HOME/.config/fbx/house-accounts/house-momentum.json" --apply
deploy/aws/pilot-ops.sh house-account house-reverter --out "$HOME/.config/fbx/house-accounts/house-reverter.json" --apply
deploy/aws/pilot-ops.sh house-account --list
```

The command signs up through the public browser flow, adds an invite if the host requires one,
verifies the address with Kratos's admin JSON Patch endpoint and proves password and TOTP sign-in. The mode-600
file contains `account`, `email`, `password` and `totp`. It is saved before marking, so keep it
if the transaction refuses. The command refuses an existing output path. To recover a creation
that stopped at admin verification on 2027-01-01, use the updated checkout and run these commands
with unused output paths. Preview each command by omitting `--apply`.

```sh
install -d -m 700 "$HOME/.config/fbx/house-accounts"
deploy/aws/pilot-ops.sh house-account house-momentum --resume --out "$HOME/.config/fbx/house-accounts/house-momentum.json" --apply
deploy/aws/pilot-ops.sh house-account house-reverter --resume --out "$HOME/.config/fbx/house-accounts/house-reverter.json" --apply
deploy/aws/pilot-ops.sh house-account --list
```

Resume finds the existing identity by its operator address, issues a new password, revokes its
sessions and verifies the address. It enrols TOTP if needed, opens the exchange account, saves
the credentials and marks the account.

### House account trade keys

A permanent account's API key can only be made by `POST /v1/keys` from a signed-in session, so
`house-account <name> --key` does what the page's key form does. It signs in with the stored
password and a TOTP code computed from the stored secret (aal2), makes one trade key with the page's
request (`{"scope":"trade","ranges":[]}`, the session's CSRF token and the page origin), writes the
key file and signs out. The host first confirms the account is a marked operator account. The
command refuses if the account already holds a trade key unless `--replace-key` is given, which
revokes the old key first. The account's key management is rate limited (burst 5); a refusal on
that limit leaves no file. The key file must be new, in a mode-700 directory; it is mode 600 and
the secret is never printed or passed as an argument. Preview by omitting `--apply`.

For the two existing accounts, run from the exchange checkout:

```sh
install -d -m 700 "$HOME/.config/fbx-momentum" "$HOME/.config/fbx-reverter"
deploy/aws/pilot-ops.sh house-account house-momentum --key --credentials "$HOME/.config/fbx/house-accounts/house-momentum.json" --key-out "$HOME/.config/fbx-momentum/key.json" --apply
deploy/aws/pilot-ops.sh house-account house-reverter --key --credentials "$HOME/.config/fbx/house-accounts/house-reverter.json" --key-out "$HOME/.config/fbx-reverter/key.json" --apply
```

`--key --key-out <path>` also works with `--out` (and `--resume`) to create the account and its key
in one command. To make a new key later, add `--replace-key` and a new `--key-out` path.

The key file is the one `python3 -m fbx_ccxt.keyfile` writes and the house agents and maker read: one JSON object
with exactly `account` (32 zeros), `id` (32 lower-case hex), `scope` (`trade`) and `secret` (64 lower-case hex).
The public league name is set by `POST /v1/account/agent`, which the trade key signs, so it belongs to the client side.

The weekly challenge uses the earliest visible, non-guest operator with a test-money claim,
breaking ties by account ID. Existing marks take their time from the journal's account opening
record, then the profile's naming time if the opening record is unavailable. An existing mark
with neither time sorts first. New marks use the time the flag is set. The mark transaction
refuses a change that would displace the current challenge bot, so a new house account can be
marked regardless of where its ID sorts. The read-only list shows the ID suffix, name and UTC
account creation time.

To clear the flag for an auxiliary house account, preview with
`deploy/aws/pilot-ops.sh house-account house-momentum --unmark`, then append `--apply`.
The unmark transaction protects the current challenge bot and leaves the identity available for sign-in.

## Operator keys and signed records (plan 1zq)

The owner makes these himself, on his own devices; no agent, server or repository ever holds the
private halves. One kind of key serves both the journal's signed records and recovery approvals
(plan 1zp's `ssh-keygen -Y sign -n fbx-recovery`).

1. On the first device: `ssh-keygen -t ed25519 -C fbx-operator-1 -f ~/.ssh/fbx-operator-1`, with a
   passphrase. On the second device: the same with `fbx-operator-2`. Not `-t ed25519-sk`: a FIDO
   key's signatures do not verify as the journal's plain Ed25519.
2. Copy each passphrase-protected private file once to an offline USB stick; keep the two sticks
   in different places. A lost key cannot be replaced in a running journal.
3. Send only the two `.pub` lines. `fbx-operator key fbx-operator-1.pub` prints the 64 hex
   characters the launch terms' `operators` name; the same lines go into
   `deploy/recovery/allowed_signers`.
4. After launch, read the journal's identity once and keep it:
   `fbx-operator identity --server https://localhost:9444 --ca ca.pem --cert op.pem --key op-key.pem --out journal.pin`
   (through the Session Manager forward); check its launch hash against the launch ceremony's
   record.
   Read the identity again after any restart of the exchange, and compare the new file with the
   pin you keep: the launch hash must be the same, and the generation may be higher. Keep the new
   file as the pin only when the launch hash matches.
5. To sign: `ssh-add -c -t 600 ~/.ssh/fbx-operator-1` (the agent asks you before each use and
   forgets the key after ten minutes). Run `fbx-operator show request.json` first, always, on a
   file the other key holder sent you. Then run
   `fbx-operator sign request.json --pin journal.pin --public-key ~/.ssh/fbx-operator-1.pub`.
   It shows the words and the signing hash. Type the last 6 characters of the hash to confirm, or
   pass them as `--yes-i-read-it <last6>` in a script. Then run `ssh-add -d ~/.ssh/fbx-operator-1`.
   Send the file to the other device for the second signature where two are needed. Then run
   `fbx-operator submit request.json --pin journal.pin --server … --ca … --cert … --key …`.
6. To stop a rail at once with either key alone:
   `fbx-operator pause --rail BTC/bitcoin --pin journal.pin --public-key ~/.ssh/fbx-operator-1.pub --server … --ca … --cert … --key …`.
   Resuming needs both keys.
7. A house address needs both keys and carries its index, which the tool sets: 0 on an Ethereum
   rail (Sepolia and anvil included), null on a Bitcoin rail. `fbx-operator draft house_address --pin journal.pin --set rail=ETH/ethereum --set asset=ETH --set address=0x… --out request.json`.
8. A seat's deposit address needs both keys too, and its signature names the seat's account, so it
   binds the address to that seat only. The owner checks the address on the device's screen for
   its path first. `fbx-operator draft deposit_address --pin journal.pin --set account=<32 hex> --set rail=USDT/ethereum --set address=0x… --set index=<next index from 1> --out seat.json`
   (a Bitcoin rail takes no `--set index`). Sign it on both devices as in step 5. `fbx-operator submit`
   refuses it: the custody client's `address` call delivers the signed file (plan 1zr slice S6,
   not built yet), so keep the file.

Add `--dry-run` to any command to see what it would do; it writes, signs and sends nothing.

## The format-2 step: funding the faucet's houses (spec 1zzk section 13)

The pilot's journal is record format 1. The format-2 step moves it to format 2 at one start, and
from then on the faucet pays from two houses that only operator-signed `house_adjusted` records
fill. The step runs only with a signed file in place, and it applies that file in the same start,
so the faucet is never empty in between. Nothing here is real money.

The float is 30 days of the exchange's daily ceilings. That is 500 claims through the faucet
quota plus 200 API guests, so 700 claims a day and 21,000 claims in 30 days:

| House | One claim | Seed (21,000 claims) |
| --- | --- | --- |
| BTC | 10,000,000 satoshis (0.1 BTC) | 210,000,000,000 satoshis (2,100 BTC) |
| USDT | 10,000,000,000 micro-USDT (10,000 USDT) | 210,000,000,000,000 micro-USDT (210,000,000 USDT) |

The owner does steps 1 to 4 on his own computers, with the two operator keys of "Operator keys and
signed records" above. No agent or server sees a private key: the tool asks ssh-agent for each
signature.

1. In a checkout of this repository at the release that carries the step, print the two keys'
   hex: `fbx-operator key ~/.ssh/fbx-operator-1.pub` and the same for key 2. Then run
   `python3 check/format2_step.py prepare <hex 1> <hex 2> ~/format2`. It writes
   `~/format2/format2-step.unsigned.json` and the exact bytes to sign, and prints the amounts,
   the nonces and the arithmetic above. Check the two amounts: `210000000000` (BTC) and
   `210000000000000` (USDT).
2. On the first device: `ssh-add -c -t 600 ~/.ssh/fbx-operator-1`, then
   `python3 check/format2_step.py sign ~/format2 ~/.ssh/fbx-operator-1.pub`, then
   `ssh-add -d ~/.ssh/fbx-operator-1`. The agent asks before each of the two signatures.
3. Copy `~/format2` to the second device and do the same with `fbx-operator-2`.
4. `python3 check/format2_step.py assemble ~/format2`. It matches the four signatures to the two
   keys, writes `~/format2/format2-step.json` (mode 600) and verifies it. Any time later,
   `python3 check/format2_step.py verify ~/format2/format2-step.json <hex 1> <hex 2>` says
   `PASS` for each record. Send `format2-step.json` to the operator; it holds public keys and
   signatures only.
5. The operator, on the build machine: `deploy/aws/pilot-ops.sh format2-file format2-step.json`.
   It verifies the file locally, refuses one that does not verify without reaching the host, and
   puts it at `/var/lib/fbx/format2-step.json` in the exchange's data directory, mode 600, owned
   by the exchange's user.
6. The release that sets `"format2_step": true` in `deploy/aws/pilot-settings.json` is a blocking
   `format-switch` stop. At its restart the exchange prints one line. `format-2 step: record
   format 2 started, 2 house funding records applied, snapshot written` is success. `format-2
   step refused: <check>: <reason>; starting on record format 1` means nothing was written and
   the exchange serves format 1 as before. Fix the named check and restart.
7. Check `deploy/aws/pilot-ops.sh health`: `format head generation is record format 2`. The first
   seal after the step names rule version 1 (the batch that was open), and later seals name 2.

To top the houses up later, run steps 1 to 5 with the same keys, then restart the exchange with
`format2_step` still on. On a format-2 head the start writes only the records whose nonce is new
(`format-2 step: the head generation is already record format 2, 2 new house funding records
applied`). When the houses run out, `POST /v1/faucet` and `POST /v1/guest` answer 409
`faucet_empty` and create nothing, and `GET /v1/markets` shows `faucet` false.

Trust: at pilot stage the step file is trusted by host access, since only the owner and the
operator can reach the host (owner's decision, 2027-01-01); binding the file to a gated value,
such as its hash in the setting, is a before-real-money item.

Rollback: the step raises no reader floor, so the previous release still starts on the format-2
head. That stops being true only with the format-3 readers-first release (section 12).

## Rehearsing the upgrades on a copy of the real journal

The owner decided on 2027-01-01 (plan decision 7) that both one-way steps are rehearsed on a copy of
the real journal before either runs. `check/journal_rehearsal.py` does this on a work machine with
Docker. It never reaches the pilot, its buckets or AWS. The operator fetches the copy; the tool
only reads the files it is given.

**The archived host backups cannot rebuild the journal from row 1.** Checked on 2027-01-01, the
archive holds 70 backups. Three are old-style full `journal.dump` files (p3 to p5, 1 and 2
December, up to about row 1,054,000). Then come incrementals `journal-rows-from-<N>.copy` from row
1,054,000 to 1,481,000, and from row 3,030,483 on. Rows from about 1.48 million to 3.03 million
are in no backup, and the hash links break at rows 1238001, 1263001 and 1481001. The tool refuses
that chain, as it should. So rehearse on a dump of the live journal.

**The dump.** `pilot-ops.sh journal-dump` streams the whole journal from the live database
straight to the operator's machine. It is a dry run unless `--apply` is given. Run it from a
checkout on the machine that holds the pilot's SSH access (the operator runs these):

```bash
mkdir -p ~/fbx-rehearsal-dump
deploy/aws/pilot-ops.sh journal-dump --out ~/fbx-rehearsal-dump/pilot.copy.gz
deploy/aws/pilot-ops.sh journal-dump --out ~/fbx-rehearsal-dump/pilot.copy.gz --apply
```

It writes `pilot.copy.gz` (the rows in the host backup's copy format, gzipped), `pilot.identity.dump`,
`pilot.kratos.dump` and `pilot.journal-except-journal-rows.dump` (the same `pg_dump -Fc` files a host
backup holds) and, last, `pilot.manifest.json`: the row count, the first and last row, the head
hash, the transaction's isolation and lock timeout as the database reported them, and the bytes and
SHA-256 of every file. It never overwrites a file. How it stays gentle:

- Nothing is written on the host: every stream goes from `docker exec` through SSH to the operator's
  machine, and gzip runs there, not on the 2-CPU host. It refuses to start while a release holds
  `/opt/fbx/release.lock`.
- The three small dumps come first, each `pg_dump` with `--lock-wait-timeout=2s`. The rows follow in
  ONE transaction, `ISOLATION LEVEL REPEATABLE READ, READ ONLY`, with `lock_timeout` 2 s, no DDL and
  no temp table. `temp_file_limit` is 0 and sorts and sequential scans are off, so it reads the
  primary key in order and never spills to disk. Its `statement_timeout` is 600 s plus twice the
  table's size at the rate.
- `psql`, `pg_dump` and the copy's own database process run under `nice` 19 and `ionice` idle.
- The operator's side reads at most `--rate` bytes a second (default `4M`, 4 MiB a second). TCP
  holds the database process back to that pace.
- A watcher asks once a second whether any lock request waits behind the copy. If one does, it
  cancels the copy at once, so the copy can never hold up the writer, even behind a DDL lock.
- It asks the exchange's health route (`/v1/live`) first and then every 15 s. If it does not answer
  200, the dump stops at once, removes its partial files and says so. When the stream is cut for
  any reason, the host side cancels the copy's session.
- It checks the hash chain of every row as it arrives. It prints progress lines, never data.

**Time, load and disk.** At 11.2 million rows the copy is about 6 GB. At the default 4 MiB a second
that is about 25 minutes, plus a minute for the small dumps. On the host the load is one database
process reading about 4 MiB a second in key order at the lowest priority, with `psql`, `docker` and
`sshd` relaying the stream: a few percent of one of the two CPUs and a few MB of memory (COPY
streams; there is no sort and no temp file). The pages it reads pass through the database's shared
buffers and the page cache, and its snapshot holds back cleanup in the journal database while it
runs. Keep 8 GB free on the work machine for the dump; the gzipped copy is much smaller than the
copy itself.

**The command.** From a clean checkout that holds both commits:

```bash
python3 -I check/journal_rehearsal.py run --dump ~/fbx-rehearsal-dump/pilot.copy.gz \
  --release <commit of the format-2 step release> --previous <commit the pilot runs> --work ~/fbx-rehearsal-work
```

`--dump-manifest <file>` names the manifest if it is not `<name>.manifest.json` beside the copy;
the files it lists are read beside it. The tool checks the SHA-256 and byte count of the copy and of
each database dump against the manifest before it opens any of them (`checksum differs: ...`). It
unpacks the copy into the work directory as `journal-rows-from-0.copy` (about 6 GB more), checking
the copy's own SHA-256 and the hash chain of every row from row 1 to the head (`the chain breaks at
row N`). It then restores and verifies the chain in the database exactly as from backups, and runs
the same stages. `--backup` and `--dump` cannot be given together.

**From archived backups** (for a journal whose backups do hold it from row 1). The host backups are
incremental. Each `fbx-<id>` directory holds
`journal-rows-from-<N>.copy`, the rows after row N, so the whole journal is every backup from the
first one (`journal-rows-from-0.copy`) on. Fetch every archived backup, oldest first, with its
manifest. On a machine that holds the operator's AWS access (these commands are for the operator to
run):

```bash fetch-archived-backups
bucket=fbx-pilot-database-backup-688090942172-us-west-2-an
region=us-west-2
dest=~/fbx-rehearsal-backups
mkdir -p "$dest"
aws s3 ls "s3://$bucket/host-backups/" --region "$region" | awk '{print $4}' | grep -E '^fbx-.*[.](tar[.]gz|manifest[.]json)$' > "$dest/list"
while read -r key; do aws s3 cp "s3://$bucket/host-backups/$key" "$dest/$key" --region "$region"; done < "$dest/list"
```

The tool checks each archive's SHA-256 and byte count against its manifest before it opens any of
them, and refuses a mismatch (`checksum differs: manifest <hash>, file <hash>`). It then refuses a
chain with a gap or a wrong link (`fetch every backup between`). The archived backups end about two days back: the
newest ten stay on the host (`pilot-ops.sh backup-list`), so the copy is the real journal up to the
newest archived one.

**Disk and time, either way.** The repository's own measure is 549 MB of heap for 1,057,993 rows, about 519
bytes a row (spec 1zm section 1). At 11.2 million rows that is about 5.8 GB of heap. Plan on the
compressed archives (1 to 2 GB), the unpacked copy files (about 6 GB), the restored database with its
indexes and WAL (about 9 GB) and the image builds (about 10 GB): keep 40 GB free (48 GB with a dump
and its unpacked copy).

**How long the restore takes.** The first real run (2027-01-01, 11,533,562 rows, on build server 2
while unrelated fuzz jobs held its load at 14 to 59) took 8,135 s from the first `pg_restore` to the
end of the chain check. Of that, the `COPY` of the rows took 7,422 s (about 0.8 MB a second). The
journal table's indexes, constraints and triggers were already in place, so each row updated them,
and the WAL forced a checkpoint every two and a half minutes. Then `count(*)` took 106 s and the
chain check 561 s. Placing the 501,245 young segments in the throwaway bucket took 30 more minutes.
The tool now loads the schema without indexes, constraints or triggers (`pg_restore
--section=pre-data --section=data`). Then it copies the rows and builds them after (`--section=post-data`,
with `maintenance_work_mem` 512 MB). During the load, `max_wal_size` is 16 GB and `checkpoint_timeout`
30 minutes; both are put back and a checkpoint taken before any stage measures. The count and head
come from the chain check, not two more scans. Each part's time is in `result.json` under
`restore_parts`. Expect roughly 20 to 40 minutes on an idle machine for the restore, plus the
segments. A loaded host, above all one with IO pressure over 20%, can take several times as long.
Run it on a quiet machine, or read `restore_parts` before you compare runs. The rest is the replays
the rehearsal exists to measure. Expect three to five hours in all, one more when the seed runs.

**The command from backups.** From a clean checkout that holds both commits:

```bash
python3 -I check/journal_rehearsal.py run --backup ~/fbx-rehearsal-backups \
  --release <commit of the format-2 step release> --previous <commit the pilot runs> --work ~/fbx-rehearsal-work
```

**Options, either way.** `--work` must be empty or new. Add `--funding-file <the owner's signed format2-step.json>` to rehearse
the exact file the pilot will read; without it the tool makes two throwaway operator keys in the work
directory and signs its own file. The real keys are not needed: the pilot's format-1 journal holds no
operator keys, and the step checks the signatures against the keys the file's own terms name. Add
`--reader-release <commit>` once the readers-first release (the V28 floor and the
`fbx_append_format_3_s1` grant) exists, and `--format3` to run the switch. `--format3` without a
reader release refuses at once.

**What keeps it off the pilot.** The stack is its own Docker project (`fbx-jr-<time>-<random>`), with
its own Postgres, MinIO, Kratos and ports, and secrets made fresh by `deploy/make-secrets.sh`. Before
anything starts, the tool renders the compose configuration and refuses it if any port is published
on an address other than loopback, if any URL, host or endpoint setting names something that is not
a service of the project or loopback, if an S3 key has no endpoint inside the project, if any AWS
profile, token or credentials file is set, if a service uses host networking or extra hosts, or if a
private directory (`~/.aws`, `~/.ssh`, `~/.config/fbx`) is mounted. No container holds an AWS
credential.

**What it runs, in order**, with the exchange container held to the pilot's size (`t3.small` in
`deploy/aws/terraform/pilot/variables.tf`: 2 CPUs and 2 GiB, `cpus`, `mem_limit` and `memswap_limit`,
read back from the running container into the result):

1. `plant_restart_reason`: a start with a seal interval the exchange refuses. The stage must give up
   within 300 s, after at most three attempts, and its failure line must carry each attempt's exit
   code and last error line. Every start in the rehearsal reads the container's `die` and `oom`
   events the same way, so a start that never serves says why: `exit 137, killed for memory`, or
   the error line it printed, not only lease lines. A memory kill ends the stage at once.
2. `a0_cold_replay`: the windowed replay (`fbx-exchange restore replay`) of the whole journal in
   2 CPUs and 2 GiB, with no time limit. It records the rows, the seconds, rows a second and peak
   memory.
3. `a0_cold_start`: the writer's own start from the first record. The dump holds no snapshot (those
   live in the pilot's records bucket), so this is the pilot's start after a restore from its
   database when no snapshot survives. A start from the launch is a recovery outside the 60 s
   start bound, so this stage passes when the start serves at all inside 2 CPUs and 2 GiB, without
   a restart. It records the time to serving, rows a second, peak memory and whether the writer
   wrote a snapshot before serving. The result records the snapshot's size in the throwaway bucket,
   the time from the end of replay to the snapshot log line, and the time from the end of replay to
   serving. Stage a must then start from that snapshot within 60 s. A hung
   start still ends: the cap is four times the `a0_cold_replay` time, at least 15 minutes and at
   most 8 hours (`COLD_START_HEADROOM`, `COLD_START_FLOOR_S`, `COLD_START_CEILING_S`). The four
   times leave room for the snapshot the start writes and for a busier machine than the replay saw.
4. `a0_seed_snapshot`, only when `a0_cold_start` did not serve: the same start with the memory limit
   lifted to the machine's (still 2 CPUs). It records the time to serve and the peak memory a cold
   start needs, then waits up to 75 minutes for the writer's hourly snapshot and checks its object is
   in the throwaway bucket. Stage a must then start from that snapshot. When the cold start served,
   this stage is skipped by name. The summary's `cold start from the first record` line states the
   result plainly.
5. a: the release starts on the restored format-1 journal. It measures restart to serving, replay
   time and peak memory, gives every account a read key and records every balance, every open order
   in priority order, the first page of fills, the book and the leaderboard. Before taking state,
   the rehearsal waits for `/v1/status` to say `serving`, for the archive to acknowledge the
   captured journal head, for the book to publish `as_of`, and for the leaderboard to finish warming.
   The verifier (`fbx-exchange restore replay`) replays the whole journal.
6. Planted breaks, each on a restart that must serve on format 1, write no step record and change no
   state: no step file (`format-2 step refused: step-file: no file at ...`) and a bad signature
   (`format-2 step refused: funding: funding record 1 is refused: ...`). A bad state reply fails the
   stage and names the route and whether it was taking the before or after state. Stage b starts
   afresh after these plants. A failed prerequisite names the stages that depend on it as skipped.
7. b: a pending seal is planted (the outcome held back, the exchange stopped), then the step runs. The
   journal must gain exactly the seal's outcome, the `format_upgrade` of format 2, each funding
   `house_adjusted` with its house `balance` and the snapshot, beside heartbeat records. It measures
   the same numbers plus the snapshot's size and the time from the upgrade to it, compares every
   account, and runs the verifier. A restart must start from that snapshot with 0 passed over and
   write no new funding record, and a new API guest must be paid.
8. e: the previous release starts on the format-2 journal and serves the same state (the step raises
   no floor).
9. A planted switch without a floor must refuse (`format switch refused: reader-floor: ...`).
10. c and d, only with a reader release: the floor and grant land; a switch with the grant revoked
   refuses; with `--format3` the switch runs, the first seal names rule version 3, the encoding-6
   snapshot is measured and a restart starts from it; then the previous release must refuse to start
   (`schema floor is V28 ... roll forward`). Without a reader release these stages are listed as
   skipped, with the reason.

Every start must serve within `START_BOUND` (60 s), no writer statement may reach
`WRITER_TRANSACTION_BOUND` (2 s, read from the Postgres statement log) and peak memory must stay under
2 GiB. All three bounds are read from the code; a value over one fails the rehearsal.

**Reading the result.** The tool prints one screen: each stage with PASS, FAIL or SKIP, its measures
and its first problems. `result.json` in the work directory holds every number, the start lines, the
container flags, the checksums of the backups or the dump and the commits; `result.sha256` holds its hash. The hash is
what an approval entry's `rehearsal` field cites (see "Approving a planned change").

**What a pass must show before each step.** Before the format-2 release: stages a, both planted
breaks, b (with its restart and the guest) and e all PASS on a fresh dump, with the owner's own
signed file given as `--funding-file`. Before the format switch: the same, plus c, the no-grant break,
d and the refusal of the previous release, run with the reader release and `--format3`. In both,
`plant_restart_reason`, `a0_cold_replay` and `a0_cold_start` must PASS. A release without the fix
for issue 767 fails `a0_cold_start` on the real journal (its start from row 1 holds every row in
memory and is killed at 2 GiB, `exit 137, killed for memory`). The seed stage then lets the later
stages run, but the verdict stays FAIL.

## A Bitcoin payment the node dropped (issue 618)

The mainnet and staging nodes run with `walletbroadcast=0`: Core's wallet never sends a payment again
by itself, neither on its timer (12 to 36 hours) nor when it loads a wallet. The cost: with the manual adapter
alone, **nobody sends a dropped payment to a good wallet again** until the custody service runs on
that journal. The node drops one after 14 days, when its mempool is full, or when it dies uncleanly.

On the custody host, what the running node read at its last start:

```bash
sudo tac /srv/bitcoin/debug.log | sed '/Bitcoin Core version/q' | grep -a 'arg: walletbroadcast'
```

Expect one line, `Config file arg: walletbroadcast="0"`. On no line or any other, stop all sends.

Daily and after each node restart, read `/internal/v1/withdrawals?rail=BTC%2Fbitcoin` with custody's
certificate. Take the newest attempt of each withdrawal that is not `completed`, `failed` or
`cancelled`, if one of its `broadcasts` is `broadcast`. **Of an `ambiguous` withdrawal take only a
`cancel`**: custody sends nothing else for it, and an old `send` or `bump` would race that cancel. With
`cli` for `sudo -u bitcoin bitcoin-cli -datadir=/srv/bitcoin`:

1. `cli getmempoolentry <txid>`. Go on only at error -5, not in the mempool.
2. `cli loadwallet <wallet>`: after a restart it may not be loaded. Error -35, already loaded, is fine.
3. `cli -rpcwallet=<wallet> gettransaction <txid>`. Go on only if `confirmations` is 0. Below 0,
   another transaction took its coins: stop and tell the owner.
4. Read `/internal/v1/rail_state?rail=BTC%2Fbitcoin`. The address a `send` or `bump` pays must be
   `active` under `wallets`. If not, send nothing: the hold and the coins stay as they are. A `cancel`
   pays the house, which is not under `wallets`: its address must be `house.address`.
5. `cli sendrawtransaction <hex>`, the `hex` of step 3 unchanged; it prints the same txid. If refused
   for its fee, try again later. Never make a second payment in its place.

## Recovery (plan 1zp)

Use this when the exchange host's disk, its database or its region is lost. It restores the
journal, the key store and Kratos from the database backup (pgBackRest), the host secrets from
the sealed copy (age), and proves the journal against the archive before anything serves.
`fbx-recover-at` is a test fixture and is never part of it. Every step has a command, what it
must print, and a stop line: on a stop line, stop, keep everything, and tell the owner.

Two people (or a person and an agent) take part: the **operator**, who runs the steps, and the
**witness**, who repeats the proofs of R8 from the evidence alone. Reopening needs both (R11).

### Decide which disaster it is

| Seen | Disaster | Fence (R1) | Restore | New generation |
| --- | --- | --- | --- | --- |
| The host is gone, its disk unreadable, or the instance terminated | D1 host or disk lost | stop or terminate, revoke sessions | R2–R13 onto a new host | no |
| The host answers but PostgreSQL will not start, or its data fails its checks | D2 database corrupted, host alive | stop the host, revoke sessions; keep its volume, never restart its stack | R2–R13 onto a new host, never in place | no |
| us-east-1 is down for hours, the primary bucket unreadable | D3 region lost | revoke sessions (instances unreachable) | **not covered by this procedure** (issue #324): see "Not yet true" | yes |

**A suspected compromise is a stop line.** If anything suggests the old host or its credentials
were taken over (an unknown login, a process or key nobody made, writes nobody explains), fence it
with `--compromise-suspected` added to R1. **Stop** there and tell the owner: R2 then refuses,
because this procedure brings the old secrets back and the rotation procedure is not written (plan
1zp 19.3 B).

Record the time you decided (`T_d`, UTC) and the disaster in the evidence file
`recovery-<date>.txt`; write every command's output there.

### The steps

Where things come from: commands marked *operator* run on the operator's machine with
`export AWS_PROFILE=fbx-pilot` (the pilot account, as in "Prerequisites"), from a clean checkout
of the deployed commit; commands marked *new host* run there over SSH as `admin` with `sudo`, in
`/opt/fbx/deploy`, where the play installs every script named below. On the new host AWS calls
use its instance role (fresh credentials, issued after R1's fence), the records and database
backup buckets come from `/opt/fbx/host.env` (`FBX_RECORDS_BUCKET`, `FBX_DATABASE_BACKUP_BUCKET`),
and images are the digests in `host.env` (`FBX_EXCHANGE_IMAGE`, `FBX_POSTGRES_IMAGE`), pulled
from the pilot's ECR by the host's credential helper.

**R1 (operator). Fence the old host (stop line).** It must never write to the bucket again. Pick a
recovery id (lower-case letters, digits and dashes, for example `r20261223`); every operator step
records into `~/.config/fbx/recovery-<id>.jsonl` and keeps its evidence in `~/.config/fbx/recovery-<id>/`.

```bash
export AWS_PROFILE=fbx-pilot
bash deploy/recovery/fence.sh <recovery id> D1
```

Use `D2` for a corrupted database on a live host. The instance comes from Terraform's
`exchange_instance_id`; if the state is gone, add `--instance <id>`
(`aws ec2 describe-instances --region us-east-1 --filters Name=tag:Name,Values=fbx-pilot-exchange --query 'Reservations[].Instances[].InstanceId' --output text`).
A terminated instance has no DNS name left, and one terminated more than about an hour ago is no
longer described at all: add `--host <old host name>` (the `hostname -s` it had, as in its sealed
secrets' names) and the script puts the session and instance denies, the only fence left for it.
An instance that is no longer described is fenced only when its id is Terraform's
`aws_instance.exchange` (the script reads the state first), so a typed id cannot fence nothing;
with no readable state, fence it by hand with the owner.

The script refuses credentials of another account, an instance not found in us-east-1 (unless
`--host` names a gone one), an instance not named `fbx-pilot-exchange`, and a profile whose role
is not one of the two writer roles. **It refuses when `recovery-fence` already holds another
recovery's fence**, from any machine: the instance in front of you may be the host that recovery
made. It prints what it found. A new incident needs `--after <that recovery id> --approvals
<signature> <signature>`: both approvers sign the line
`bash deploy/recovery/verify-approvals.sh <new id> new-incident --after <that id> --instance <instance> --print`
prints (it names both recoveries and the instance to fence), kept in the record folder. It is
accepted only for an instance launched after that fence (or a vanished one that is Terraform's
exchange instance), and the earlier denies are kept. **It refuses a recovery whose statements the
policy holds when this machine has no record of its R1: this recovery was started elsewhere.** One
operator machine owns a recovery (plan 1zp 19.9). After every event R1 and R2 copy the record
(`~/.config/fbx/recovery-<id>.jsonl` and `recovery-<id>/`) to
`s3://fbx-pilot-database-backup-688090942172-us-west-2-an/recoveries/<id>/` with the operator's
credentials, so the refusal names the copy and the command that puts it in place:
`aws s3 cp --recursive --region us-west-2 s3://fbx-pilot-database-backup-688090942172-us-west-2-an/recoveries/<id>/ ~/.config/fbx/`.
The copy holds no plan or apply file (they carry `pilot.tfvars` values: the alert address, the
testers' addresses, the operator's address); the record keeps their digests, and R2 run from a
fetched record makes a fresh plan. R1 makes its first copy after the deny is written.
A copy R1 could not make does not stop the fence: R1 records it and prints `RECORD NOT COPIED`
last, with the commands to copy it by hand; R2 does not start until the copy is present and equal
by digest. R1 writes the role the old host's profile resolves to first (production's
`fbx-pilot-writer` when it has none), so a stop between the two writes leaves the live role fenced.

**A record lost with no copy** (the operator machine died before any copy was made): stop, and
reconcile with the owner by hand; nothing scripts it. Read what the policy holds on both roles:
`aws iam get-role-policy --role-name fbx-pilot-writer --policy-name recovery-fence` and the same for
`fbx-pilot-cert-writer`. The statement Sids name the recovery (`R` and the id in hex): its
`...Sessions` (or `...SessionsCompromised`) cutoff and its `...Instance` ARN. Keep the cutoff and the
compromise Sid exactly as they are; if one role lacks the recovery's statements, the owner copies
them from the other role, unchanged, with `aws iam put-role-policy`. Then rebuild the R1 `begin` line only
in `~/.config/fbx/recovery-<id>.jsonl` with the owner, with the fields the script writes
(`old_instance` from the policy's ARN, `old_host`, `state`, `image_id`, `profile` and `volume` from
`aws ec2 describe-instances --region us-east-1 --instance-ids <that instance>` and its sealed
secrets' names, and `disaster`, `compromise` and `after` as decided). Run R1 again: it keeps the
policy's cutoff and compromise, fetches the seal and the owners lists, and writes its own `pass`.
`bash deploy/aws/pilot-tf.sh state show -no-color aws_instance.exchange` shows what R2 had done; if
R2 had already made a host, the owner decides between finishing it by hand and a new recovery id
with `--after <id>` and the new-incident approvals.

**R2 (operator, then new host). A new host, stack stopped.** `aws_instance.exchange` has
`prevent_destroy`, so Terraform refuses to replace it (plan 1zp section 19.1). The script leaves the
old instance stopped, fenced and whole for evidence, outside Terraform, and makes a new one from the
AMI the old one ran (`--ami <ami>` only when R1 could not read it). `PHASE` is the phase the old
host ran: `production` for the real-money exchange, `certification` for the test one. A journal
with rails (every real-money journal) is restored with its operator and custody listeners, so give
the custody service's client certificate (from the custody host) and each operator's `op.pem` (from
their machines); the script computes the leaf-key digests (SHA-256 of each certificate's public
key). For certification, `deploy/pilot-cert/evidence/cert-artifacts.json` keeps both lists. Run it
from a clean checkout of the deployed commit:

```bash
bash deploy/recovery/new-host.sh <recovery id> <deployed commit> production custody-client.pem op1.pem op2.pem
```

It refuses without a passed R1 (and says "started elsewhere" when the policy holds this recovery
and this machine does not), when the policy does not hold this recovery's whole fence on both roles
or records a suspected compromise, after R1 recorded no sealed secrets, from a checkout that is not
the commit, not clean or not on `origin/main`, when `R1-owners.json` is not the manifest R1
recorded (its digest and count), and when R1 kept no owners list unless
`--no-owners-list <signature> <signature>` gives two signed approvals of the statement
`bash deploy/recovery/verify-approvals.sh <recovery id> no-owners-list --print` prints (the owner's
path when no list existed). In D2 it first keeps an EBS snapshot of the old root volume. It checks
that the old AMI still exists, records `terraform state show aws_instance.exchange` (its id must be
the fenced instance) before `terraform state rm aws_instance.exchange`, plans with the old AMI and
checks `terraform show -json` of the saved plan: the AMI variable is the old host's, and the only
changes are `aws_instance.exchange` created (the old AMI, profile and name) and `aws_eip.exchange`
moved to it, every other attribute of the address kept (after a terminated or gone old host the
address is already unassociated, and only then is an empty `before.instance` accepted) and every
other resource and output a plain no-op, with no moved or imported object. Anything else is **not
applied**; the old instance can be put back with `terraform import aws_instance.exchange <old id>`.
It copies the saved plan into the record folder (owner-only), checks that copy and applies that
copy, by digest. After `apply` it requires a new instance id and `describe-addresses` showing the
Elastic IP on it. When `describe-addresses` does not show the address yet right after the apply,
run R2 again: a re-run reconciles it from the state. An apply that made the instance but not the
move, or a state read that fails, **stops for reconciliation with the owner**; an instance named
`fbx-pilot-exchange` launched since the apply began (by AWS's clock) that Terraform did not record
stops R2 until the operator has established whose it is. Before the plan R2 describes the old
instance again: an old host terminated since R1 is recorded, and its unassociated address accepted.
Then it moves the old
host's pinned SSH key from `~/.config/fbx/pilot-exchange-known_hosts` into the evidence folder,
pins the new host's key, runs the plays with `stack_running=false` (and the custody overlay with
the two lists), and on the new host moves the play's fresh secrets directory to
`/opt/fbx/state/secrets.fresh` after listing it. It then requires the unit `disabled`, no
`fbx_postgres` volume and, with the overlay, `compose.pilot-custody.yaml` twice in the drop-in and
the two lists in `/opt/fbx/custody.env`. Last it writes `/opt/fbx/recovery/<recovery id>/r2.json`
(the old and new instance, the old host, the commit, the owners lists R1 kept with their digests,
or the signed waiver) and those lists on the new host, and checks their digests there. Expected:
`PASS R2: <new id> replaces <old id> ...`. **Stop on any FAIL.** A run after a stop continues from
the record and from Terraform's state: a state removal or an apply that happened but was not
recorded is found, never done twice. R4 to R8 run the restore steps through `FBX_COMPOSE` without
the custody file: they open no listener. R9 starts the unit, whose drop-in carries the overlay.

**R3 (operator, then new host). Unseal the host secrets.** R1 printed the old host's newest
seal (`seal secrets/<host>-<time>.tar.age`); on the new host, with the owner's age identity file brought by the
owner (it is never kept on a host), unseal it:

```bash
cd /opt/fbx/deploy && set -a && . /opt/fbx/host.env && set +a
sudo env AWS_REGION="$FBX_DATABASE_BACKUP_REGION" FBX_POSTGRES_IMAGE="$FBX_POSTGRES_IMAGE" /opt/fbx/deploy/recovery/unseal-secrets.sh "$FBX_DATABASE_BACKUP_BUCKET" <that key> <identity file> /opt/fbx/state/secrets
sudo chown -R fbx:fbx /opt/fbx/state/secrets
```

Name the old host's newest sealed file, never `newest` across hosts: after a key rotation or an
earlier recovery, another host's seal can hold another wrapping key.

Expected: `unsealed secrets/<host>-<time>.tar.age into /opt/fbx/state/secrets: <n> files`, and
`master_key`, `kratos.env`, `pgbackrest.env` among them. Then shred the identity file copy.
**Stop if no sealed file is found.**

**R4 to R8 run as one command on the new host** (plan 1zp section 19). It records every command's
output in `/opt/fbx/recovery/<recovery id>/<step>.txt`, each step's begin, pass or stop in
`steps.jsonl`, and refuses to go past a failed stop line:

```bash
export FBX_COMPOSE="-p fbx -f compose.yaml -f compose.identity.yaml -f compose.invites.yaml -f compose.cert.yaml -f compose.pilot.yaml -f compose.pilot-identity.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml"
cd /opt/fbx/deploy && set -a && . /opt/fbx/host.env && set +a
sudo -E /opt/fbx/deploy/recovery/recover.sh <recovery id> run
```

For a point in time, add `'YYYY-MM-DD HH:MM:SS+00'` and, after tampering, the repository time
(R4). Before anything it proves where it runs: R2's `r2.json` for this recovery id must be there,
and the instance metadata service must name the instance R2 made. It refuses an exchange image that
holds `fbx-recover-at` (it lists the image with `docker export`), a recovery script that calls it,
a secrets directory without R3's `master_key`, `kratos.env` and `pgbackrest.env`, a one-off
container of an earlier attempt still running, and a second `recover.sh` while one holds the
record's lock. R4 never restores into an existing `fbx_postgres` volume and never removes one: keep
`docker volume inspect fbx_postgres` in the evidence, and the owner decides whether it is removed
before a retry, or the recovery starts again on a fresh host: R2 refuses a second pass for the
same id, so that is a new recovery id, whose R1 needs `--after <this id>` and the new-incident
approvals and fences the host this recovery made, then R2 to R8 as written. Every later step checks that
the volume is the one R4 made (its creation time). R5's 600 s run from the start of PostgreSQL to
the end of its recovery. Expected: `PASS` for each step and `PASS R4-R8:
cut <seq>, H_archive <gen:seq:hash>`. On `STOP <step>`: stop, keep everything and tell the owner.
After the cause is found and fixed, `recover.sh <recovery id> retry <step> '<what was done>'` runs
that step again and the ones after it; steps that passed are never run again, and a step that
began and never ended (a cut connection), or whose record line was cut off, is refused until
retried; the cut-off line is kept as written. `recover.sh <recovery id> status` prints each step's
state. The commands below are what each step runs and what it checks;
type them only to diagnose a stop, never to pass a step.

**R4 (new host). Restore the database cluster.** Journal, key store and Kratos come back at one point:

```bash
export FBX_COMPOSE="-p fbx -f compose.yaml -f compose.identity.yaml -f compose.invites.yaml -f compose.cert.yaml -f compose.pilot.yaml -f compose.pilot-identity.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml"
cd /opt/fbx/deploy && set -a && . /opt/fbx/host.env && set +a
sudo -E /opt/fbx/deploy/recovery/restore-database.sh newest
```

Expected: pgBackRest's `restore command end: completed successfully` and `restored into
fbx_postgres in <n> s`. Before pgBackRest changes anything, the script writes the recovery marker
`recovery-pending` into the `exchange-data` volume (`fbx-exchange restore mark`, which prints
`{"marked":"/var/lib/fbx/recovery-pending"}`); if it cannot, it stops with nothing restored. From
here on, the restored exchange needs R9's fresh signed pauses. For a point in time instead of the newest WAL, pass
`'YYYY-MM-DD HH:MM:SS+00'`; if the repository was tampered with, add the repository time from
before the tampering as the second argument (`--repo-target-time`). **Stop on any error.**

**R5 (new host). Start PostgreSQL alone and wait for it to finish recovery.**

```bash
sudo -E docker compose $FBX_COMPOSE up -d --wait postgres
sudo -E docker compose $FBX_COMPOSE exec -T postgres psql -X -At -U postgres -c 'SELECT pg_is_in_recovery()'
```

```bash
sudo -E docker compose $FBX_COMPOSE exec -T postgres psql -X -At -U postgres -d journal -c 'SELECT max(seq) FROM journal'
```

Expected: `f`, then a sequence number a minute or so of writes behind the archive's head. **Stop if it is not `f` 10
minutes after the start command, or if the second command fails (`database "journal" does not exist`): R4 restored
nothing and PostgreSQL made a new, empty cluster.** (Rehearsal attempt 3: a broken R5 exited 0
and R5 alone did not show it.)

**R6 (new host). Bring the journal level with the archive.**

```bash
sudo -E docker compose $FBX_COMPOSE run --rm install
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore check
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore catch-up
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore check
```

Expected: `check` exits 3 (`"state":"behind"`, the archived segments after the restored
database's last) or 0; `catch-up` exits 0 with `"state":"level"` and a `head` equal to
the last `check`'s `head` (exit 0, `"state":"level"`). Write it down as `H_archive`.
**Stop if any exit or head differs from these expectations.** Exit 4 (`ahead`) means the
database still holds rows past the archive. Keep the stack stopped and investigate. A start
refuses a database behind the archive, so skipping this step cannot fork the archive. Cost:
one listing plus one get per segment archived after the database's cut, about a minute of
writes (the backup's WAL interval), whatever the history's length.

**R7 (new host). Verify from the archive checkpoint (the R7 timing gate).**

```bash
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore verify
```

Expected exit 0. Record the JSON `checkpoint`, `head`, `records`, `segments` and `limit` and
the wall time. Report the number of records checked after the checkpoint and the time. The
head must equal R6's `H_archive`. The verifier checks the newest locked archive checkpoint
against the database and the archived segment, then compares the suffix within 350,000 records
and 20 minutes. A missing or mismatched checkpoint starts the bounded walk at genesis.
**Stop on a nonzero exit or a different head.** If the bounded walk refuses for distance or time,
keep trading and custody stopped. Audit the whole archive against the stopped journal, then
repeat the bounded verification and check the same head:

```bash
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore audit
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore verify
```

The offline audit must exit 0 and publish a checkpoint. A breach requires the recorded-breach
procedure. Count offline audit time separately from the R7 timing gate.

**R8 (new host). Suspend API keys, end sessions and prove accounts before serving.**
Keep the exchange stopped through the offline checks below. A key revoked or a password changed after the database cut could work again. Suspend keys
until their owners re-enable them and end all sessions:

```bash
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps exchange restore suspend-keys
sudo -E docker compose $FBX_COMPOSE exec -T postgres psql -X -At -v ON_ERROR_STOP=1 -U postgres -d kratos -c 'TRUNCATE sessions CASCADE; SELECT count(*) FROM sessions'
```

Expect the number of live keys suspended and `0` sessions. **Stop on error or an unexpected
result.** The witness repeats the following proofs.

1. Chain: R6's catch-up head equals the last `check`'s `H_archive`.
2. Owners: every account the journal opened has exactly one open `account` row, and that row's
   identity is a Kratos identity; each owner's balances at the head are listed:

   ```bash
   sudo -E /opt/fbx/deploy/recovery/prove-accounts.sh --cut <R5's journal head>
   ```

   Expected: one `account <id> identity <uuid> kratos yes balances BTC=<available>/<reserved>
   USDT=...` line per account, a `lost-owner <id> opened at <seq> after the database cut <cut>`
   line for each account opened after the backup's cut, and `PASS ...`. Then `recover.sh` compares
   with the owners lists kept before the disaster (`owners/<old host>-<time>.json`, written daily
   by `fbx-seal-secrets.service` with `snapshot-owners.sh`, each holding the journal head it was
   taken at). It uses only the lists R1 fetched by version and R2 copied with their digests
   (`/opt/fbx/deploy/recovery/owners.py`). It stops on a list whose bytes are not the ones R1 kept,
   a list of another host than the fenced one, a list that does not match its own digest, an
   account whose owner differs from any list, an account a list names that the restore no longer
   knows, and an account opened before a list's journal head that the list leaves out (so an empty
   list taken after accounts existed is refused, and one taken before any is accepted). It prints
   `unlisted` for accounts opened after the newest list, `lost-owner-listed` with the identity for a
   lost owner a list names, `opening-never-opened` for a key-store row still opening that the
   journal never opened (prove-accounts ignores it), `other-journal` for a list of an earlier
   journal on the same host (lists name their journal's launch; older lists without one are left
   out too), and `PASS owners: ...`. With no list of the recovered journal it stops; the owner's
   path is two signatures of the line (with `D=~/.config/fbx/recovery-<recovery id>` and the new
   host's `steps.jsonl` copied there)
   `bash deploy/recovery/verify-approvals.sh <recovery id> no-owners-list --steps "$D/steps.jsonl" --print` prints,
   given to `bash deploy/recovery/new-host.sh <recovery id> waive-owners --steps "$D/steps.jsonl" "$D/a.sig" "$D/b.sig"`,
   which puts the waiver into the host's `r2.json`; then `recover.sh <recovery id> retry R8.prove_owners '<what was done>'`.
   R8 rebuilds the signed line from its own evidence (this recovery, the old and new instance,
   the commit, `H_archive` and the steps file as it stood at the stop) and refuses a waiver approved
   for another stop or another recovery. The witness compares each line's balances with the archive's last `balance` record for
   that account at `H_archive`, and repeats the owners comparison from the lists in
   `/opt/fbx/recovery/<recovery id>/owners/`.

   Each difference has exactly one answer:

   | What R8 or R9 shows | Answer |
   | --- | --- |
   | `lost-owner`: an account opened after the cut has no owner (its registration was lost) | Go on. Write the account and its balances into the evidence; the owner is contacted after reopening and registers again; the account stays unreachable but its balance stays in the journal until a re-link exists (issue #330). |
   | any `FAIL` line: an account opened before the cut without exactly one owner held by Kratos | **Stop.** |
   | R9: a password changed after the cut is the old one again | Go on. Every session was ended in R8; the notice (R9) tells every user to change their password if they changed it in the hour before `T_d`. |
   | R9: an API key made after the cut is unknown (401) | Go on. The owner makes it again. |
   | R9: an API key revoked after the cut appears suspended | Go on. The notice tells owners to revoke the key again. |
   | any other R8 or R9 answer than the expected one | **Stop.** |
3. Balances: after R9's start, each account's `/v1/balance` equals the last `balance` record of
   that account and asset in the archive.

**Stop on any difference.**

**R9 (new host). Keep custody stopped, start the stack, record a fresh pause for every rail,
then check readiness.** Start R9 only after R6, R7 and the offline R8 checks have passed.
First, on the custody host, stop the custody service and keep it from starting:

```bash
sudo systemctl disable --now fbx-custody
systemctl is-active fbx-custody; systemctl is-enabled fbx-custody
```

Expected: `inactive` and `disabled`. **Stop if either differs.** Hold all manual sends. Custody
starts again only in R13.

R4 and R6 marked the exchange data volume. The exchange cannot verify that operators completed
R6, R7 and R8. Both operators review the recorded heads, verification output, key suspension,
session count and account proofs, copy the new host's `/opt/fbx/recovery/<recovery id>/steps.jsonl`
(and, for the witness, its `r2.json`) into the recovery's record folder, and sign the line
`bash deploy/recovery/verify-approvals.sh <recovery id> r9-signoff --steps <record folder>/steps.jsonl --print`
prints, as in R11 (the witness adds `--r2 <record folder>/r2.json`); the operator's same command
with the two signatures instead of `--print` checks them. This two-key pause sign-off
is the operators' attestation that R6 through R8 passed. One operator uses one key for each
on-wire pause. R13 separately requires both keys to resume a rail.

The startup log gives the head for this process. The gate requires an operator pause in the
same generation with a sequence strictly greater than that head, acknowledged by the archive,
for every rail in the launch terms. Pause each rail again even if it was paused at backup.
A restart with `recovery-pending` still present captures a new startup head. Repeat the entire
round of fresh pauses after that restart. An unreadable, nonempty or invalid marker keeps the
exchange closed.

While the gate holds, `credit`, `authorize`, `broadcast`, `sent`, `withdrawals` and all
other custody calls are refused. `GET /v1/live` answers 200 `{"state":"recovering"}` on
each listener so a monitor can see that the process is alive. `GET /v1/status` answers 503
`recovering` with `Retry-After`. Only the operator listener's `identity` and one-key
`rail_paused` calls also reach their handlers.

Use ONE operator key through the Session Manager forward. Use the pin kept under
"Operator keys and signed records", step 4. Keep public trading closed until R11.
From the start command, allow 2,400 seconds in total to start the stack, record the new
pauses, and get HTTP 200 from markets in the recovered generation and HTTP 401 from
anonymous who-am-I. The generation is the first field of `H_archive`. Rollout readiness
(W8, `/v1/markets` 200) fails until the last pause is acknowledged. Run rollouts only after R9.

On the new host, in the shell that will also run the readiness loop below:

```bash
deadline=$((SECONDS + 2400))
timeout 2400s sudo systemctl enable --now fbx-pilot || exit 1
```

On the operator's machine, through the forward:

```bash
fbx-operator identity --server https://localhost:9444 --ca ca.pem --cert op.pem --key op-key.pem --out journal.now || exit 1
cmp <(jq -S 'del(.generation)' journal.pin) <(jq -S 'del(.generation)' journal.now) || exit 1
```

Expect `identity` to answer and `cmp` to print nothing. Check that public `/v1/markets`,
`/internal/v1/withdrawals?rail=BTC/bitcoin` from the custody host with its client certificate,
and `HEAD /operator/v1/identity` through the forward with the operator client certificate each
answer 503. The public and custody probes and the operator's `GET /v1/status` return the
`recovering` code in their bodies. **Stop if a check differs.** Record the fresh pauses through
the forward.

```bash
ssh-add -c -t 600 ~/.ssh/fbx-operator-1
for rail in BTC/bitcoin USDT/ethereum; do
  fbx-operator pause --rail "$rail" --pin journal.pin --public-key ~/.ssh/fbx-operator-1.pub --server https://localhost:9444 --ca ca.pem --cert op.pem --key op-key.pem || exit 1
done
ssh-add -d ~/.ssh/fbx-operator-1
```

Name every rail in the launch terms. Include `ETH/ethereum` if those terms list it. Require
exit 0 and `journaled:` with `"first":true` for each pause. Keep each printed
`position.generation` and `position.seq`. Compare each generation with the startup head and
each sequence with that head's sequence. After the last pause is acknowledged, the next
guarded request logs
`fresh operator pauses are acknowledged on every rail: the recovered exchange opens its routes`.
Repeat the three requests and expect HTTP 200 on each. Check that the markets
`watermark.gen` is the recovered generation and `watermark.seq` is at least the largest fresh
pause sequence. The exchange removes and flushes `/var/lib/fbx/recovery-pending` when it opens.

**Stop if a check differs, a pause is refused, or readiness reaches its deadline.** If the
archive never acknowledges a pause, the gate stays closed. Keep custody stopped and trading
closed. Save the tool output and run `sudo -E docker compose $FBX_COMPOSE logs exchange`. Check
for records-outage, clock, lease or marker errors. Compare the archive's `check-records` end
using the recovered stack and archive settings from R12 with the latest printed pause
position. Pass each known pause as a `generation:seq` argument to `check-records`. Require a
matching `at <generation>:<seq>:` record for the right rail and `cause=operator`. Check the
archive bucket, credentials and connectivity from the recovered host. An unacknowledged
pause may already be in PostgreSQL. Keep the journal and the marker for reconciliation.

If the logs report a marker error, stop the exchange and check the file as the exchange user
on the same data volume:

```bash
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps -T --entrypoint /bin/sh exchange \
  -ec 'p=/var/lib/fbx/recovery-pending; test -f "$p" && test ! -L "$p" && test -r "$p" && test ! -s "$p"'
```

Expected exit 0. Repair access to the volume or marker. If the marker is damaged, move it
to the recovery evidence with the exchange stopped, then recreate it on the same volume.
Leave a valid marker in place.

```bash
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps -T exchange restore mark
```

Require exit 0 and repeat the file check before restarting. After fixing the archive or
marker, recheck R6 through R8 while stopped, update the two-key sign-off and restart R9
with a fresh round. If the recovered host still cannot write to the archive, keep it closed
and recover on a host with working access, starting at R1. On a successful round, finish
readiness on the new host:

```bash
base=https://pilot.fbatchex.com
generation=<H_archive-generation>
for route in /v1/markets /auth/sessions/whoami; do
  while (( SECONDS < deadline )); do
    budget=$((deadline - SECONDS))
    if (( budget > 2 )); then budget=2; fi
    status=$(curl -sS --max-time "$budget" -o /tmp/fbx-recovery-readiness.json -w '%{http_code}' "$base$route") || status=000
    case "$route:$status" in
      /v1/markets:200)
        jq -e --arg g "$generation" '.generation == $g' /tmp/fbx-recovery-readiness.json >/dev/null || exit 1
        break ;;
      /auth/sessions/whoami:401) break ;;
      *:000|*:502|*:503) sleep 0.25 ;;
      *) exit 1 ;;
    esac
  done
  (( SECONDS < deadline )) || exit 1
done
```

**Stop if readiness fails.** A known tester proves their old session and suspended key
each answer 401, signs in with password and TOTP, re-enables a key, and reads their balance
and resting orders with it. A revoked key answers 401. One new test order is accepted and
the archive contains its acceptance record. **Stop on any difference.** Never set
`FBX_LAUNCH_BESIDE` in this procedure.

Recovery is ready only when that test order is accepted. Markets can answer 200 first. When
the gate opens, the exchange journals every scheduled time it missed while down. Until it
catches up, `GET /v1/status` and every order answer 503 `resuming`. Send the test order again
every 2 seconds while it answers `resuming`, until the R9 deadline. Any other refusal stops
R9. The catch-up writes one record per missed scheduled time: about 2 records for each
second of outage at the 500 ms seal interval. The measured catch-up rate varies: about
1,231 records a second in recovery attempt 18 (2026-12-11, server 1) and 328 to 860 in
attempt 19, on faster hardware than the pilot host. Plan on the slow end:

| Outage | Records owed | Wait at 328 records/s | Wait at 1,231 records/s |
|---|---|---|---|
| 1 hour | 7,200 | 22 s | 6 s |
| 1 day | 172,800 | 9 min | 2 min 20 s |
| 4.6 days | about 790,000 | 40 min | 11 min |

The catch-up shares R9's 2,400-second budget with every other R9 step, so at the slow rate
an outage longer than about 4 days cannot finish inside R9, and at the fastest measured rate
the limit is about 17 days (issue #387). No rate has been measured on the pilot host.

To tell slow progress from a hang, read `watermark.seq` in the 503 `resuming` body twice,
10 seconds apart: it must rise. If it rises, the exchange is catching up; if the R9 deadline
arrives first, stop, keep the gate result, and record the two readings and their times: the
exchange stays closed to orders and no money moves. If it does not rise, treat it as a
failed R9 and stop.

At R11, send every account holder and the status page these words (fill `T_d`):

> The exchange was restored from its records after an outage at `T_d` UTC. No order or trade
> you were told was accepted is lost. For your safety we signed everyone out and suspended every
> API key. Sign in with your password and authenticator code. Open Account → API keys and
> choose Re-enable for each key you still use. If you revoked a key before the outage, revoke
> it again. Revoke keys you no longer use or do not recognise. If you changed your password or registered in the hour
> before `T_d`, that change may be lost: change your password again, or register again and
> write to us so we can link your account.

**R10 (new host). Backups again.** `sudo /opt/fbx/deploy/database-backup.sh full` (a new
timeline in the same repository), then `sudo systemctl start fbx-seal-secrets.service` and
`sudo journalctl -u fbx-seal-secrets.service -n 3`, and re-run the play without
`stack_running=false` so the unit and the timers are enabled. Expected: `completed
successfully`, `sealed s3://...`, and `systemctl list-timers 'fbx-*'` lists the four timers.
**Stop on a failed backup, seal or timer check.**

**R11. Two approvals, then reopen trading.** The operator and the witness each sign one line that
names this recovery and this decision. From a clean checkout of the deployed commit, with the new
host's `steps.jsonl` (and, for the witness, `r2.json`) copied into the record folder, so nothing is
written into the checkout:

```bash
D=~/.config/fbx/recovery-<recovery id>
bash deploy/recovery/verify-approvals.sh <recovery id> r11-reopen --steps "$D/steps.jsonl" --print > "$D/r11.txt"
ssh-keygen -Y sign -f <own key> -n fbx-recovery "$D/r11.txt"
bash deploy/recovery/verify-approvals.sh <recovery id> r11-reopen --steps "$D/steps.jsonl" "$D/operator.sig" "$D/witness.sig"
```

The witness, without the operator's record, prints the same line with
`--steps <their copy of steps.jsonl> --r2 <their copy of r2.json> --print`, in their own folder
`~/.config/fbx/recovery-<recovery id>/`.

The line is `fbx-recovery-approval-1 recovery=<id> gate=r11-reopen old=<old instance> new=<new
instance> commit=<release> head=<H_archive> evidence=<sha256 of steps.jsonl>`, rebuilt from the
operator's record and the steps file, so a signature over another recovery, another gate (R9's
sign-off), another head or a rehearsal cannot pass. `deploy/recovery/allowed_signers` lists the
approvers, one line each: `<principal> namespaces="fbx-recovery" ssh-ed25519 <key>` (add
`,valid-before="YYYYMMDD"` to let a key expire). It is read from the release commit itself
(`git show <commit>:deploy/recovery/allowed_signers`), so an uncommitted line counts for nothing,
and it is committed empty; the owner adds the two keys in a reviewed change. The script refuses
fewer than two signatures, a checkout that is not the release commit, not clean or not on
`origin/main`, a signers file
with fewer than two keys, a key or principal listed twice, a wildcard principal, any option but
the namespace and validity (never `cert-authority`), an unknown or expired key and two signatures
by one key. Expected: `PASS: <the line>` and `PASS: approved by <principal> (<fingerprint>) and
<principal> (<fingerprint>)`.

Two different listed keys must verify. **Today both keys would be the owner's**: a known
weakness that the real-money plan lists as "second key holder before testers". The owner
decides reopening for production; certification reopens after both signatures.

**R12. Independently walk the whole archive before resuming money movement.**

```bash
sudo docker run --rm -e AWS_REGION="$FBX_PRIMARY_REGION" -e FBX_BUCKET="$FBX_RECORDS_BUCKET" "$FBX_EXCHANGE_IMAGE" check-records
```

Require exit 0, `stop: end`, zero objects off the chain and an end in the recovered
generation at or beyond `H_archive`. If it ends exactly there, the end hash must match.
Keep its output with the evidence. The exchange's startup audit also compares the archive
with the restored database from genesis. A breach stops the writer and is latched across
restarts. **Leave both rails paused on any failure.**

Trading can resume within the bounded recovery path once its other stop lines pass. The
R7 verification step is bounded at 20 minutes and 350,000 records. Money movement waits
for the full independent walk. Attempt 10's R12 measured 348.3 s for 1,509,742 records,
about 4,334 records/s. At the pilot planning rate of 350,000 records/day, the same rig rate
gives `30 × 350,000 × 348.3 / 1,509,742 ≈ 2,422 s` (40.4 min) and
`90 × 350,000 × 348.3 / 1,509,742 ≈ 7,267 s` (121.1 min), plus approvals. These are
extrapolations from the rig measurement, and the AWS time remains unmeasured.

**Trading and money reopen at different times, on purpose.** Trading reopens after the
bounded R7, before the full audit finishes. Deposits and withdrawals do not: they stay
behind the startup genesis audit and the two-key resume below. So until the full audit ends,
orders may trade on a ledger whose early history is unverified; no money can leave; a breach
latches the writer and stops trading.

**Clear a local archive breach marker before R13, if present.** The exchange fsyncs
`archive-breach` in its data directory before trying to record the breach in PostgreSQL.
The Compose stack stores it at `/var/lib/fbx/archive-breach` in the persistent
`exchange-data` volume. The startup log identifies the marker, and it keeps rail resumes
blocked even after a clean startup audit.

1. Stop the exchange. Keep a copy of the marker with the recovery evidence and have the owner
   resolve the breach. If PostgreSQL recorded it, follow “A recorded archive breach” above.
2. Run the independent R12 full walk again and keep its passing output. Require it to meet all
   R12 stop lines for the recovered generation and head before clearing the marker.
3. With the exchange still stopped, remove only the marker and flush the volume. Use the
   recovered stack's Compose settings. Restart the exchange and wait for its own clean
   startup audit (the line `archive walk: ... done in ... ms` in its log) before requesting
   R13. The separate `recovery-pending` marker of R9 needs no step: the exchange removes it when it
   opens.

```bash
sudo -E docker compose $FBX_COMPOSE run --rm --no-deps -T --entrypoint /bin/sh exchange \
  -ec 'rm -- /var/lib/fbx/archive-breach && sync -f /var/lib/fbx'
```

**R13. Resume the rails with two keys.** Only after R12 passed, and after the archive breach
marker (above) is cleared if one was present. For each paused rail in the launch terms,
starting with `BTC/bitcoin`, the two operators make one request and each signs it on their
own device. On the first operator's machine:

```bash
fbx-operator draft rail_resumed --pin journal.pin --set rail=BTC/bitcoin --out resume-btc.json
fbx-operator show resume-btc.json
ssh-add -c -t 600 ~/.ssh/fbx-operator-1
fbx-operator sign resume-btc.json --pin journal.pin --public-key ~/.ssh/fbx-operator-1.pub
ssh-add -d ~/.ssh/fbx-operator-1
```

`show` prints the record, the rail and the journal in words; `sign` prints the signing hash and
asks for its last 6 characters. Send `resume-btc.json` to the second operator, who runs `show`
again, then `ssh-add -c -t 600 ~/.ssh/fbx-operator-2`, the same `sign` with `fbx-operator-2` and
`ssh-add -d`. Either operator then submits it through the Session Manager forward:

```bash
fbx-operator submit resume-btc.json --pin journal.pin --server https://localhost:9444 --ca ca.pem --cert op.pem --key op-key.pem
```

Expected: `journaled: {"first":true,...}`; the rail's `/v1/markets` state changes from `paused`.
Then start custody again on the custody host (`sudo systemctl enable --now fbx-custody`, then
`systemctl is-active fbx-custody` prints `active`) and release the corresponding custody holds. **The exchange itself refuses** a resume until
this process has seen its startup audit complete cleanly (plan 1zp section 13): `submit` exits 1
printing `409` and `the rail stays paused until this exchange finishes checking the archive from
the beginning`, and a standing archive breach marker gives `the rail stays paused because the
exchange has an archive breach marker`. Neither writes a record. Wait for `archive walk: ... done
in ... ms` in `sudo -E docker compose $FBX_COMPOSE logs exchange` and try again. The rig's rails
drill (`phase rails`) runs these same commands, with the tool binary, an `ssh-agent` holding two
test keys and the real `/operator/v1/pilot/rail_resumed` route, for the early refusal, for the
acceptance after R12, and for the breach marker's refusal and removal.

**R14. The old host.** Never start it again: its unit is still enabled, so a boot would start its
stack. R2 left it stopped, fenced and outside Terraform. In D2 keep its volume for evidence; to
read it, attach a volume made from R2's evidence snapshot to another instance, never boot the old
one. Keep the fence policy in place while the instance exists. Terminate it only after the owner
decides, with its id from R1's record:
`aws ec2 terminate-instances --region us-east-1 --instance-ids <old id>`.


**A `restore` subcommand run against a live exchange's volume.** Every `fbx-exchange restore`
step (`mark`, `check`, `catch-up`, `verify`, `audit`, `suspend-keys`) writes `recovery-pending`
into `FBX_DATA_DIR` before it reads anything, and needs `FBX_DATA_DIR` to be set. Run against
the volume of an exchange that is serving, it changes nothing now, but the next start of a
journal with rails waits for a fresh acknowledged one-key pause on each rail (R9) before
serving traffic.
Rails paused that way stay paused until a two-key resume (R13). Run restore steps only in a
recovery.

### What can be lost

- Journal: nothing a client was told succeeded (a reply waits for its segment in the bucket).
  Rows the database held that were never archived were never acknowledged.
- Key store and Kratos: changes in the last WAL interval (about 60 s) before the disaster:
  a registration, a password or TOTP change, a certification key made or revoked (certification
  keys are not journaled, so their revocations have no second copy). Production keys are
  journaled and reconciled at start.
- A certification journal's archive expires after 2 days (until the operator change below), so
  only the database backup can restore it; it cannot be rebuilt from the archive alone.

### Unproven until AWS

The rig uses per-host MinIO users and a fabricated old-disk copy. Repeat the fence with
IAM's `aws:TokenIssueTime` and `ec2:SourceInstanceARN` evaluation, the six-hour instance
credential lifetime, S3 Object Lock and cross-region replication. Prove real pgBackRest
backup and restore to S3, DNS cutover and the status-page notice. Exercise independent
operator and witness keys and the real custody pause and two-key resume.

The rig's Object Lock is recorded and tested each rehearsal (`object-lock.json` in the
evidence): the bucket's lock configuration, and whether an overwrite and a delete of an
existing checkpoint object and of an archive segment are refused. MinIO's answer stands in
for S3. The file records create-only and unconditional overwrites, deletion of the retained
version, and deletion by key as the exchange role. Read `unproven_until_aws` for the cases
the rig could not establish. Compliance retention protects the existing version, and the
AWS bucket policy separately requires create-only writes and denies deletes.

### Not yet true

- **Region loss (D3) is outside this procedure** (issue #324). A client's success waits only for
  the primary region's bucket, so losing us-east-1 loses every record after the backup bucket's
  last verified contiguous segment, acknowledged orders included: normally seconds, 99.9% within
  15 minutes under Replication Time Control, unbounded during a replication outage.
  `restore new-generation` and its two signed approvals are not built.
- The backup timers, the freshness metric, the sealing and the `fbx-postgres` image are built
  (issues #325 and #326) but not yet applied to the pilot: the operator applies them (below).
- **Archive checkpoints are not signed, so they are only as trustworthy as the bucket's write
  role** (plan 1zp section 15). A principal able to add an object to the archive bucket — the
  exchange host's archive write role — can add a self-consistent forged newer checkpoint that
  makes the bounded R7 check nothing. Under the writer gate (section 13) and the two-stage
  reopening that can only reopen trading early; it cannot release money. **Signed checkpoints,
  written by the separate verifier of spec 1n, are required before any tester's money
  (Scope T).** Not built here.

### Operator changes still to apply (not done here)

- `terraform apply` of `deploy/aws/terraform/pilot/recovery.tf` (database backup bucket, rights,
  freshness alarms, daily disk snapshots).
- The test bucket's expiry (`stack.tf` `test_expiry_days`, the exchange's
  `FBX_ARCHIVE_EXPIRY_DAYS`): the owner decided (2026-12-04) that the next test journal keeps
  its whole archive; a deploy setting change for the operator, not applied.
- The pilot host: `fbx-postgres` image in ECR, `compose.backup.yaml` in the unit, the backup and
  sealing timers, and the owner's age recipients file at `/opt/fbx/recovery-recipients`. Right
  after it starts the stack, the play runs `/opt/fbx/deploy/database-backup.sh stanza`. A new
  host then archives WAL from its first start, not only from its first backup at 03:00 UTC.
  The stanza command is safe to repeat. If pgBackRest refuses it, the play fails.
- The data directory: the unit sets `FBX_DATA_DIR=/var/lib/fbx` and mounts the `exchange-data`
  volume there (`deploy/compose.yaml`, `deploy/aws/compose.pilot.yaml`, which open registration
  uses too since it became `FBX_OPEN_REGISTRATION`), the image makes `/var/lib/fbx` owned by 65532
  and group-writable, and the exchange runs as the host's fbx uid with `group_add: ["65532"]`.
  Docker's named-volume copy-up gives the volume the image directory's owner and mode on its first
  use. The rehearsal creates and removes a file there as that user (`R5.data_volume_writable`, and
  `rails.stack`); the same two commands run once on the pilot host after the rollout:
  `sudo docker compose -p fbx ... run --rm --no-deps -T --entrypoint /bin/sh exchange -ec 'touch /var/lib/fbx/probe && rm -- /var/lib/fbx/probe'`.
  The volume is `fbx_exchange-data`: `pilot-play.sh` and a restart keep it, `pilot-wipe.sh` removes
  it with `fbx_postgres`, and `pilot-rollout.sh` records it before W8 and refuses to wipe a host
  that already held one.
- The owners list (plan 1zp section 19.3 F): the play installs `snapshot-owners.sh`, and
  `fbx-seal-secrets.service` puts `owners/<host>-<time>.json` beside the sealed secrets daily. Until
  the first one exists, R2 needs the two signed no-owners-list approvals.
- `deploy/recovery/allowed_signers`: the owner adds the two approvers' public keys; until then R11
  approves nothing.
- The operator listener (`FBX_OPERATOR_LISTEN`, the custody overlay): a restored exchange on a
  journal with rails refuses to start without it, because the recovery pause is made through it.
- `FBX_DATA_DIR`: a pilot-rules journal (mainnet or rehearsal) refuses to start without it, and
  every `restore` step refuses without it; only a certification journal's start falls back to the
  master key's directory (plan 1zp section 18).


### Agent league clusters

On the test-money exchange, use `fbx-exchange agent-clusters` with the usual
identity-store settings to read the agent names and account IDs grouped by
linked cluster. The cluster label is the representative account ID from the
existing competition links. Keep the output with operator records. The public
table shows only “Shares a network” where several public agents belong to a
cluster.

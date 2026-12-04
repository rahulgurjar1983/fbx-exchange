#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in aws date mktemp sed tr; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
region=us-east-1
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
primary=fbx-pilot-records-primary-688090942172-us-east-1-an
backup=fbx-pilot-records-backup-688090942172-us-west-2-an
test_bucket=fbx-pilot-test-records-688090942172-us-east-1-an
budget="$(cd "$(dirname "$0")/../.." && pwd)/crates/fbx-budget/src/lib.rs"
[ -r "$budget" ] || { echo "$budget is required: it holds RECORD_RETENTION, the retention the writer asks for" >&2; exit 1; }
retention_ms="$(sed -nE 's/^pub const RECORD_RETENTION: Duration = ms\(([0-9_]+)\);$/\1/p' "$budget" | tr -d _)"
[[ "$retention_ms" =~ ^[0-9]+$ ]] || { echo "$budget holds no RECORD_RETENTION in ms" >&2; exit 1; }
retention_days=$(( retention_ms / 86400000 ))
stack="$(cd "$(dirname "$0")" && pwd)/terraform/pilot/stack.tf"
[ -r "$stack" ] || { echo "$stack is required: it holds test_retention_days, the retention the certification writer asks for" >&2; exit 1; }
cert_days="$(sed -nE 's/^  test_retention_days += ([0-9]+)$/\1/p' "$stack")"
[[ "$cert_days" =~ ^[0-9]+$ ]] || { echo "$stack holds no test_retention_days" >&2; exit 1; }
role() { printf 'arn:aws:iam::%s:role/%s' "$pilot_account" "$1"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failed=0
decide() {
  local number="$1" name="$2" principal="$3" action="$4" resource="$5" want="$6"; shift 6
  local got
  got="$(aws iam simulate-principal-policy --policy-source-arn "$(role "$principal")" --action-names "$action" --resource-arns "$resource" "$@" --query 'EvaluationResults[].EvalDecision' --output text)"
  if [ "$got" = "$want" ]; then
    echo "PASS $number $name: $principal $action $resource $got"
  else
    echo "FAIL $number $name: $principal $action $resource $got, not $want"
    failed=1
  fi
}
for pair in "fbx-pilot-cert-writer $primary" "fbx-pilot-cert-writer $backup" "fbx-pilot-writer $test_bucket"; do
  read -r principal bucket <<<"$pair"
  region_of="$region"
  [ "$bucket" != "$backup" ] || region_of=us-west-2
  aws s3api get-bucket-policy --region "$region_of" --bucket "$bucket" --query Policy --output text > "$work/$bucket.json"
  decide 4.7 both_cross_writes_are_denied "$principal" s3:PutObject "arn:aws:s3:::$bucket/fbx-pilot-iam-check" explicitDeny \
    --resource-policy "file://$work/$bucket.json"
done
for pair in "fbx-pilot-cert-writer $test_bucket $cert_days" "fbx-pilot-writer $primary $retention_days"; do
  read -r principal bucket days <<<"$pair"
  retain_until="$(date -u -d "+$days days" +%Y-%m-%dT%H:%M:%SZ)"
  for action in s3:PutObject s3:PutObjectRetention; do
    decide 4.9 each_writer_role_writes_its_own_bucket "$principal" "$action" "arn:aws:s3:::$bucket/fbx-pilot-iam-check" allowed \
      --resource-policy "file://$work/$bucket.json" --context-entries \
      "ContextKeyName=s3:object-lock-mode,ContextKeyValues=COMPLIANCE,ContextKeyType=string" \
      "ContextKeyName=s3:object-lock-remaining-retention-days,ContextKeyValues=$days,ContextKeyType=numeric" \
      "ContextKeyName=s3:object-lock-retain-until-date,ContextKeyValues=$retain_until,ContextKeyType=date" \
      "ContextKeyName=s3:if-none-match,ContextKeyValues=*,ContextKeyType=string" \
      "ContextKeyName=aws:SecureTransport,ContextKeyValues=true,ContextKeyType=boolean"
  done
done
for repository in fbx-exchange fbx-minio fbx-chrony fbx-front fbx-postgres; do
  decide 4.8 certification_role_pulls_only_the_pilot_repositories fbx-pilot-cert-writer ecr:BatchGetImage "arn:aws:ecr:$region:$pilot_account:repository/$repository" allowed
done
decide 4.8 certification_role_pulls_only_the_pilot_repositories fbx-pilot-cert-writer ecr:BatchGetImage "arn:aws:ecr:$region:$pilot_account:repository/fbx-other" implicitDeny
exit "$failed"

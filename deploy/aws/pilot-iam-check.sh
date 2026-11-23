#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in aws mktemp; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
region=us-east-1
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
primary=fbx-pilot-records-primary-688090942172-us-east-1-an
backup=fbx-pilot-records-backup-688090942172-us-west-2-an
test_bucket=fbx-pilot-test-records-688090942172-us-east-1-an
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
for repository in fbx-exchange fbx-minio fbx-chrony fbx-front; do
  decide 4.8 certification_role_pulls_only_the_pilot_repositories fbx-pilot-cert-writer ecr:BatchGetImage "arn:aws:ecr:$region:$pilot_account:repository/$repository" allowed
done
decide 4.8 certification_role_pulls_only_the_pilot_repositories fbx-pilot-cert-writer ecr:BatchGetImage "arn:aws:ecr:$region:$pilot_account:repository/fbx-other" implicitDeny
exit "$failed"

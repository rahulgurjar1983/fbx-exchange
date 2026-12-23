#!/usr/bin/env bash
set -euo pipefail
bash "$(cd "$(dirname "$0")" && pwd)/production-endpoints.sh"
command -v aws >/dev/null || { echo "aws is required" >&2; exit 1; }
pilot_account=688090942172
management_account=361248982964
config="${FBX_PRODUCTION_CONFIG:-$HOME/.config/fbx}"
region=us-east-1
[ -s "$config/production-account-id" ] || { echo "write $config/production-account-id, the production account's twelve-digit ID, first" >&2; exit 1; }
production_account="$(cat "$config/production-account-id")"
[[ "$production_account" =~ ^[0-9]{12}$ ]] || { echo "$config/production-account-id holds no twelve-digit account ID" >&2; exit 1; }
case "$production_account" in "$pilot_account" | "$management_account") echo "$config/production-account-id names the pilot or management account; production has its own" >&2; exit 1 ;; esac
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$production_account" ] || { echo "these AWS credentials are account $account, not the production account $production_account; use AWS_PROFILE=fbx-production" >&2; exit 1; }
bucket="fbx-production-tfstate-$production_account"
owner=(--expected-bucket-owner "$production_account")
if ! aws s3api head-bucket --region "$region" --bucket "$bucket" "${owner[@]}" >/dev/null 2>&1; then
  aws s3api create-bucket --region "$region" --bucket "$bucket" >/dev/null
fi
aws s3api put-public-access-block --region "$region" --bucket "$bucket" "${owner[@]}" --public-access-block-configuration \
  BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true
aws s3api put-bucket-versioning --region "$region" --bucket "$bucket" "${owner[@]}" --versioning-configuration Status=Enabled
aws s3api put-bucket-encryption --region "$region" --bucket "$bucket" "${owner[@]}" --server-side-encryption-configuration \
  '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"AES256"},"BucketKeyEnabled":true}]}'
aws s3api put-bucket-tagging --region "$region" --bucket "$bucket" "${owner[@]}" --tagging 'TagSet=[{Key=fbx-env,Value=production}]'
arn="arn:aws:s3:::$bucket"
policy="{\"Version\":\"2012-10-17\",\"Statement\":[{\"Sid\":\"DenyInsecureTransport\",\"Effect\":\"Deny\",\"Principal\":\"*\",\"Action\":\"s3:*\",\"Resource\":[\"$arn\",\"$arn/*\"],\"Condition\":{\"Bool\":{\"aws:SecureTransport\":\"false\"}}},{\"Sid\":\"DenyOtherAccounts\",\"Effect\":\"Deny\",\"Principal\":\"*\",\"Action\":\"s3:*\",\"Resource\":[\"$arn\",\"$arn/*\"],\"Condition\":{\"StringNotEquals\":{\"aws:PrincipalAccount\":\"$production_account\"},\"Null\":{\"aws:PrincipalAccount\":\"false\"}}}]}"
aws s3api put-bucket-policy --region "$region" --bucket "$bucket" "${owner[@]}" --policy "$policy"
table=fbx-production-tflock
if ! aws dynamodb describe-table --region "$region" --table-name "$table" >/dev/null 2>&1; then
  aws dynamodb create-table --region "$region" --table-name "$table" --billing-mode PAY_PER_REQUEST \
    --attribute-definitions AttributeName=LockID,AttributeType=S --key-schema AttributeName=LockID,KeyType=HASH \
    --tags Key=fbx-env,Value=production --deletion-protection-enabled >/dev/null
  aws dynamodb wait table-exists --region "$region" --table-name "$table"
fi
aws dynamodb update-continuous-backups --region "$region" --table-name "$table" --point-in-time-recovery-specification PointInTimeRecoveryEnabled=true >/dev/null
echo "$bucket"

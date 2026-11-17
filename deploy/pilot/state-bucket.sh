#!/usr/bin/env bash
set -euo pipefail
command -v aws >/dev/null || { echo "aws is required" >&2; exit 1; }
pilot_account=688090942172
region=us-east-1
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
bucket="fbx-pilot-tfstate-$pilot_account"
if ! aws s3api head-bucket --region "$region" --bucket "$bucket" >/dev/null 2>&1; then
  aws s3api create-bucket --region "$region" --bucket "$bucket" >/dev/null
fi
aws s3api put-public-access-block --region "$region" --bucket "$bucket" --public-access-block-configuration \
  BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true
aws s3api put-bucket-versioning --region "$region" --bucket "$bucket" --versioning-configuration Status=Enabled
aws s3api put-bucket-encryption --region "$region" --bucket "$bucket" --server-side-encryption-configuration \
  '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"AES256"},"BucketKeyEnabled":true}]}'
aws s3api put-bucket-tagging --region "$region" --bucket "$bucket" --tagging 'TagSet=[{Key=fbx-env,Value=pilot}]'
table=fbx-pilot-tflock
if ! aws dynamodb describe-table --region "$region" --table-name "$table" >/dev/null 2>&1; then
  aws dynamodb create-table --region "$region" --table-name "$table" --billing-mode PAY_PER_REQUEST \
    --attribute-definitions AttributeName=LockID,AttributeType=S --key-schema AttributeName=LockID,KeyType=HASH \
    --tags Key=fbx-env,Value=pilot >/dev/null
  aws dynamodb wait table-exists --region "$region" --table-name "$table"
fi
echo "$bucket"

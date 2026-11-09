#!/usr/bin/env bash
set -euo pipefail
for tool in aws; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
region=ap-southeast-2
account="$(aws sts get-caller-identity --query Account --output text)"
bucket="fbx-exchange-tfstate-$account"
if ! aws s3api head-bucket --region "$region" --bucket "$bucket" >/dev/null 2>&1; then
  aws s3api create-bucket --bucket "$bucket" --region "$region" \
    --create-bucket-configuration "LocationConstraint=$region" >/dev/null
fi
aws s3api put-public-access-block --region "$region" --bucket "$bucket" --public-access-block-configuration \
  BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true
aws s3api put-bucket-versioning --region "$region" --bucket "$bucket" --versioning-configuration Status=Enabled
aws s3api put-bucket-encryption --region "$region" --bucket "$bucket" --server-side-encryption-configuration \
  '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"AES256"},"BucketKeyEnabled":true}]}'
table=fbx-exchange-tflock
if ! aws dynamodb describe-table --region "$region" --table-name "$table" >/dev/null 2>&1; then
  aws dynamodb create-table --region "$region" --table-name "$table" --billing-mode PAY_PER_REQUEST \
    --attribute-definitions AttributeName=LockID,AttributeType=S --key-schema AttributeName=LockID,KeyType=HASH >/dev/null
  aws dynamodb wait table-exists --region "$region" --table-name "$table"
fi
config="${FBX_TRY_CONFIG:-$HOME/.config/fbx}"
umask 077
printf '%s\n' "$bucket" > "$config/try-host-state-bucket"
echo "$bucket"

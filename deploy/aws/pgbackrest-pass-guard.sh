#!/usr/bin/env bash
set -euo pipefail
usage="usage: pgbackrest-pass-guard.sh <pgbackrest env file> <bucket> <region> <prefix>"
file="${1:?$usage}"
bucket="${2:?$usage}"
region="${3:?$usage}"
prefix="${4:?$usage}"
if [ -e "$file" ]; then exit 0; fi
count="$(docker run --rm "public.ecr.aws/aws-cli/aws-cli:2.22.0" s3api list-objects-v2 --region "$region" --bucket "$bucket" --prefix "$prefix" --max-keys 1 --query KeyCount --output text)" || {
  echo "$bucket could not be listed, so the play cannot tell whether its backup repository already exists; $file is missing and no new cipher pass is made" >&2
  exit 1
}
case "$count" in
  0) exit 0 ;;
  '' | *[!0-9]*) echo "the backup bucket $bucket answered '$count', not a count of its objects; $file is missing and no new cipher pass is made" >&2; exit 1 ;;
esac
echo "$bucket already holds the backup repository under $prefix, but $file is missing; restore the original database backup cipher pass (docs/pilot-runbook.md), do not make a new one" >&2
exit 1

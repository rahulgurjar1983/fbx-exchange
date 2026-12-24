#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/recovery/unseal-secrets.sh <bucket> <key under secrets/ | newest> <age identity file> <new secrets dir>"
bucket="${1:?$usage}"
which="${2:?$usage}"
identity="${3:?$usage}"
dir="${4:?$usage}"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
if [ -e "$dir" ] && [ -n "$(ls -A "$dir")" ]; then echo "$dir is not empty; refusing to overwrite it" >&2; exit 1; fi
tools="${FBX_POSTGRES_IMAGE:-fbx-postgres:${FBX_TAG:-local}}"
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0@sha256:de60944022e023e69cc50e3cfc91766d0788c27586b01fb77806bc435b484a35}"
endpoint=()
[ -z "${FBX_S3_ENDPOINT:-}" ] || endpoint=(--endpoint-url "$FBX_S3_ENDPOINT")
aws() { docker run --rm --network host -v "$work:/w" -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY -e AWS_REGION -e AWS_CA_BUNDLE \
  ${FBX_S3_CA:+-v "$FBX_S3_CA:$FBX_S3_CA:ro"} "$cli" "${endpoint[@]}" "$@"; }
work="$(mktemp -d)"
chmod 755 "$work"
trap 'rm -rf "$work"' EXIT
if [ "$which" = newest ]; then
  which="$(aws s3api list-objects-v2 --bucket "$bucket" --prefix secrets/ --query "sort_by(Contents || \`[]\`, &LastModified)[-1].Key" --output json)"
  which="${which//\"/}"
  case "$which" in secrets/*.tar.age) ;; *) echo "no sealed secrets in s3://$bucket/secrets/" >&2; exit 1 ;; esac
fi
aws s3 cp --only-show-errors "s3://$bucket/$which" /w/sealed
umask 077
mkdir -p "$dir"
docker run --rm --network none -u "$(id -u):$(id -g)" -v "$work/sealed:/in:ro" -v "$(cd "$(dirname "$identity")" && pwd -P)/$(basename "$identity"):/k:ro" \
  -v "$(cd "$dir" && pwd -P):/out" --entrypoint sh "$tools" -c 'age -d -i /k /in | tar -C /out -xf -'
[ -f "$dir/master_key" ] || { echo "the sealed file held no master_key" >&2; exit 1; }
chmod 700 "$dir"
echo "unsealed $which into $dir: $(find "$dir" -mindepth 1 -maxdepth 1 | wc -l) files"

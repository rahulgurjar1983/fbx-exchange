#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/recovery/seal-secrets.sh <secrets dir> <age recipients file> <bucket>"
dir="${1:?$usage}"
recipients="${2:?$usage}"
bucket="${3:?$usage}"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
[ -d "$dir" ] && [ -f "$dir/master_key" ] || { echo "$dir holds no master_key: not a secrets directory" >&2; exit 1; }
grep -q '^age1' "$recipients" || { echo "$recipients holds no age recipient" >&2; exit 1; }
tools="${FBX_POSTGRES_IMAGE:-fbx-postgres:${FBX_TAG:-local}}"
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0@sha256:de60944022e023e69cc50e3cfc91766d0788c27586b01fb77806bc435b484a35}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
name="secrets/$(hostname -s)-$(date -u +%Y%m%dT%H%M%SZ).tar.age"
docker run --rm --network none -u 0 -v "$(cd "$dir" && pwd -P):/s:ro" -v "$(cd "$(dirname "$recipients")" && pwd -P)/$(basename "$recipients"):/r:ro" \
  --entrypoint sh "$tools" -c 'tar -C /s -cf - . | age -R /r' > "$work/sealed"
[ -s "$work/sealed" ] || { echo "age wrote nothing" >&2; exit 1; }
endpoint=()
[ -z "${FBX_S3_ENDPOINT:-}" ] || endpoint=(--endpoint-url "$FBX_S3_ENDPOINT")
docker run --rm --network host -v "$work:/w:ro" -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY -e AWS_REGION -e AWS_CA_BUNDLE \
  ${FBX_S3_CA:+-v "$FBX_S3_CA:$FBX_S3_CA:ro"} "$cli" "${endpoint[@]}" s3 cp --only-show-errors /w/sealed "s3://$bucket/$name"
echo "sealed s3://$bucket/$name $(stat -c %s "$work/sealed") bytes sha256 $(sha256sum "$work/sealed" | cut -d' ' -f1)"

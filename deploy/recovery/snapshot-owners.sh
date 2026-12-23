#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/recovery/snapshot-owners.sh <database backup bucket>"
bucket="${1:?$usage}"
for tool in docker python3 hostname date; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
here="$(cd "$(dirname "$0")" && pwd -P)"
container="${FBX_POSTGRES_CONTAINER:-fbx-postgres-1}"
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0@sha256:de60944022e023e69cc50e3cfc91766d0788c27586b01fb77806bc435b484a35}"
work="$(mktemp -d)"
chmod 755 "$work"
trap 'rm -rf "$work"' EXIT
host="$(hostname -s)"
docker exec -u postgres "$container" psql -X -At -v ON_ERROR_STOP=1 -d journal -c "SELECT coalesce(max(seq), 0) FROM journal" </dev/null > "$work/head" \
  || { echo "FAIL: the journal head could not be read from $container; no owners list was written" >&2; exit 1; }
docker exec -u postgres "$container" psql -X -At -v ON_ERROR_STOP=1 -d journal -c "SELECT encode(hash, 'hex') FROM journal WHERE seq = 1" </dev/null > "$work/journal" \
  || { echo "FAIL: the journal's launch could not be read from $container; no owners list was written" >&2; exit 1; }
docker exec -u postgres "$container" psql -X -At -F ' ' -v ON_ERROR_STOP=1 -d identity \
  -c "SELECT encode(account, 'hex'), identity, state FROM account ORDER BY 1, 2" </dev/null > "$work/rows" \
  || { echo "FAIL: the identity database could not be read from $container; no owners list was written" >&2; exit 1; }
python3 -I "$here/owners.py" make "$host" "$work/head" "$work/journal" "$work/rows" > "$work/owners.json"
key="owners/$host-$(date -u +%Y%m%dT%H%M%SZ).json"
endpoint=()
[ -z "${FBX_S3_ENDPOINT:-}" ] || endpoint=(--endpoint-url "$FBX_S3_ENDPOINT")
docker run --rm --network host -v "$work:/w:ro" -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY -e AWS_SESSION_TOKEN -e AWS_REGION -e AWS_CA_BUNDLE \
  ${FBX_S3_CA:+-v "$FBX_S3_CA:$FBX_S3_CA:ro"} "$cli" "${endpoint[@]}" s3api put-object --bucket "$bucket" --key "$key" \
  --body /w/owners.json --checksum-algorithm SHA256 >/dev/null
python3 -I -c 'import json, sys; d = json.load(open(sys.argv[1])); print("owners s3://%s/%s %d owners at journal head %d sha256 %s" % (sys.argv[2], sys.argv[3], len(d["owners"]), d["journal_head"], d["owners_sha256"]))' \
  "$work/owners.json" "$bucket" "$key"

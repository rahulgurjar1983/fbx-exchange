#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in docker python3 cargo openssl; do
  command -v "$tool" >/dev/null || { echo "FAIL: $tool is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd)"
[ -n "${FBX_CUSTODY_IMAGE:-}" ] || { echo "FAIL: FBX_CUSTODY_IMAGE is required: the fbx-custody service image (docker build -t fbx-custody:<commit> <an fbx-custody checkout at that commit>); this check never runs without it" >&2; exit 1; }
docker image inspect "$FBX_CUSTODY_IMAGE" >/dev/null || { echo "FAIL: FBX_CUSTODY_IMAGE names $FBX_CUSTODY_IMAGE, which this Docker does not hold" >&2; exit 1; }
for name in FBX_TEST_DATABASE_URL FBX_TEST_S3_ENDPOINT FBX_TEST_S3_ACCESS_KEY FBX_TEST_S3_SECRET_KEY; do
  [ -n "${!name:-}" ] || { echo "FAIL: $name is required: run \`env=\$(check/test_env.sh) && eval \"\$env\"\` first" >&2; exit 1; }
done
python3 -I "$root/check/pilot_cert_service.py"

#!/usr/bin/env bash
set -euo pipefail
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
. "$here/lib.sh"
staging_args "$@"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
leaf_keys
export FBX_CUSTODY_IMAGE="${FBX_CUSTODY_IMAGE:-fbx-custody:none}" FBX_STAGING_JOURNAL="" FBX_STAGING_WALLET=""
compose down -v --remove-orphans --timeout 10 || fail "docker compose down did not take $project down"
left="$(docker volume ls -q --filter "label=com.docker.compose.project=$project")"
[ -z "$left" ] || fail "the project's volumes are still there: $(tr '\n' ' ' <<<"$left")"
rm -rf "$state"
[ ! -e "$state" ] || fail "$state is still there"
if docker volume inspect "$FBX_STAGING_CHAIN_VOLUME" >/dev/null 2>&1; then
  chain_state="kept"
else
  chain_state="not made yet"
fi
echo "PASS: $project wiped: journal, identities, mail and $state removed; chain volume $FBX_STAGING_CHAIN_VOLUME $chain_state"

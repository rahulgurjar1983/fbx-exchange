#!/usr/bin/env bash
set -euo pipefail
command -v gh >/dev/null || { echo "gh is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
[ "$#" = 0 ] || { [ "$#" = 1 ] && [ "$1" = front ]; } || { echo "usage: deploy/aws/pilot-running-release.sh [front]" >&2; exit 2; }
scope="${1:-stack}"
repo="${GITHUB_REPOSITORY:-rahulgurjar1983/fbx-exchange}"
page=1
while :; do
  listed="$(gh api "repos/$repo/deployments?environment=pilot&per_page=100&page=$page")" || { echo "gh could not list the pilot deployments of $repo" >&2; exit 1; }
  rows="$(python3 -I -c 'import json, sys
for d in json.load(sys.stdin):
    print(d["id"], d["sha"])' <<<"$listed")" || { echo "the pilot deployments answer is not a list of deployments" >&2; exit 1; }
  [ -n "$rows" ] || exit 0
  while read -r id sha <&3; do
    statuses="$(gh api "repos/$repo/deployments/$id/statuses?per_page=100")" || { echo "gh could not list the statuses of deployment $id" >&2; exit 1; }
    found="$(python3 -I -c 'import json, sys
kinds = ("stack", "page") if sys.argv[1] == "front" else ("stack",)
print("yes" if any(x["state"] == "success" and (x.get("description") or "").split(" ")[0] in kinds for x in json.load(sys.stdin)) else "no")' "$scope" <<<"$statuses")" || { echo "the statuses of deployment $id are not a list" >&2; exit 1; }
    if [ "$found" = yes ]; then
      [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || { echo "deployment $id names '$sha', not a full commit" >&2; exit 1; }
      printf '%s\n' "$sha"
      exit 0
    fi
  done 3<<<"$rows"
  page=$((page + 1))
done

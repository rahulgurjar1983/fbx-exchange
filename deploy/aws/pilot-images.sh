#!/usr/bin/env bash
set -euo pipefail
commit="${1:-}"
[ "$#" = 1 ] && [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || { echo "usage: deploy/aws/pilot-images.sh <commit>" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
bash "$here/github-aws-login.sh" fbx-pilot-images
export AWS_PROFILE=fbx-pilot
export FBX_BUILD_CACHE="type=s3,region=us-east-1,bucket=fbx-pilot-release-688090942172-us-east-1-an,prefix=cache/"
if [ -z "${FBX_PILOT_RELEASE:-}" ]; then
  running="$(bash "$here/pilot-running-release.sh")"
  [ -z "$running" ] || export FBX_PILOT_RELEASE="$running"
  if [ -z "${FBX_PILOT_FRONT_RELEASE:-}" ]; then
    front="$(bash "$here/pilot-running-release.sh" front)"
    [ -z "$front" ] || export FBX_PILOT_FRONT_RELEASE="$front"
  fi
fi
bash "$here/push-images.sh" "$commit" pilot
echo "PASS pilot-images: the registry holds the five images of $commit; a release only pulls them"

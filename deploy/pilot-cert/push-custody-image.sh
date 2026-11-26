#!/usr/bin/env bash
set -euo pipefail
for tool in git docker aws mktemp; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/pilot-cert/push-custody-image.sh <fbx-custody checkout> <commit>"
[ "$#" = 2 ] || { echo "$usage" >&2; exit 1; }
pilot_account=688090942172
region=us-east-1
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
[ -d "$1" ] || { echo "$1 is not a folder; $usage" >&2; exit 1; }
checkout="$(cd "$1" && pwd)"
[ "$(git -C "$checkout" rev-parse --show-toplevel 2>/dev/null)" = "$checkout" ] || { echo "$checkout is not a git checkout of fbx-custody; $usage" >&2; exit 1; }
commit="$(git -C "$checkout" rev-parse --verify --quiet "$2^{commit}")" || { echo "$2 is not a commit in $checkout" >&2; exit 1; }
registry="$pilot_account.dkr.ecr.$region.amazonaws.com"
image="fbx-custody:$commit"
target="$registry/fbx-custody:$commit"
work="$(mktemp -d)"
cleanup() {
  git -C "$checkout" worktree remove --force "$work/src" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
git -C "$checkout" worktree add --detach "$work/src" "$commit" >/dev/null
[ -f "$work/src/Dockerfile" ] || { echo "$commit has no Dockerfile; it is not an fbx-custody commit with the image (3a-3)" >&2; exit 1; }
export DOCKER_CONFIG="$work/docker"
mkdir -p "$DOCKER_CONFIG"
aws ecr get-login-password --region "$region" | docker login --username AWS --password-stdin "$registry" >/dev/null
docker build -q -t "$image" "$work/src" >/dev/null
if aws ecr describe-images --region "$region" --repository-name fbx-custody --image-ids "imageTag=$commit" >/dev/null 2>&1; then
  echo "$image is already in ECR; tags are immutable"
else
  docker tag "$image" "$target"
  docker push -q "$target" >/dev/null
fi
digest="$(aws ecr describe-images --region "$region" --repository-name fbx-custody --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "describe-images gave '$digest' for $target, not sha256 and 64 hex digits" >&2; exit 1; }
echo "fbx-custody $registry/fbx-custody@$digest"

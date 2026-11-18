#!/usr/bin/env bash
set -euo pipefail
for tool in git docker aws mktemp; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
docker compose version >/dev/null || { echo "docker compose is required" >&2; exit 1; }
usage="usage: deploy/aws/push-images.sh <commit> [pilot]"
commit="${1:?$usage}"
[ "$#" -le 2 ] || { echo "$usage" >&2; exit 1; }
account="$(aws sts get-caller-identity --query Account --output text)"
case "${2:-try}" in
  try) region=ap-southeast-2 ;;
  pilot)
    pilot_account=688090942172
    [ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
    region=us-east-1
    ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
root="$(cd "$(dirname "$0")/../.." && pwd)"
commit="$(git -C "$root" rev-parse --verify "$commit^{commit}")"
registry="$account.dkr.ecr.$region.amazonaws.com"
work="$(mktemp -d)"
cleanup() {
  git -C "$root" worktree remove --force "$work/src" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
git -C "$root" worktree add --detach "$work/src" "$commit" >/dev/null
export DOCKER_CONFIG="$work/docker"
mkdir -p "$DOCKER_CONFIG"
aws ecr get-login-password --region "$region" | docker login --username AWS --password-stdin "$registry" >/dev/null
FBX_TAG="$commit" FBX_ENVIRONMENT=certification FBX_UID=65532 FBX_GID=65532 \
  docker compose -p "fbx-push-${commit:0:12}" -f "$work/src/deploy/compose.yaml" build minio chrony install front
for service in exchange minio chrony front; do
  image="fbx-$service:$commit"
  target="$registry/fbx-$service:$commit"
  if aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" >/dev/null 2>&1; then
    echo "fbx-$service:$commit is already in ECR; tags are immutable"
  else
    docker tag "$image" "$target"
    docker push -q "$target" >/dev/null
  fi
  digest="$(aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  echo "fbx-$service $registry/fbx-$service@$digest"
done

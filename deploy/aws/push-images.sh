#!/usr/bin/env bash
set -euo pipefail
for tool in git docker aws mktemp; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
docker compose version >/dev/null || { echo "docker compose is required" >&2; exit 1; }
usage="usage: deploy/aws/push-images.sh <commit> [try|pilot [front]]"
commit="${1:?$usage}"
[ "$#" -le 3 ] || { echo "$usage" >&2; exit 1; }
services=(exchange minio chrony front postgres)
built=(minio chrony install front postgres)
case "${3:-}" in
  "") ;;
  front) services=(front); built=(front) ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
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
origin="$(git -C "$root" remote get-url origin 2>/dev/null)" || origin=""
[[ "$origin" =~ ^(https://github\.com/|git@github\.com:|ssh://git@github\.com/)rahulgurjar1983/fbx-exchange(\.git)?$ ]] || { echo "$root's origin is '$origin', not fbx-exchange (github.com/rahulgurjar1983/fbx-exchange)" >&2; exit 1; }
dirty="$(git -C "$root" status --porcelain --untracked-files=normal)"
[ -z "$dirty" ] || { echo "$root is not clean; commit or remove: $(head -n 3 <<<"$dirty" | tr '\n' ' ')" >&2; exit 1; }
git -C "$root" merge-base --is-ancestor "$commit" refs/remotes/origin/main 2>/dev/null || { echo "$commit is not on $root's origin/main; fetch first, and push only what main holds" >&2; exit 1; }
registry="$account.dkr.ecr.$region.amazonaws.com"
work="$(mktemp -d)"
cleanup() {
  git -C "$root" worktree remove --force "$work/src" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
umask 022
git -C "$root" worktree add --detach "$work/src" "$commit" >/dev/null
declare -A held
missing=no
for service in "${services[@]}"; do
  if found="$(aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" 2>&1 >/dev/null)"; then
    held[$service]=yes
  elif grep -qF ImageNotFoundException <<<"$found"; then
    held[$service]=no
    missing=yes
  else
    echo "describe-images for $registry/fbx-$service:$commit failed: $found" >&2
    exit 1
  fi
done
export DOCKER_CONFIG="$work/docker"
mkdir -p "$DOCKER_CONFIG"
aws ecr get-login-password --region "$region" | docker login --username AWS --password-stdin "$registry" >/dev/null
labels="$work/labels.yaml"
{
  echo "services:"
  for service in "${built[@]}"; do
    printf '  %s:\n    build:\n      labels:\n        org.opencontainers.image.revision: "%s"\n' "$service" "$commit"
    if [ -n "${FBX_BUILD_CACHE:-}" ]; then
      printf '      cache_from: ["%s,name=%s"]\n      cache_to: ["%s,name=%s,mode=max,ignore-error=true"]\n' "$FBX_BUILD_CACHE" "$service" "$FBX_BUILD_CACHE" "$service"
    fi
  done
} > "$labels"
if [ "$missing" = yes ] && [ -n "${FBX_BUILD_CACHE:-}" ]; then
  printf '[registry."docker.io"]\n  mirrors = ["mirror.gcr.io"]\n' > "$work/buildkitd.toml"
  docker buildx create --driver docker-container --config "$work/buildkitd.toml" --use >/dev/null
fi
[ "$missing" = no ] || FBX_TAG="$commit" FBX_ENVIRONMENT=certification FBX_UID=65532 FBX_GID=65532 \
  FBX_DATABASE_BACKUP_BUCKET=unused FBX_DATABASE_BACKUP_REGION=unused FBX_DATABASE_BACKUP_ENDPOINT=unused \
  docker compose -p "fbx-push-${commit:0:12}" -f "$work/src/deploy/compose.yaml" -f "$work/src/deploy/compose.backup.yaml" -f "$labels" build "${built[@]}"
site="$work/Caddyfile"
case "$region" in
  us-east-1) sed 's/{{ pilot_domain }}/pilot.fbatchex.com/g' "$work/src/deploy/aws/Caddyfile.pilot.j2" > "$site" ;;
  *) cp "$work/src/deploy/aws/Caddyfile.cert" "$site" ;;
esac
! grep -qF '{{' "$site" || { echo "the host's Caddyfile still holds a template field after rendering: $(grep -F '{{' "$site" | head -n 1)" >&2; exit 1; }
chmod 0644 "$site"
runs_as_deployed() {
  local flags=(--rm --network none --cap-drop ALL --security-opt no-new-privileges:true) script
  case "$1" in
    exchange)
      flags+=(--user 64999:64999 --read-only --tmpfs /tmp)
      script='/usr/local/bin/fbx-exchange --help 2>&1 | grep -qF "usage: fbx-exchange [" || { /usr/local/bin/fbx-exchange --help; echo "fbx-exchange --help did not print its usage" >&2; exit 1; }; FBX_CHRONY_HOST=127.0.0.1 FBX_CHRONY_PORT=323 /usr/local/bin/fbx-chronyc -v'
      ;;
    minio) script='minio --version && mc --version && test -x /usr/local/bin/fbx-storage-setup && cat /etc/fbx/journal-policy.json' ;;
    chrony) script='chronyd -p -f /etc/chrony/chrony.conf' ;;
    postgres) script='pgbackrest version && age --version' ;;
    front)
      flags+=(--read-only --tmpfs /data --tmpfs /config -v "$site:/etc/caddy/Caddyfile:ro")
      script='caddy adapt --config /etc/caddy/Caddyfile --adapter caddyfile && ! find /srv/site ! -readable -o -type d ! -executable | grep . >&2'
      ;;
  esac
  docker run "${flags[@]}" --entrypoint sh "$2" -c "$script"
}
declare -A deploy
for service in "${services[@]}"; do
  target="$registry/fbx-$service:$commit"
  if [ "${held[$service]}" = yes ]; then
    digest="$(aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "describe-images gave '$digest' for $target, not sha256 and 64 hex digits" >&2; exit 1; }
    docker pull -q "$registry/fbx-$service@$digest" >/dev/null
    label="$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$registry/fbx-$service@$digest")"
    [ "$label" = "$commit" ] || { echo "$target is already in ECR (tags are immutable) but its image's revision label is '$label', not $commit; it is not this commit's build: refused" >&2; exit 1; }
    deploy[$service]="$registry/fbx-$service@$digest"
  else
    deploy[$service]="fbx-$service:$commit"
  fi
done
for service in "${services[@]}"; do
  if ! why="$(runs_as_deployed "$service" "${deploy[$service]}" 2>&1 >/dev/null)"; then
    why="${why//$'\n'/; }"
    if [ "${deploy[$service]}" = "fbx-$service:$commit" ]; then
      echo "fbx-$service:$commit does not run its own files as the compose files run it: $why; refused, nothing pushed" >&2
    else
      echo "${deploy[$service]}, already in ECR as fbx-$service:$commit and the image W8 would deploy, does not run its own files as the compose files run it: $why; ECR tags are immutable, so this commit's image cannot be replaced: fix the build and push a new commit; refused, nothing pushed" >&2
    fi
    exit 1
  fi
done
for service in "${services[@]}"; do
  if [ "${deploy[$service]}" = "fbx-$service:$commit" ]; then
    docker tag "fbx-$service:$commit" "$registry/fbx-$service:$commit"
    docker push -q "$registry/fbx-$service:$commit" >/dev/null
    digest="$(aws ecr describe-images --region "$region" --repository-name "fbx-$service" --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
  else
    digest="${deploy[$service]#*@}"
    echo "fbx-$service:$commit is already in ECR with the revision label $commit; tags are immutable"
  fi
  echo "fbx-$service $registry/fbx-$service@$digest"
done

#!/usr/bin/env bash
set -euo pipefail
for tool in git docker aws mktemp python3; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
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
net_image=""
if [ -z "${3:-}" ] && [ -f "$work/src/deploy/aws/compose.cert.yaml" ]; then
  net_image="$(python3 -I "$root/deploy/aws/rollout/release.py" "$root" "$commit")"
fi
service_paths() {
  case "$1" in
    exchange) printf '%s\n' Dockerfile Cargo.toml Cargo.lock rust-toolchain.toml crates check/production_binary.sh deploy/fbx-chronyc deploy/snapshot ;;
    minio) printf '%s\n' deploy/minio deploy/snapshot ;;
    chrony) printf '%s\n' deploy/chrony deploy/snapshot ;;
    front) printf '%s\n' deploy/front deploy/snapshot ;;
    postgres) printf '%s\n' deploy/postgres deploy/snapshot ;;
  esac
}
compose_for() {
  if [ "$1" = postgres ]; then printf '%s\n' deploy/compose.backup.yaml; else printf '%s\n' deploy/compose.yaml; fi
}
snapshot_at() {
  local service="$1" rev="$2" file
  file="$(compose_for "$service")"
  case "$service" in
    postgres) git -C "$root" show "$rev:$file" 2>/dev/null | sed -n 's/^ *DEBIAN_SNAPSHOT: *"\{0,1\}\([^" ]*\)"\{0,1\} *$/\1/p' | head -n 1 ;;
    *) git -C "$root" show "$rev:$file" 2>/dev/null | sed -n 's/^x-debian-snapshot:.*"\([^"]*\)".*/\1/p' | head -n 1 ;;
  esac
}
inputs_digest() {
  local service="$1" rev="$2" path
  {
    service_paths "$service" | while IFS= read -r path; do
      git -C "$root" ls-tree -r "$rev" -- "$path" 2>/dev/null || true
    done
    printf 'DEBIAN_SNAPSHOT=%s\n' "$(snapshot_at "$service" "$rev")"
  } | sha256sum | cut -d ' ' -f1
}
input_revision() {
  local service="$1" rev="$2" path marker best last
  local paths=()
  while IFS= read -r path; do paths+=("$path"); done < <(service_paths "$service")
  best="$(git -C "$root" log -1 --format=%H "$rev" -- "${paths[@]}" 2>/dev/null || true)"
  if [ "$service" = postgres ]; then marker='DEBIAN_SNAPSHOT'; else marker='x-debian-snapshot'; fi
  last="$(git -C "$root" log -1 --format=%H "$rev" -G"$marker" -- "$(compose_for "$service")" 2>/dev/null || true)"
  if [ -z "$best" ]; then best="$last"; fi
  if [ -n "$last" ] && [ -n "$best" ] && [ "$last" != "$best" ]; then
    if git -C "$root" merge-base --is-ancestor "$best" "$last" 2>/dev/null; then
      best="$last"
    fi
  fi
  [ -n "$best" ] || best="$rev"
  printf '%s\n' "$best"
}
ecr_exists() {
  local found
  if found="$(aws ecr describe-images --region "$region" --repository-name "$1" --image-ids "imageTag=$2" 2>&1 >/dev/null)"; then
    return 0
  fi
  if grep -qF ImageNotFoundException <<<"$found"; then return 1; fi
  echo "describe-images for $registry/$1:$2 failed: $found" >&2
  exit 1
}
ecr_digest() {
  local digest
  digest="$(aws ecr describe-images --region "$region" --repository-name "$1" --image-ids "imageTag=$2" --query 'imageDetails[0].imageDigest' --output text)"
  [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "describe-images gave '$digest' for $registry/$1:$2, not sha256 and 64 hex digits" >&2; exit 1; }
  printf '%s\n' "$digest"
}
registry_manifest() {
  aws ecr batch-get-image --region "$region" --repository-name "$1" --image-ids "imageDigest=$2" --query 'images[0]' --output json |
    python3 -I -c '
import json, sys
image = json.load(sys.stdin)
if not image or not image.get("imageManifest"):
    sys.exit(f"batch-get-image returned no manifest for {sys.argv[1]}@{sys.argv[2]}")
sys.stdout.write(image["imageManifest"])' "$1" "$2"
}
registry_label() {
  local repo="$1" digest="$2" manifest next config url
  manifest="$(registry_manifest "$repo" "$digest")"
  next="$(python3 -I -c '
import json, sys
m = json.loads(sys.stdin.read())
if "manifests" not in m:
    sys.exit(0)
entries = [e for e in m["manifests"] if "vnd.docker.reference.type" not in (e.get("annotations") or {})]
amd64 = [e for e in entries if (e.get("platform") or {}).get("architecture") == "amd64"]
chosen = (amd64 or entries or [None])[0]
if chosen is None:
    sys.exit(f"{sys.argv[1]}@{sys.argv[2]} is an index with no image manifest")
print(chosen["digest"])' "$repo" "$digest" <<<"$manifest")"
  if [ -n "$next" ]; then manifest="$(registry_manifest "$repo" "$next")"; fi
  config="$(python3 -I -c '
import json, sys
print(json.loads(sys.stdin.read())["config"]["digest"])' <<<"$manifest")"
  url="$(aws ecr get-download-url-for-layer --region "$region" --repository-name "$repo" --layer-digest "$config" --query downloadUrl --output text)"
  python3 -I -c '
import json, sys, urllib.request
with urllib.request.urlopen(sys.argv[1], timeout=60) as response:
    blob = json.load(response)
print(((blob.get("config") or {}).get("Labels") or {}).get("org.opencontainers.image.revision", ""))' "$url"
}
prior="${FBX_PILOT_RELEASE:-}"
if [ -n "$prior" ] && ! { [[ "$prior" =~ ^[0-9a-f]{40}$ ]] && git -C "$root" cat-file -e "$prior^{commit}" 2>/dev/null; }; then
  echo "FBX_PILOT_RELEASE is '$prior', not a full commit this checkout holds" >&2
  exit 1
fi
if [ -z "$prior" ]; then prior="$(git -C "$root" show "$commit:deploy/aws/pilot-release" 2>/dev/null | tr -d '\n' || true)"; fi
if ! [[ "$prior" =~ ^[0-9a-f]{40}$ ]] || [ "$prior" = "$commit" ] || ! git -C "$root" cat-file -e "$prior^{commit}" 2>/dev/null; then
  if git -C "$root" rev-parse --verify -q "$commit^1" >/dev/null 2>&1; then
    prior="$(git -C "$root" rev-parse --verify "$commit^1")"
  else
    prior=""
  fi
fi
prior_front="${FBX_PILOT_FRONT_RELEASE:-}"
if [ -n "$prior_front" ] && ! { [[ "$prior_front" =~ ^[0-9a-f]{40}$ ]] && git -C "$root" cat-file -e "$prior_front^{commit}" 2>/dev/null; }; then
  echo "FBX_PILOT_FRONT_RELEASE is '$prior_front', not a full commit this checkout holds" >&2
  exit 1
fi
declare -A held reused_from revision deploy
for service in "${services[@]}"; do
  if ecr_exists "fbx-$service" "$commit"; then held[$service]=yes; else held[$service]=no; fi
  revision[$service]="$(input_revision "$service" "$commit")"
done
for service in "${services[@]}"; do
  source="$prior"
  if [ "$service" = front ] && [ -n "$prior_front" ]; then source="$prior_front"; fi
  if [ "${held[$service]}" = no ] && [ -n "$source" ] && ecr_exists "fbx-$service" "$source"; then
    prior_digest="$(ecr_digest "fbx-$service" "$source")"
    if [ "$(inputs_digest "$service" "$commit")" = "$(inputs_digest "$service" "$source")" ]; then
      reused_from[$service]="$source"
      deploy[$service]="$registry/fbx-$service@$prior_digest"
    fi
  fi
done
export DOCKER_CONFIG="$work/docker"
mkdir -p "$DOCKER_CONFIG"
aws ecr get-login-password --region "$region" | docker login --username AWS --password-stdin "$registry" >/dev/null
labels="$work/labels.yaml"
to_build=()
for build_service in "${built[@]}"; do
  service="$build_service"
  [ "$build_service" = install ] && service=exchange
  if [ "${held[$service]:-}" != yes ] && [ -z "${reused_from[$service]:-}" ]; then
    to_build+=("$build_service")
    deploy[$service]="fbx-$service:$commit"
  fi
done
{
  echo "services:"
  for build_service in "${to_build[@]}"; do
    service="$build_service"
    [ "$build_service" = install ] && service=exchange
    printf '  %s:\n    build:\n      labels:\n        org.opencontainers.image.revision: "%s"\n' "$build_service" "${revision[$service]}"
    if [ -n "${FBX_BUILD_CACHE:-}" ]; then
      printf '      cache_from: ["%s,name=%s"]\n      cache_to: ["%s,name=%s,mode=max,ignore-error=true"]\n' "$FBX_BUILD_CACHE" "$build_service" "$FBX_BUILD_CACHE" "$build_service"
    fi
  done
} > "$labels"
if [ "${#to_build[@]}" -gt 0 ] && [ -n "${FBX_BUILD_CACHE:-}" ]; then
  printf '[registry."docker.io"]\n  mirrors = ["mirror.gcr.io"]\n' > "$work/buildkitd.toml"
  docker buildx create --driver docker-container --config "$work/buildkitd.toml" --use >/dev/null
fi
if [ "${#to_build[@]}" -gt 0 ]; then
  FBX_TAG="$commit" FBX_ENVIRONMENT=certification FBX_UID=65532 FBX_GID=65532 \
  FBX_DATABASE_BACKUP_BUCKET=unused FBX_DATABASE_BACKUP_REGION=unused FBX_DATABASE_BACKUP_ENDPOINT=unused \
  docker compose -p "fbx-push-${commit:0:12}" -f "$work/src/deploy/compose.yaml" -f "$work/src/deploy/compose.backup.yaml" -f "$labels" build "${to_build[@]}"
fi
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
for service in "${services[@]}"; do
  target="$registry/fbx-$service:$commit"
  if [ "${held[$service]}" = yes ]; then
    digest="$(ecr_digest "fbx-$service" "$commit")"
    label="$(registry_label "fbx-$service" "$digest")"
    same=no
    if [ "$label" = "${revision[$service]}" ]; then same=yes; fi
    if [ "$same" = no ] && [[ "$label" =~ ^[0-9a-f]{40}$ ]] && [ "$(input_revision "$service" "$label")" = "${revision[$service]}" ]; then same=yes; fi
    [ "$same" = yes ] || { echo "$target is already in ECR (tags are immutable) but its image's revision label is '$label', not ${revision[$service]}; it is not this commit's build: refused" >&2; exit 1; }
    deploy[$service]="$registry/fbx-$service@$digest"
  elif [ -n "${reused_from[$service]:-}" ]; then
    docker pull -q "${deploy[$service]}" >/dev/null
  fi
done
for service in "${services[@]}"; do
  [ "${held[$service]}" != yes ] || continue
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
    digest="$(ecr_digest "fbx-$service" "$commit")"
  elif [ -n "${reused_from[$service]:-}" ]; then
    digest="${deploy[$service]#*@}"
    source="${reused_from[$service]}"
    aws ecr batch-get-image --region "$region" --repository-name "fbx-$service" --image-ids "imageDigest=$digest" --query 'images[0]' --output json |
      python3 -I -c '
import json, sys
repo, tag, digest = sys.argv[1:]
image = json.load(sys.stdin)
if not image or not image.get("imageManifest"):
    sys.exit(f"batch-get-image returned no manifest for {repo}@{digest}")
request = dict(repositoryName=repo, imageTag=tag, imageDigest=digest, imageManifest=image["imageManifest"])
if image.get("imageManifestMediaType"):
    request["imageManifestMediaType"] = image["imageManifestMediaType"]
json.dump(request, sys.stdout)' "fbx-$service" "$commit" "$digest" > "$work/retag.json"
    aws ecr put-image --region "$region" --output json --cli-input-json "file://$work/retag.json" >/dev/null
    pushed_digest="$(ecr_digest "fbx-$service" "$commit")"
    [ "$pushed_digest" = "$digest" ] || { echo "fbx-$service:$commit was retagged from the unchanged $source image as $digest but ECR answers $pushed_digest; refused" >&2; exit 1; }
    echo "fbx-$service is unchanged since $source; $commit keeps its digest $digest"
  else
    digest="$(ecr_digest "fbx-$service" "$commit")"
    echo "fbx-$service:$commit is already in ECR with the revision label ${revision[$service]}; tags are immutable"
  fi
  echo "fbx-$service $registry/fbx-$service@$digest"
done
if [ -n "$net_image" ]; then printf 'net %s\n' "$net_image"; fi

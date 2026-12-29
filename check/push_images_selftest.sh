#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in git bash mktemp grep sed python3; do command -v "$tool" >/dev/null || { echo "FAIL: $tool is required" >&2; exit 1; }; done
name=push_images_takes_an_existing_tag_only_with_its_commits_label
root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/deploy/aws/push-images.sh"
[ -f "$script" ] || { echo "FAIL $name: deploy/aws/push-images.sh is missing" >&2; exit 1; }
fake="$(mktemp -d)"
trap 'rm -rf "$fake"' EXIT
run_id="$(printf '%s' "${fake##*/}" | sha256sum | cut -c1-12)"
mkdir -p "$fake/bin" "$fake/home" "$fake/store"
cat > "$fake/fake-image" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
kind="$1" repo="$2" label="$3"
config="$(printf '{"config":{"Labels":{"org.opencontainers.image.revision":"%s","org.example.repo":"%s"}}}' "$label" "$repo")"
case "$kind" in
  config) printf '%s' "$config" ;;
  manifest) printf '{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"sha256:%s","size":1},"layers":[]}' "$(printf '%s' "$config" | sha256sum | cut -d ' ' -f1)" ;;
esac
FAKE
chmod +x "$fake/fake-image"
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
repo=""; tag=""; digest=""; prev=""
for a in "$@"; do
  [ "$prev" = --repository-name ] && repo="$a"
  case "$a" in
    imageTag=*) tag="${a#imageTag=}" ;;
    imageDigest=*) digest="${a#imageDigest=}" ;;
  esac
  prev="$a"
done
has=no
[ -f "$FAKE_STORE/ecr-$repo-$tag.label" ] && has=yes
joined="$*"
case "$joined" in *get-download-url-for-layer*) layer="${joined##*--layer-digest }"; layer="${layer%% *}" ;; esac
[ -s "$FAKE_STORE/$repo" ] && has=yes
case "$*" in
  "sts get-caller-identity --query Account --output text") echo 688090942172 ;;
  "ecr get-login-password --region "*) echo not-a-real-password ;;
  *"--query imageDetails[0].imageDigest --output text")
     if [ -f "$FAKE_STORE/ecr-$repo-$tag.digest" ]; then cat "$FAKE_STORE/ecr-$repo-$tag.digest"
     else echo "sha256:$(printf '%s' "$repo" | sha256sum | cut -c1-64)"; fi ;;
  "ecr describe-images "*)
    [ -z "${FAKE_ECR_ERROR:-}" ] || { echo "An error occurred ($FAKE_ECR_ERROR) when calling the DescribeImages operation" >&2; exit 254; }
    [ "$has" = yes ] || { echo "An error occurred (ImageNotFoundException) when calling the DescribeImages operation" >&2; exit 254; } ;;
  "ecr get-download-url-for-layer "*)
    [ -f "$FAKE_STORE/ecr-blob-$layer" ] || { echo "An error occurred (LayerInaccessibleException) when calling the GetDownloadUrlForLayer operation" >&2; exit 254; }
    echo "file://$FAKE_STORE/ecr-blob-$layer" ;;
  "ecr batch-get-image "*)
    manifest_file="$FAKE_STORE/ecr-digest-$repo-$digest.manifest"
    if [ -s "$FAKE_STORE/$repo" ]; then
      synth="$(sed -n 's/^label=//p' "$FAKE_STORE/$repo")"
      manifest_file="$FAKE_STORE/synth-$repo.manifest"
      "$(dirname "$0")/../fake-image" manifest "$repo" "$synth" > "$manifest_file"
      "$(dirname "$0")/../fake-image" config "$repo" "$synth" > "$FAKE_STORE/ecr-blob-sha256:$("$(dirname "$0")/../fake-image" config "$repo" "$synth" | sha256sum | cut -d ' ' -f1)"
    fi
    python3 -I -c '
import json, sys
from pathlib import Path

manifest = Path(sys.argv[1]).read_bytes().decode()
media_type = json.loads(manifest)["mediaType"] if manifest.startswith("{") else "application/vnd.oci.image.manifest.v1+json"
print(json.dumps({"imageManifest": manifest, "imageManifestMediaType": media_type}))' "$manifest_file" ;;
  "ecr put-image "*)
    python3 -I -c '
import hashlib, json, sys
from pathlib import Path

store = Path(sys.argv[1])
image = json.loads(Path(sys.argv[2].removeprefix("file://")).read_text())
repo, tag = image["repositoryName"], image["imageTag"]
manifest = image["imageManifest"].encode()
digest = "sha256:" + hashlib.sha256(manifest).hexdigest()
if image["imageDigest"] != digest or not (store / f"ecr-digest-{repo}-{digest}.manifest").exists():
    sys.exit("ImageDigestDoesNotMatchException")
if manifest.startswith(b"{") and image["imageManifestMediaType"] != json.loads(manifest)["mediaType"]:
    sys.exit("incorrect manifest media type")
(store / f"ecr-{repo}-{tag}.digest").write_text(digest + "\n")
(store / f"ecr-{repo}-{tag}.label").write_bytes((store / f"ecr-digest-{repo}-{digest}.label").read_bytes())' "$FAKE_STORE" "${!#}" ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
FAKE
cat > "$fake/bin/docker" <<'FAKE'
#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE_LOG"
case "$1" in
  login) cat > /dev/null ;;
  compose)
    [ "$2" = version ] && exit 0
    prev=""
    for a in "$@"; do
      if [ "$prev" = -f ] && [ "${a##*/}" != compose.yaml ]; then
        printf 'docker-compose-file %s\n' "$a" >> "$FAKE_LOG"
        sed 's/^/docker-compose-line /' "$a" >> "$FAKE_LOG"
        awk '/^  [A-Za-z0-9_-]+:$/ {svc=substr($1,1,length($1)-1)} /org.opencontainers.image.revision:/ {v=$2; gsub(/"/,"",v); print svc, v}' "$a" > "$FAKE_BUILT"
        while read -r svc label; do
          [ -n "$svc" ] || continue
          case "$svc" in install) image=fbx-exchange ;; *) image="fbx-$svc" ;; esac
          mkdir -p "$HOME/localtag"
          printf '%s\n' "$label" > "$HOME/localtag/$image:${FBX_TAG:-local}"
        done < "$FAKE_BUILT"
      fi
      prev="$a"
    done ;;
  tag)
    src="$2"; dst="$3"
    lbl=""
    case "$src" in
      *@sha256:*)
        ref="${src##*/}"; repo="${ref%%@*}"; digest="${ref#*@}"
        lbl="$(cat "$FAKE_STORE/ecr-digest-$repo-$digest.label" 2>/dev/null || true)" ;;
      *) lbl="$(cat "$HOME/localtag/${src##*/}" 2>/dev/null || true)" ;;
    esac
    mkdir -p "$HOME/localtag"
    printf '%s\n' "$lbl" > "$HOME/localtag/${dst##*/}" ;;
  push)
    ref="${!#}"; ref="${ref##*/}"; repo="${ref%%:*}"; tag="${ref#*:}"
    lbl="$(cat "$HOME/localtag/$ref" 2>/dev/null || true)"
    manifest="$("$(dirname "$0")/../fake-image" manifest "$repo" "$lbl")"
    digest="sha256:$(printf '%s' "$manifest" | sha256sum | cut -c1-64)"
    "$(dirname "$0")/../fake-image" config "$repo" "$lbl" > "$FAKE_STORE/ecr-blob-sha256:$("$(dirname "$0")/../fake-image" config "$repo" "$lbl" | sha256sum | cut -d ' ' -f1)"
    printf '%s\n' "$lbl" > "$FAKE_STORE/ecr-$repo-$tag.label"
    printf '%s\n' "$digest" > "$FAKE_STORE/ecr-$repo-$tag.digest"
    printf '%s\n' "$lbl" > "$FAKE_STORE/ecr-digest-$repo-$digest.label"
    printf '%s' "$manifest" > "$FAKE_STORE/ecr-digest-$repo-$digest.manifest" ;;
  pull) ;;
  image)
    ref="${!#}"; ref="${ref##*/}"; repo="${ref%%@*}"; digest="${ref#*@}"
    if [ -f "$FAKE_STORE/$repo" ]; then sed -n 's/^label=//p' "$FAKE_STORE/$repo"
    else cat "$FAKE_STORE/ecr-digest-$repo-$digest.label" 2>/dev/null || true; fi ;;
esac
FAKE
chmod +x "$fake/bin/"*
mkdir -p "$fake/repo/deploy/aws/rollout" "$fake/repo/deploy/minio" "$fake/repo/deploy/chrony" "$fake/repo/deploy/front" "$fake/repo/deploy/postgres" "$fake/repo/deploy/snapshot" "$fake/repo/check" "$fake/repo/crates/fbx-server/src"
cp "$script" "$root/deploy/aws/Caddyfile.pilot.j2" "$fake/repo/deploy/aws/"
cp "$root/deploy/aws/rollout/release.py" "$fake/repo/deploy/aws/rollout/"
net_image="debian:trixie-slim@sha256:$(printf 'a%.0s' {1..64})"
printf 'services:\n  net:\n    image: %s\n' "$net_image" > "$fake/repo/deploy/aws/compose.cert.yaml"
printf 'x-debian-snapshot: &debian-snapshot "20261101T000000Z"\n' > "$fake/repo/deploy/compose.yaml"
printf '        DEBIAN_SNAPSHOT: "20261101T000000Z"\n' > "$fake/repo/deploy/compose.backup.yaml"
touch "$fake/repo/Dockerfile" "$fake/repo/Cargo.toml" "$fake/repo/Cargo.lock" "$fake/repo/rust-toolchain.toml" "$fake/repo/check/production_binary.sh" \
  "$fake/repo/deploy/fbx-chronyc" "$fake/repo/deploy/snapshot/apt-snapshot" "$fake/repo/deploy/minio/Dockerfile" "$fake/repo/deploy/chrony/Dockerfile" \
  "$fake/repo/deploy/front/Dockerfile" "$fake/repo/deploy/front/Caddyfile" "$fake/repo/deploy/postgres/Dockerfile" "$fake/repo/crates/fbx-server/src/lib.rs"
git -C "$fake/repo" init -q
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m copy
commit="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" remote add origin https://github.com/rahulgurjar1983/fbx-exchange.git
git -C "$fake/repo" update-ref refs/remotes/origin/main "$commit"
other="$(printf 'e%.0s' {1..40})"
registry=688090942172.dkr.ecr.us-east-1.amazonaws.com
run() { env -i PATH="$fake/bin:$PATH" HOME="$fake/home" FAKE_LOG="$fake/log" FAKE_STORE="$fake/store" FAKE_BUILT="$fake/built" FAKE_ECR_ERROR="${ecr_error:-}" FBX_BUILD_CACHE="${cache:-}" ${running:+FBX_PILOT_RELEASE="$running"} ${front_running:+FBX_PILOT_FRONT_RELEASE="$front_running"} bash "$fake/repo/deploy/aws/push-images.sh" "${pushed:-$commit}" pilot ${only:+"$only"}; }
fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $name: $1" >&2; exit 1; }
digest_of() { echo "sha256:$(printf '%s' "fbx-$1" | sha256sum | cut -c1-64)"; }
label_digest() { echo "sha256:$("$fake/fake-image" manifest "fbx-$1" "$2" | sha256sum | cut -c1-64)"; }

: > "$fake/log"
run > "$fake/out" 2>&1 || fail "it refused a first push"
for service in minio chrony install front postgres; do
  grep -qxF "docker-compose-line   $service:" "$fake/log" || fail "its Compose build did not label the $service build"
done
[ "$(grep -c "^docker-compose-line  *org\.opencontainers\.image\.revision: \"\{0,1\}$commit\"\{0,1\}$" "$fake/log")" = 5 ] || fail "its Compose build did not set org.opencontainers.image.revision=$commit on the five builds"
for service in exchange minio chrony front postgres; do
  grep -qxF "docker push -q $registry/fbx-$service:$commit" "$fake/log" || fail "it did not push fbx-$service"
  grep -qxF "fbx-$service $registry/fbx-$service@$(label_digest "$service" "$commit")" "$fake/out" || fail "it did not print fbx-$service's digest"
done

: > "$fake/log"
started="$(date +%s)"
run > "$fake/out" 2>&1 || fail "it refused tags already in ECR whose label is the commit"
held_seconds=$(( $(date +%s) - started ))
[ "$held_seconds" -lt 30 ] || fail "it took ${held_seconds} s over five tags already in ECR, not under 30 s"
if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed or tagged a tag already in ECR"; fi
if grep -q '^docker pull \|^docker run \|^docker image \|^docker buildx ' "$fake/log"; then fail "it pulled, ran or inspected an image for a tag already in ECR: $(grep '^docker pull \|^docker run \|^docker image ' "$fake/log" | head -n 1)"; fi
if grep -q '^docker compose .* build ' "$fake/log"; then fail "it built five images that ECR already holds"; fi
for service in exchange minio chrony front postgres; do
  grep -qE "^aws ecr batch-get-image .*--repository-name fbx-$service .*imageDigest=$(label_digest "$service" "$commit")" "$fake/log" || fail "it did not read fbx-$service's manifest from the registry by describe-images's digest"
  grep -qE "^aws ecr get-download-url-for-layer .*--repository-name fbx-$service " "$fake/log" || fail "it did not read fbx-$service's config blob from the registry"
  grep -qxF "fbx-$service $registry/fbx-$service@$(label_digest "$service" "$commit")" "$fake/out" || fail "it did not print fbx-$service's digest for the tag already in ECR"
done

rm -f "$fake/store/"*
: > "$fake/log"
cache="type=s3,region=us-east-1,bucket=b,prefix=cache/" run > "$fake/out" 2>&1 || fail "it refused a first push with a build cache"
grep -qE '^docker buildx create --driver docker-container --config [^ ]+ --use$' "$fake/log" || fail "with a build cache it made no builder that can use one"
for service in minio chrony install front postgres; do
  grep -qxF "docker-compose-line       cache_from: [\"type=s3,region=us-east-1,bucket=b,prefix=cache/,name=$service\"]" "$fake/log" || fail "it did not read the $service build's cache"
  grep -qxF "docker-compose-line       cache_to: [\"type=s3,region=us-east-1,bucket=b,prefix=cache/,name=$service,mode=max,ignore-error=true\"]" "$fake/log" || fail "it did not keep the $service build's cache, or lets a failed cache fail the build"
done
: > "$fake/log"
cache="type=s3,region=us-east-1,bucket=b,prefix=cache/" run > "$fake/out" 2>&1 || fail "it refused tags already in ECR with a build cache"
if grep -q '^docker buildx ' "$fake/log"; then fail "it made a builder though nothing is to build"; fi
rm -f "$fake/store/"*
: > "$fake/log"
run > "$fake/out" 2>&1 || fail "it refused a push without a build cache"
if grep -q '^docker buildx \|cache_from\|cache_to' "$fake/log"; then fail "it uses a build cache nobody named"; fi

for stored in "label=$other" "label=" "label=${commit:0:12}"; do
  echo "$stored" > "$fake/store/fbx-front"
  : > "$fake/log"
  if run > "$fake/out" 2>&1; then fail "it took fbx-front:$commit already in ECR whose image says '$stored'"; fi
  if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed or tagged over fbx-front:$commit whose image says '$stored'"; fi
  if grep -q '^fbx-front ' "$fake/out"; then fail "it printed an image line for fbx-front whose image says '$stored'"; fi
  grep -qF "revision label" "$fake/out" || fail "it did not say fbx-front's revision label is wrong ('$stored')"
done

rm -f "$fake/store/"*
: > "$fake/log"
if ecr_error=AccessDeniedException run > "$fake/out" 2>&1; then fail "it went on when describe-images failed with AccessDeniedException"; fi
if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed when describe-images failed with AccessDeniedException, not ImageNotFoundException"; fi
if grep -q '^fbx-[a-z]* ' "$fake/out"; then fail "it printed an image line when describe-images failed"; fi
provenance() {
  : > "$fake/log"
  if run > "$fake/out" 2>&1; then fail "it ran with $1"; fi
  if grep -v '^docker compose version$' "$fake/log" | grep -q '^docker \|^aws ecr '; then fail "it reached Docker or ECR with $1"; fi
  grep -qF "$2" "$fake/out" || fail "with $1 it did not say '$2': $(tail -n 1 "$fake/out")"
}
rm -f "$fake/store/"*
for url in https://github.com/someone/fbx-exchange.git https://github.com/rahulgurjar1983/fbx-custody.git https://github.com/rahulgurjar1983/fbx-exchange.git.evil; do
  git -C "$fake/repo" remote set-url origin "$url"
  provenance "origin $url" "not fbx-exchange"
done
git -C "$fake/repo" remote remove origin
provenance "no origin" "not fbx-exchange"
git -C "$fake/repo" remote add origin git@github.com:rahulgurjar1983/fbx-exchange.git
git -C "$fake/repo" update-ref refs/remotes/origin/main "$commit"
touch "$fake/repo/untracked"
provenance "an untracked file in the checkout" "not clean"
rm "$fake/repo/untracked"
echo changed >> "$fake/repo/deploy/compose.yaml"
provenance "a changed file in the checkout" "not clean"
git -C "$fake/repo" checkout -q -- deploy/compose.yaml
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q --allow-empty -m local
pushed="$(git -C "$fake/repo" rev-parse HEAD)" provenance "a commit not on origin/main" "origin/main"
git -C "$fake/repo" reset -q --hard "$commit"
: > "$fake/log"
run > "$fake/out" 2>&1 || fail "it refused origin git@github.com:rahulgurjar1983/fbx-exchange.git with the commit on origin/main: $(tail -n 1 "$fake/out")"
rm -f "$fake/store/"*
: > "$fake/log"
only=front run > "$fake/out" 2>&1 || fail "it refused a push of the front image alone: $(tail -n 1 "$fake/out")"
for service in minio chrony install postgres; do
  if grep -qxF "docker-compose-line   $service:" "$fake/log"; then fail "a push of the front image alone labelled the $service build"; fi
done
grep -qE '^docker compose .* build front$' "$fake/log" || fail "a push of the front image alone did not build front alone"
[ "$(grep -c '^docker push ' "$fake/log")" = 1 ] || fail "a push of the front image alone pushed more than one image"
grep -qxF "docker push -q $registry/fbx-front:$commit" "$fake/log" || fail "a push of the front image alone did not push fbx-front"
[ "$(grep -c '^fbx-' "$fake/out")" = 1 ] || fail "a push of the front image alone printed more than one image line"
grep -qxF "fbx-front $registry/fbx-front@$(label_digest front "$commit")" "$fake/out" || fail "a push of the front image alone did not print fbx-front's digest"
echo "PASS push_images_pushes_the_front_image_alone_when_asked: deploy/aws/push-images.sh <commit> pilot front builds, labels, pushes and prints fbx-front alone"
echo "PASS push_images_builds_only_a_clean_fbx_exchange_commit_on_origin_main: deploy/aws/push-images.sh refuses an origin not github.com/rahulgurjar1983/fbx-exchange (or none), a dirty tree and a commit not on origin/main before Docker or ECR, and takes the ssh origin form"
echo "PASS $name: deploy/aws/push-images.sh builds the five images with org.opencontainers.image.revision=<commit> through a Compose file of its own; a tag already in ECR is read through the registry API by describe-images's digest, never pulled, and taken only when its label is the commit (another commit's, an empty or a short label is refused with no push and no image line); a describe-images error other than ImageNotFoundException stops it"

reused=push_images_unchanged_images_keep_their_digest
reuse_fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $reused: $1" >&2; exit 1; }
rm -rf "$fake/store"/*
pushed="$commit" run > "$fake/out" 2>&1 || reuse_fail "it refused the first release before the unchanged-image cases: $(tail -n 1 "$fake/out")"
declare -A original_digest
for service in exchange minio chrony postgres; do
  repo="fbx-$service"
  leaf="$(label_digest "$service" "$commit")"
  original_digest[$service]="$leaf"
  case "$service" in
    minio | postgres)
      cat > "$fake/index" <<INDEX
{
  "schemaVersion": 2,
  "mediaType": "application/vnd.oci.image.index.v1+json",
  "manifests": [
    {"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "$leaf", "size": 1,
     "platform": {"os": "linux", "architecture": "amd64"}},
    {"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "$(digest_of "$service")", "size": 1,
     "platform": {"os": "unknown", "architecture": "unknown"},
     "annotations": {"vnd.docker.reference.type": "attestation-manifest", "vnd.docker.reference.digest": "$leaf"}}
  ]
}
INDEX
      index="sha256:$(sha256sum "$fake/index" | cut -d ' ' -f1)"
      original_digest[$service]="$index"
      mv "$fake/index" "$fake/store/ecr-digest-$repo-$index.manifest"
      cp "$fake/store/ecr-digest-$repo-$leaf.label" "$fake/store/ecr-digest-$repo-$index.label"
      printf '%s\n' "$index" > "$fake/store/ecr-$repo-$commit.digest"
      ;;
  esac
done
printf '\n' >> "$fake/repo/deploy/front/Caddyfile"
printf '%s\n' "$commit" > "$fake/repo/deploy/aws/pilot-release"
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m front
c2="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" update-ref refs/remotes/origin/main "$c2"
: > "$fake/log"
pushed="$c2" run > "$fake/out" 2>&1 || reuse_fail "it refused a commit that changed only the front image: $(tail -n 1 "$fake/out")"
for service in minio chrony install postgres; do
  if grep -qxF "docker-compose-line   $service:" "$fake/log"; then reuse_fail "it rebuilt the unchanged $service image"; fi
done
grep -qE '^docker compose .* build front$' "$fake/log" || reuse_fail "it did not build the changed front image alone"
grep -qxF "docker push -q $registry/fbx-front:$c2" "$fake/log" || reuse_fail "it did not push the changed front image"
for service in exchange minio chrony postgres; do
  grep -qxF "docker pull -q $registry/fbx-$service@${original_digest[$service]}" "$fake/log" || reuse_fail "it did not pull the unchanged $service image by the previous digest"
  if grep -qxF "docker push -q $registry/fbx-$service:$c2" "$fake/log"; then reuse_fail "it pushed the local $service image during reuse"; fi
  grep -qxF "${original_digest[$service]}" "$fake/store/ecr-fbx-$service-$c2.digest" || reuse_fail "the new tag did not point to the original $service digest"
  grep -qxF "fbx-$service $registry/fbx-$service@${original_digest[$service]}" "$fake/out" || reuse_fail "it did not keep the unchanged $service digest"
done
grep -qxF "fbx-front $registry/fbx-front@$(label_digest front "$c2")" "$fake/out" || reuse_fail "it did not print the changed front image's new digest"
grep -qxF "net $net_image" "$fake/out" || reuse_fail "the image list did not include the pinned net base"
: > "$fake/log"
pushed="$c2" run > "$fake/out" 2>&1 || reuse_fail "it refused a rerun whose reused tags carry the unchanged images' older revision label: $(tail -n 1 "$fake/out")"
if grep -q '^docker push \|^docker tag \|^docker compose .* build \|^aws ecr put-image ' "$fake/log"; then reuse_fail "it built or pushed on a rerun of tags already in ECR"; fi
for service in exchange minio chrony postgres; do
  grep -qxF "fbx-$service $registry/fbx-$service@${original_digest[$service]}" "$fake/out" || reuse_fail "a rerun did not keep the unchanged $service digest"
done
printf '\n' >> "$fake/repo/crates/fbx-server/src/lib.rs"
printf '%s\n' "$c2" > "$fake/repo/deploy/aws/pilot-release"
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m exchange
c3="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" update-ref refs/remotes/origin/main "$c3"
: > "$fake/log"
pushed="$c3" run > "$fake/out" 2>&1 || reuse_fail "it refused a commit that changed only the exchange image: $(tail -n 1 "$fake/out")"
for service in minio chrony front postgres; do
  if grep -qxF "docker-compose-line   $service:" "$fake/log"; then reuse_fail "it rebuilt the unchanged $service image"; fi
done
grep -qxF "docker-compose-line   install:" "$fake/log" || reuse_fail "it did not build the changed exchange image"
[ "$(grep -c "^docker-compose-line  *org\.opencontainers\.image\.revision: \"$c3\"$" "$fake/log")" = 1 ] || reuse_fail "its Compose build did not label the changed exchange image $c3"
grep -qxF "fbx-exchange $registry/fbx-exchange@$(label_digest exchange "$c3")" "$fake/out" || reuse_fail "it did not print the changed exchange image's new digest"
for service in minio chrony postgres; do
  grep -qxF "fbx-$service $registry/fbx-$service@${original_digest[$service]}" "$fake/out" || reuse_fail "it did not keep the unchanged $service digest"
done
grep -qxF "fbx-front $registry/fbx-front@$(label_digest front "$c2")" "$fake/out" || reuse_fail "it did not keep the unchanged front image's digest from the commit that last changed it"
echo "PASS $reused: net keeps its pinned base when front changes. MinIO and Postgres keep their OCI index digests, unchanged images keep their revision labels, and immutable tags are reusable on rerun"

running_name=push_images_reuses_the_release_that_runs_not_the_stale_pointer
running_fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $running_name: $1" >&2; exit 1; }
printf '\n' >> "$fake/repo/deploy/front/Caddyfile"
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m front-again
c4="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" update-ref refs/remotes/origin/main "$c4"
: > "$fake/log"
running="$c3" pushed="$c4" run > "$fake/out" 2>&1 || running_fail "it refused a commit that changed only the front image after the running release c3: $(tail -n 1 "$fake/out")"
for service in minio chrony postgres; do
  if grep -qxF "docker-compose-line   $service:" "$fake/log"; then running_fail "it rebuilt the unchanged $service image"; fi
done
if grep -qxF "docker-compose-line   install:" "$fake/log"; then running_fail "it rebuilt the exchange image, whose inputs the running release already has"; fi
grep -qE '^docker compose .* build front$' "$fake/log" || running_fail "it did not build the changed front image alone"
grep -qxF "fbx-exchange $registry/fbx-exchange@$(label_digest exchange "$c3")" "$fake/out" || running_fail "it did not keep the exchange digest of the running release"
for service in minio chrony postgres; do
  grep -qxF "fbx-$service $registry/fbx-$service@${original_digest[$service]}" "$fake/out" || running_fail "it did not keep the $service digest of the running release"
done
printf 'notes\n' > "$fake/repo/docs-note.txt"
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m docs
c5="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" update-ref refs/remotes/origin/main "$c5"
: > "$fake/log"
running="$c4" pushed="$c5" run > "$fake/out" 2>&1 || running_fail "it refused a commit that changed no image input: $(tail -n 1 "$fake/out")"
if grep -q '^docker compose .* build ' "$fake/log"; then running_fail "it built an image for a commit that changed no image input"; fi
for service in exchange minio chrony postgres; do
  want="${original_digest[$service]}"
  [ "$service" = exchange ] && want="$(label_digest exchange "$c3")"
  grep -qxF "fbx-$service $registry/fbx-$service@$want" "$fake/out" || running_fail "it did not keep the $service digest of the running release"
done
grep -qxF "fbx-front $registry/fbx-front@$(label_digest front "$c4")" "$fake/out" || running_fail "it did not keep the front digest of the running release"
grep -qxF "net $net_image" "$fake/out" || running_fail "it changed the pinned net base on a front-only release"
if grep -qE '^aws ecr .*fbx-net|^docker (tag|push) .*fbx-net' "$fake/log"; then
  running_fail "it tried to publish the pinned net base to ECR"
fi
echo "PASS $running_name: deploy/aws/push-images.sh takes the previous release from FBX_PILOT_RELEASE, the release the pilot runs, when it is set, so a stale deploy/aws/pilot-release does not make it rebuild; a front-only commit builds only the front and a commit with no image input builds nothing and keeps all five digests"

running_name=push_images_reuses_the_live_page_and_rebuilds_only_the_missing_image
rm -f "$fake/store/ecr-fbx-"*"-$c5."* "$fake/store/ecr-fbx-minio-$c3."*
for service in exchange minio chrony postgres; do
  rm -f "$fake/store/ecr-fbx-$service-$c4."*
done
: > "$fake/log"
running="$c3" front_running="$c4" pushed="$c5" run > "$fake/out" 2>&1 || running_fail "it refused a stack release after a live page release"
grep -qE '^docker compose .* build minio$' "$fake/log" || running_fail "it did not build MinIO alone when its old tag was missing and the live page already had the front"
grep -qxF "fbx-front $registry/fbx-front@$(label_digest front "$c4")" "$fake/out" || running_fail "it did not keep the page release's front digest"
grep -qxF "fbx-exchange $registry/fbx-exchange@$(label_digest exchange "$c3")" "$fake/out" || running_fail "it did not keep the stack release's exchange digest"
echo "PASS $running_name: built only MinIO and kept the live page's front and the live stack's exchange digests"

[ "${1:-}" != --fake-only ] || exit 0
modes=push_images_pushes_only_images_whose_user_runs_their_helpers
real_docker="$(command -v docker)" || { echo "FAIL: docker is required" >&2; exit 1; }
"$real_docker" info >/dev/null || { echo "FAIL $modes: Docker does not answer" >&2; exit 1; }
real="$fake/real"
built=()
fixtures=()
fixture_messages=()
trap '[ "${#built[@]}" = 0 ] || "$real_docker" rmi -f "${built[@]}" >/dev/null 2>&1; rm -rf "$fake"' EXIT
mkdir -p "$real/bin"
cat > "$real/bin/docker" <<'FAKE'
#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE_LOG"
args=()
for a in "$@"; do
  if [[ "$a" =~ ^$FAKE_REGISTRY/(fbx-[a-z]+)@sha256:[0-9a-f]{64}$ ]]; then a="fake-ecr-$FAKE_RUN/${BASH_REMATCH[1]}:held"; fi
  args+=("$a")
done
printf '%s\n' "${args[*]}" >> "$FAKE_NAMES"
case "$1" in
  login) cat > /dev/null; exit 0 ;;
  push) exit 0 ;;
  pull) exec "$REAL_DOCKER" image inspect "${args[-1]}" > /dev/null ;;
esac
exec "$REAL_DOCKER" "${args[@]}"
FAKE
chmod +x "$real/bin/docker"
base=debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
caddy="$(sed -n 's/^COPY --from=\(caddy:[^ ]*\) .*/\1/p' "$root/deploy/front/Dockerfile")"
[ -n "$caddy" ] || { echo "FAIL $modes: deploy/front/Dockerfile names no caddy image" >&2; exit 1; }
fixture() {
  local chronyc_copy="$1" exchange_copy="${2:-COPY --chmod=755 exchange /usr/local/bin/fbx-exchange}" repo="$real/repo"
  rm -rf "$repo"
  mkdir -p "$repo/deploy/aws" "$repo/deploy/exchange" "$repo/deploy/minio" "$repo/deploy/chrony" "$repo/deploy/front/site/vendor" "$repo/deploy/postgres"
  cp "$script" "$repo/deploy/aws/"
  if [ -n "${3:-}" ]; then printf '%s\n' "$3" > "$repo/deploy/aws/Caddyfile.pilot.j2"; else cp "$root/deploy/aws/Caddyfile.pilot.j2" "$repo/deploy/aws/"; fi
  cp "$root/deploy/aws/Caddyfile.cert" "$repo/deploy/aws/"
  printf '#!/bin/sh\necho "fbx-exchange: usage: fbx-exchange [install | check-feed | key create | key revoke | check-records [<generation>:<seq> ...]]" >&2\nexit 1\n' > "$repo/deploy/exchange/exchange"
  printf '#!/nonexistent/sh\nexit 0\n' > "$repo/deploy/exchange/broken"
  cp "$root/deploy/fbx-chronyc" "$repo/deploy/exchange/fbx-chronyc"
  printf '#!/bin/sh\nexit 0\n' > "$repo/deploy/exchange/stub"
  cat > "$repo/deploy/chrony/stub" <<'STUB'
#!/bin/sh
exec cat "$3"
STUB
  cp "$repo/deploy/chrony/stub" "$repo/deploy/front/stub"
  printf '#!/bin/sh\nexit 0\n' > "$repo/deploy/minio/stub"
  cp "$repo/deploy/minio/stub" "$repo/deploy/postgres/stub"
  chmod 755 "$repo/deploy/exchange/fbx-chronyc" "$repo/deploy/exchange/exchange" "$repo/deploy/exchange/broken" "$repo/deploy/exchange/stub" "$repo/deploy/chrony/stub" "$repo/deploy/front/stub" "$repo/deploy/minio/stub" "$repo/deploy/postgres/stub"
  echo 'port 0' > "$repo/deploy/chrony/chrony.conf"
  echo ':80' > "$repo/deploy/front/Caddyfile"
  echo page > "$repo/deploy/front/site/index.html"
  echo code > "$repo/deploy/front/site/vendor/qrcode.js"
  echo '{}' > "$repo/deploy/minio/journal-policy.json"
  printf 'FROM %s\n%s\nCOPY --chmod=755 stub /usr/bin/chronyc\n%s\nUSER 65532:65532\n' "$base" "$exchange_copy" "$chronyc_copy" > "$repo/deploy/exchange/Dockerfile"
  printf 'FROM %s\nCOPY --chmod=755 stub /usr/sbin/chronyd\nCOPY chrony.conf /etc/chrony/chrony.conf\nUSER 65532:65532\n' "$base" > "$repo/deploy/chrony/Dockerfile"
  printf 'FROM %s\nCOPY --from=%s /usr/bin/caddy /usr/bin/caddy.pinned\nRUN cp /usr/bin/caddy.pinned /usr/bin/caddy && rm /usr/bin/caddy.pinned\nCOPY Caddyfile /etc/caddy/Caddyfile\nCOPY site /srv/site\nUSER 65532:65532\n' "$base" "$caddy" > "$repo/deploy/front/Dockerfile"
  printf 'FROM %s\nCOPY --chmod=755 stub /usr/local/bin/minio\nCOPY --chmod=755 stub /usr/local/bin/mc\nCOPY --chmod=755 stub /usr/local/bin/fbx-storage-setup\nCOPY journal-policy.json /etc/fbx/journal-policy.json\nUSER 65532:65532\n' "$base" > "$repo/deploy/minio/Dockerfile"
  printf 'FROM %s\nCOPY --chmod=755 stub /usr/bin/pgbackrest\nCOPY --chmod=755 stub /usr/bin/age\nUSER 999:999\n' "$base" > "$repo/deploy/postgres/Dockerfile"
  cat > "$repo/deploy/compose.backup.yaml" <<'COMPOSE'
services:
  postgres:
    image: fbx-postgres:${FBX_TAG}
    build: ./postgres
COMPOSE
  cat > "$repo/deploy/compose.yaml" <<'COMPOSE'
services:
  minio:
    image: fbx-minio:${FBX_TAG}
    build: ./minio
  chrony:
    image: fbx-chrony:${FBX_TAG}
    build: ./chrony
  install:
    image: fbx-exchange:${FBX_TAG}
    build: ./exchange
  front:
    image: fbx-front:${FBX_TAG}
    build: ./front
COMPOSE
  git -C "$repo" init -q
  git -C "$repo" add -A
  git -C "$repo" -c user.name=check -c user.email=check@example.invalid commit -q -m "fixture $run_id $chronyc_copy"
  git -C "$repo" remote add origin https://github.com/rahulgurjar1983/fbx-exchange.git
  git -C "$repo" update-ref refs/remotes/origin/main HEAD
  fixture_commit="$(git -C "$repo" rev-parse HEAD)"
  fixtures+=("$fixture_commit")
  fixture_messages+=("$(git -C "$repo" log -1 --format=%B)")
  for service in exchange minio chrony front postgres; do built+=("fbx-$service:$fixture_commit" "$registry/fbx-$service:$fixture_commit"); done
}
run_under() {
  ( umask "$1"; env -i PATH="$real/bin:$fake/bin:$PATH" HOME="$fake/home" REAL_DOCKER="$real_docker" FAKE_REGISTRY="$registry" FAKE_RUN="$run_id" FAKE_LOG="$fake/log" FAKE_NAMES="$fake/names" FAKE_STORE="$fake/store" FAKE_BUILT="$fake/built" FAKE_ECR_ERROR= bash "$real/repo/deploy/aws/push-images.sh" "$fixture_commit" pilot )
}
real_fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $modes: $1" >&2; exit 1; }
mode_in() { "$real_docker" run --rm --user 0 --entrypoint stat "fbx-$1:$fixture_commit" -c %a "$2"; }

held_check=push_images_checks_the_registrys_image_for_a_tag_already_in_ecr_without_pulling_it
held() {
  local service file
  for service in exchange minio chrony front postgres; do
    file="$real/held-$service.Dockerfile"
    sed "$1" "$real/repo/deploy/$service/Dockerfile" > "$file"
    built+=("fake-ecr-$run_id/fbx-$service:held")
    "$real_docker" build -q --label "org.opencontainers.image.revision=$fixture_commit" -t "fake-ecr-$run_id/fbx-$service:held" -f "$file" "$real/repo/deploy/$service" >/dev/null
    echo "label=$fixture_commit" > "$fake/store/fbx-$service"
  done
}
held_fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $held_check: $1" >&2; exit 1; }

if [ -n "${PUSH_IMAGES_SELFTEST_COPY:-}" ]; then
  fixture 'COPY --chmod=755 fbx-chronyc /usr/local/bin/fbx-chronyc'
  held 's|^$||'
  if [ -n "${PUSH_IMAGES_SELFTEST_PEER:-}" ]; then
    : > "$PUSH_IMAGES_SELFTEST_BARRIER/$PUSH_IMAGES_SELFTEST_COPY"
    waited=0
    until [ -e "$PUSH_IMAGES_SELFTEST_BARRIER/$PUSH_IMAGES_SELFTEST_PEER" ]; do
      waited=$((waited + 1))
      [ "$waited" -le 40 ] || { echo "FAIL barrier: copy $PUSH_IMAGES_SELFTEST_PEER did not hold its images within 20 s of copy $PUSH_IMAGES_SELFTEST_COPY holding its own" >&2; exit 1; }
      sleep 0.5
    done
  fi
  exit 0
fi

rm -f "$fake/store/"*
fixture 'COPY --chmod=700 fbx-chronyc /usr/local/bin/fbx-chronyc'
: > "$fake/log"
if run_under 022 > "$fake/out" 2>&1; then real_fail "it pushed fbx-exchange whose fbx-chronyc is mode 700, which its user 65532 cannot run"; fi
[ "$(mode_in exchange /usr/local/bin/fbx-chronyc)" = 700 ] || real_fail "the planted fbx-exchange image's fbx-chronyc is not mode 700"
if grep -q '^docker push \|^docker tag ' "$fake/log"; then real_fail "it pushed or tagged an image when fbx-exchange's user cannot run fbx-chronyc"; fi
if grep -q '^fbx-[a-z]* ' "$fake/out"; then real_fail "it printed an image line when fbx-exchange's user cannot run fbx-chronyc"; fi
grep -qF "fbx-exchange:$fixture_commit" "$fake/out" || real_fail "it did not name fbx-exchange as the image its user cannot run"

rm -f "$fake/store/"*
fixture 'COPY fbx-chronyc /usr/local/bin/fbx-chronyc'
: > "$fake/log"
run_under 077 > "$fake/out" 2>&1 || real_fail "under umask 077 it refused images whose Dockerfiles copy files without --chmod: $(tail -n 3 "$fake/out")"
[ "$(mode_in exchange /usr/local/bin/fbx-chronyc)" = 755 ] || real_fail "under umask 077 fbx-chronyc in fbx-exchange is $(mode_in exchange /usr/local/bin/fbx-chronyc), not the 755 git holds"
[ "$(mode_in chrony /etc/chrony/chrony.conf)" = 644 ] || real_fail "under umask 077 chrony.conf in fbx-chrony is $(mode_in chrony /etc/chrony/chrony.conf), not 644"
[ "$(mode_in front /srv/site/vendor)" = 755 ] || real_fail "under umask 077 /srv/site/vendor in fbx-front is $(mode_in front /srv/site/vendor), not 755"
for service in exchange minio chrony front postgres; do
  grep -qxF "docker push -q $registry/fbx-$service:$fixture_commit" "$fake/log" || real_fail "under umask 077 it did not push fbx-$service"
done
echo "PASS $modes: deploy/aws/push-images.sh runs each built image as its own user before any push and refuses all five, naming the image, when fbx-exchange's user cannot run fbx-chronyc (no tag, no push, no image line); run under umask 077 it still builds files at git's modes (fbx-chronyc 755, chrony.conf 644, a site folder 755) and pushes"

rm -f "$fake/store/"*
fixture 'COPY --chmod=755 fbx-chronyc /usr/local/bin/fbx-chronyc'
for service in exchange minio chrony front postgres; do echo "label=$fixture_commit" > "$fake/store/fbx-$service"; done
: > "$fake/log"
started="$(date +%s)"
run_under 022 > "$fake/out" 2>&1 || held_fail "it refused images already in ECR with the commit's label: $(tail -n 3 "$fake/out")"
held_seconds=$(( $(date +%s) - started ))
[ "$held_seconds" -lt 30 ] || held_fail "it took $held_seconds s over five images already in ECR, not under 30 s"
if grep -q '^docker push \|^docker tag ' "$fake/log"; then held_fail "it pushed or tagged a tag already in ECR"; fi
if grep -q '^docker pull \|^docker run \|^docker image \|^docker compose .* build ' "$fake/log"; then held_fail "it pulled, ran or built for images already in ECR: $(grep '^docker pull \|^docker run \|^docker image \|^docker compose .* build ' "$fake/log" | head -n 1)"; fi
for service in exchange minio chrony front postgres; do
  grep -qxF "fbx-$service $registry/fbx-$service@$(digest_of "$service")" "$fake/out" || held_fail "it did not print the registry's fbx-$service digest"
done
echo "PASS $held_check: for a tag already in ECR deploy/aws/push-images.sh reads the image's revision label through the registry API (manifest, then config blob) and prints the digest describe-images gives, with no pull, no run and no build, in $held_seconds s (limit 30 s); the as-deployed run belongs to the push that put the tag there"

runtime=push_images_runs_each_image_as_the_compose_files_do
runtime_fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $runtime: $1" >&2; exit 1; }
refused_naming() {
  if run_under 022 > "$fake/out" 2>&1; then runtime_fail "it took $2"; fi
  if grep -q '^docker push \|^docker tag ' "$fake/log"; then runtime_fail "it pushed or tagged an image with $2"; fi
  if grep -q '^fbx-[a-z]* ' "$fake/out"; then runtime_fail "it printed an image line with $2"; fi
  grep -qF "fbx-$1:$fixture_commit" "$fake/out" || runtime_fail "it did not name fbx-$1 when refusing $2"
}

rm -f "$fake/store/"*
fixture 'COPY --chown=65532:65532 --chmod=750 fbx-chronyc /usr/local/bin/fbx-chronyc'
: > "$fake/log"
refused_naming exchange "an fbx-exchange whose fbx-chronyc is 0750 and owned by 65532, which the host's fbx user, not 65532 and not in its group, cannot run"
[ "$("$real_docker" run --rm --user 0 --entrypoint stat "fbx-exchange:$fixture_commit" -c '%a %u:%g' /usr/local/bin/fbx-chronyc)" = "750 65532:65532" ] || runtime_fail "the planted fbx-chronyc is not 0750 owned by 65532"

rm -f "$fake/store/"*
fixture 'COPY --chmod=755 fbx-chronyc /usr/local/bin/fbx-chronyc' 'COPY --chmod=755 broken /usr/local/bin/fbx-exchange'
: > "$fake/log"
refused_naming exchange "an fbx-exchange whose binary is executable but does not run"

rm -f "$fake/store/"*
fixture 'COPY --chmod=755 fbx-chronyc /usr/local/bin/fbx-chronyc' '' "$(printf 'https://{{ pilot_domain }} {\n\tnot_a_caddy_directive\n}')"
: > "$fake/log"
refused_naming front "an fbx-front that adapts its own Caddyfile but not the commit's deploy/aws/Caddyfile.pilot.j2, which the pilot host mounts"

rm -f "$fake/store/"*
fixture 'COPY --chmod=755 fbx-chronyc /usr/local/bin/fbx-chronyc'
: > "$fake/log"
run_under 022 > "$fake/out" 2>&1 || runtime_fail "it refused sound images with the real deploy/aws/Caddyfile.pilot.j2: $(tail -n 3 "$fake/out")"
exchange_run="$(grep "^docker run .* fbx-exchange:$fixture_commit -c " "$fake/log")" || runtime_fail "it did not run fbx-exchange"
for flag in "--user 64999:64999" "--read-only" "--tmpfs /tmp" "--cap-drop ALL" "--security-opt no-new-privileges:true"; do
  grep -qF -- " $flag " <<<"$exchange_run" || runtime_fail "it ran fbx-exchange without $flag, which the compose files set: $exchange_run"
done
front_run="$(grep "^docker run .* fbx-front:$fixture_commit -c " "$fake/log")" || runtime_fail "it did not run fbx-front"
for flag in "--read-only" "--cap-drop ALL" "--security-opt no-new-privileges:true" "--tmpfs /data" "--tmpfs /config" ":/etc/caddy/Caddyfile:ro"; do
  grep -qF -- "$flag" <<<"$front_run" || runtime_fail "it ran fbx-front without $flag, which the pilot's compose files set: $front_run"
done
if grep -qF -- "--user" <<<"$front_run"; then runtime_fail "it ran fbx-front as another user than the image's, which the compose files keep: $front_run"; fi
grep -q "^docker run .* fbx-postgres:$fixture_commit -c .*pgbackrest version.*age --version" "$fake/log" || runtime_fail "it did not run pgbackrest and age in fbx-postgres before pushing it"
echo "PASS $runtime: deploy/aws/push-images.sh runs fbx-exchange as uid 64999 (the host's fbx user stands in: not root, not 65532, not in its group) read-only with no capabilities and refuses one whose fbx-chronyc is 0750 owned by 65532 or whose binary does not run (it needs fbx-exchange's usage line); it adapts the commit's deploy/aws/Caddyfile.pilot.j2 mounted read-only in fbx-front as the image's user and refuses one Caddy rejects; sound images built with the real Caddy and the real template are pushed"

twice=push_images_selftest_two_runs_at_once_on_one_docker_daemon_keep_their_own_images
failed=push_images_selftest_removes_the_held_images_of_a_failed_build
alone=push_images_selftest_barrier_fails_when_the_other_copy_never_arrives
if [ -z "${PUSH_IMAGES_SELFTEST_COPY:-}" ]; then
  mkdir -p "$fake/barrier" "$fake/stand"
  cat > "$fake/stand/docker" <<'FAKE'
#!/usr/bin/env bash
case "$1" in
  build)
    prev=""
    for a in "$@"; do
      if [ "$prev" = -t ]; then
        if [ -n "${STAND_FAIL:-}" ] && [[ "$a" == *"$STAND_FAIL" ]]; then printf 'failed %s\n' "$a" >> "$STAND_LOG"; exit 1; fi
        printf 'built %s\n' "$a" >> "$STAND_LOG"
      fi
      prev="$a"
    done ;;
  rmi) shift; for a in "$@"; do [ "$a" = -f ] || printf 'removed %s\n' "$a" >> "$STAND_LOG"; done ;;
esac
exit 0
FAKE
  chmod +x "$fake/stand/docker"
  copy() { env PATH="$fake/stand:$PATH" STAND_LOG="$fake/stand-$1.log" PUSH_IMAGES_SELFTEST_COPY="$1" PUSH_IMAGES_SELFTEST_BARRIER="$fake/barrier" "${@:2}" timeout -k 5 60 bash "$0" > "$fake/copy-$1" 2>&1; }
  copy a PUSH_IMAGES_SELFTEST_PEER=b & copy_a=$!
  copy b PUSH_IMAGES_SELFTEST_PEER=a & copy_b=$!
  copy c STAND_FAIL=/fbx-chrony:held & copy_c=$!
  copy d PUSH_IMAGES_SELFTEST_PEER=never & copy_d=$!
  rc_a=0; wait "$copy_a" || rc_a=$?
  rc_b=0; wait "$copy_b" || rc_b=$?
  rc_c=0; wait "$copy_c" || rc_c=$?
  rc_d=0; wait "$copy_d" || rc_d=$?
  twice_fail() { tail -n 5 "$fake/copy-a" "$fake/copy-b" "$fake/stand-a.log" "$fake/stand-b.log" 2>/dev/null; echo "FAIL $twice: $1" >&2; exit 1; }
  if [ "$rc_a" != 0 ] || [ "$rc_b" != 0 ]; then twice_fail "two copies run at once on one Docker daemon exited $rc_a and $rc_b (124 or 137: past the 60 s bound), not both 0"; fi
  if [ ! -e "$fake/barrier/a" ] || [ ! -e "$fake/barrier/b" ]; then twice_fail "the two copies passed without both holding their images at the barrier"; fi
  for pair in a:b b:a; do
    me="${pair%:*}" peer="${pair#*:}"
    mine="$(sed -n 's/^built //p' "$fake/stand-$me.log")"
    [ "$(grep -c . <<<"$mine")" = 5 ] || twice_fail "copy $me built $(grep -c . <<<"$mine") held images, not five"
    while read -r tag; do
      grep -qxF "removed $tag" "$fake/stand-$me.log" || twice_fail "copy $me built $tag and did not remove it"
      if grep -qxF "built $tag" "$fake/stand-$peer.log"; then twice_fail "copies $me and $peer both built $tag"; fi
    done <<<"$mine"
    while read -r tag; do
      if grep -qxF "removed $tag" "$fake/stand-$me.log"; then twice_fail "copy $me removed $tag, which copy $peer built"; fi
    done < <(sed -n 's/^built //p' "$fake/stand-$peer.log")
  done
  echo "PASS $twice: two copies run at once on one Docker daemon (a stand-in) each build five held images under tags of their own, wait until the other holds its images before either removes any, and remove all of their own and none of the other's"
  failed_fail() { tail -n 5 "$fake/copy-c" "$fake/stand-c.log" 2>/dev/null; echo "FAIL $failed: $1" >&2; exit 1; }
  case "$rc_c" in 0|124|137) failed_fail "a copy whose fbx-chrony held build fails exited $rc_c, not a failure of its own" ;; esac
  failing="$(sed -n 's/^failed //p' "$fake/stand-c.log")"
  [ -n "$failing" ] || failed_fail "the copy never reached its failing fbx-chrony held build"
  while read -r tag; do
    grep -qxF "removed $tag" "$fake/stand-c.log" || failed_fail "a copy whose fbx-chrony held build failed did not remove $tag, which it built or began"
  done < <(sed -n 's/^\(built\|failed\) //p' "$fake/stand-c.log")
  echo "PASS $failed: a copy whose third held build fails exits non-zero and removes every held image it built or began, the failed one included"
  if [ "$rc_d" != 1 ] || ! grep -qF "did not hold its images within 20 s" "$fake/copy-d"; then
    tail -n 5 "$fake/copy-d"
    echo "FAIL $alone: a copy whose other copy never arrives exited $rc_d without the barrier's refusal" >&2
    exit 1
  fi
  echo "PASS $alone: a copy whose other copy never holds its images fails at the barrier within 20 s"
fi

own=push_images_selftest_names_every_image_for_its_own_run
own_fail() { cat "$fake/names" 2>/dev/null; echo "FAIL $own: $1" >&2; exit 1; }
[ -s "$fake/names" ] || own_fail "the stand-in docker passed nothing to Docker"
for message in "${fixture_messages[@]}"; do
  [[ "$message" == *"$run_id"* ]] || own_fail "a fixture commit message ('$message') does not name run $run_id, so another run's fixture can have its commit and tags"
done
named=0
while read -r ref; do
  named=$((named + 1))
  [[ "$ref" == *"$run_id"* ]] && continue
  for c in "${fixtures[@]}"; do [[ "$ref" == *":$c" ]] && continue 2; done
  own_fail "the stand-in docker passed $ref to Docker, which names neither run $run_id nor one of its fixture commits"
done < <(grep -oE '(^| )[^ ]*fbx-[a-z]+[:@][^ ]*' "$fake/names" | sed 's/^ //')
[ "$named" -gt 0 ] || own_fail "the stand-in docker passed no fbx image name to Docker"
for ref in "${built[@]}"; do
  [[ "$ref" == *"$run_id"* ]] && continue
  for c in "${fixtures[@]}"; do [[ "$ref" == *":$c" ]] && continue 2; done
  own_fail "the exit trap removes $ref, which names neither run $run_id nor one of its fixture commits"
done
echo "PASS $own: every image name the stand-in docker passes to Docker, and every image the exit trap removes, carries run $run_id or a fixture commit whose message names that run, so two runs on one Docker daemon neither share nor remove each other's images"

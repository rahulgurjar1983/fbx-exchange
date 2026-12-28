#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

usage() { echo "usage: ci_images.sh build <image file> | load <image file> | release <image file> <commit>" >&2; exit 2; }
[ "$#" = 2 ] || { [ "$#" = 3 ] && [ "$1" = release ]; } || usage
for t in docker git zstd sed sha256sum install find; do
  command -v "$t" >/dev/null || { echo "FAIL: $t is required" >&2; exit 1; }
done
root="$(cd "$(dirname "$0")/.." && pwd -P)"
file="$2"
commit="$(git -C "$root" rev-parse HEAD)"
names=(exchange front minio chrony)
kept="${FBX_CI_IMAGES:-$HOME/.cache/fbx-ci-images}"

load_label() { docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$1"; }

if [ "$1" = release ]; then
  [ -s "$file" ] || { echo "ci_images: no kept images of the release $3; the upgrade builds them"; exit 0; }
  commit="$3"
fi
if [ "$1" = load ] || [ "$1" = release ]; then
  [ -s "$file" ] || { echo "FAIL: $file holds no images" >&2; exit 1; }
  zstd -dc "$file" | docker load -q
  for n in "${names[@]}"; do
    got="$(load_label "fbx-$n:ci-built")"
    [ "$got" = "$commit" ] || { echo "FAIL: fbx-$n in $file was built from '$got', not this checkout's $commit" >&2; exit 1; }
  done
  if [ "$1" = release ]; then
    for n in "${names[@]}"; do docker tag "fbx-$n:ci-built" "fbx-$n:ci-release"; done
  fi
  echo "PASS: the images ${names[*]} of $commit are loaded"
  exit 0
fi
[ "$1" = build ] || usage

snapshot="$(sed -nE 's/^x-debian-snapshot: &debian-snapshot "([0-9]{8}T[0-9]{6}Z)"$/\1/p' "$root/deploy/compose.yaml")"
rust="$(sed -nE 's/^FROM (rust:[^ ]+@sha256:[0-9a-f]{64}) AS build$/\1/p' "$root/Dockerfile")"
[[ "$snapshot" =~ ^[0-9TZ]+$ ]] && [ "$(wc -l <<<"$rust")" = 1 ] && [ -n "$rust" ] || { echo "FAIL: deploy/compose.yaml names no snapshot, or the Dockerfile not one pinned Rust build stage" >&2; exit 1; }
common=(--quiet --build-arg "DEBIAN_SNAPSHOT=$snapshot" --build-context "snapshot=$root/deploy/snapshot")
labelled=("${common[@]}" --label "org.opencontainers.image.revision=$commit")
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$kept"

keep() {
  local name="$1" image="$2"
  shift 2
  if [ -s "$kept/$name.tar.zst" ]; then
    zstd -dc "$kept/$name.tar.zst" | docker load -q >/dev/null
  else
    "$@"
    docker save "$image" | zstd -q -T0 -3 -o "$kept/$name.tar.zst.part"
    mv "$kept/$name.tar.zst.part" "$kept/$name.tar.zst"
  fi
}

dependencies() {
  local stub="$work/stub" manifest crate
  mkdir -p "$stub"
  cp "$root/Cargo.toml" "$root/Cargo.lock" "$root/rust-toolchain.toml" "$stub/"
  for manifest in "$root"/crates/*/Cargo.toml; do
    crate="crates/$(basename "$(dirname "$manifest")")"
    mkdir -p "$stub/$crate/src/bin"
    cp "$manifest" "$stub/$crate/"
    printf '//! Stands in for the crate while its dependencies build.\n' > "$stub/$crate/src/lib.rs"
    printf '//! Stands in for the program while its dependencies build.\nfn main() {}\n' > "$stub/$crate/src/main.rs"
    cp "$stub/$crate/src/main.rs" "$stub/$crate/src/bin/fbx-recover-at.rs"
  done
  cat > "$work/Dockerfile.dependencies" <<EOF
FROM $rust
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot cmake clang
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p fbx-api --bin fbx-exchange && find target -depth \( -name 'fbx-*' -o -name 'fbx_*' -o -name 'libfbx_*' \) -exec rm -rf {} + && rm -rf crates
EOF
  docker build "${common[@]}" -t fbx-ci-dependencies:kept -f "$work/Dockerfile.dependencies" "$stub"
}

minio() { docker build "${common[@]}" -t fbx-minio:ci-kept "$root/deploy/minio"; }

keep dependencies fbx-ci-dependencies:kept dependencies &
dependencies_pid=$!
keep minio fbx-minio:ci-kept minio &
minio_pid=$!
docker build "${labelled[@]}" -t fbx-front:ci-built "$root/deploy/front" &
front_pid=$!
docker build "${labelled[@]}" -t fbx-chrony:ci-built "$root/deploy/chrony" &
chrony_pid=$!
wait "$dependencies_pid"
sed -E "s|^FROM rust:[^ ]+ AS build\$|FROM fbx-ci-dependencies:kept AS build|" "$root/Dockerfile" > "$work/Dockerfile.exchange"
grep -qx 'FROM fbx-ci-dependencies:kept AS build' "$work/Dockerfile.exchange"
docker build "${labelled[@]}" -t fbx-exchange:ci-built -f "$work/Dockerfile.exchange" "$root"
wait "$front_pid"
wait "$chrony_pid"
wait "$minio_pid"
printf 'FROM fbx-minio:ci-kept\n' > "$work/Dockerfile.minio"
docker build --quiet --label "org.opencontainers.image.revision=$commit" -t fbx-minio:ci-built -f "$work/Dockerfile.minio" "$work"
install -d "$(dirname "$file")"
refs=("${names[@]/#/fbx-}")
docker save "${refs[@]/%/:ci-built}" | zstd -q -T0 -3 -f -o "$file"
echo "PASS: the images ${names[*]} of $commit are in $file ($(stat -c %s "$file") bytes)"

#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

for v in MINIO_RELEASE MINIO_COMMIT MINIO_SHA256 GO_VERSION; do
  [ -n "${!v:-}" ] || { echo "$v is required" >&2; exit 1; }
done
for t in git sha256sum mktemp; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
tools="${FBX_CI_TOOLS:?FBX_CI_TOOLS is required: the runner's slot setup sets the tool home of the slot}"
dir="$tools/minio/${MINIO_SHA256:0:16}"
bin="$dir/minio"

matches() {
  [ -x "$bin" ] && [ "$(sha256sum "$bin" | cut -d ' ' -f 1)" = "$MINIO_SHA256" ]
}

case "${1:-}" in
  cached)
    [ "$#" = 1 ] || { echo "usage: $0 cached | build <go>" >&2; exit 1; }
    if matches; then printf '%s\n' "$bin"; exit 0; fi
    exit 3
    ;;
  build)
    [ "$#" = 2 ] || { echo "usage: $0 cached | build <go>" >&2; exit 1; }
    go="$2"
    ;;
  *)
    echo "usage: $0 cached | build <go>" >&2
    exit 1
    ;;
esac

got_go="$(GOTOOLCHAIN=local "$go" version | cut -d ' ' -f 3)"
[ "$got_go" = "go$GO_VERSION" ] || { echo "$go is $got_go, not go$GO_VERSION" >&2; exit 1; }
mkdir -p "$dir"
src="$(mktemp -d "$tools/minio-src.XXXXXX")"
part="$(mktemp "$bin.XXXXXX.part")"
trap 'rm -rf "$src" "$part"' EXIT
git clone --quiet --depth 1 --branch "$MINIO_RELEASE" https://github.com/minio/minio.git "$src/minio"
head="$(git -C "$src/minio" rev-parse HEAD)"
[ "$head" = "$MINIO_COMMIT" ] || { echo "MinIO $MINIO_RELEASE is commit $head, not $MINIO_COMMIT" >&2; exit 1; }
git -C "$src/minio" apply "$here/minio-getconfig-race.patch"
(cd "$src/minio" && env GOFLAGS= GOEXPERIMENT= CGO_ENABLED=0 GOOS=linux GOARCH=amd64 GOAMD64=v1 GOTOOLCHAIN=local \
  GOPATH="$tools/gopath" GOCACHE="$tools/gocache" "$go" build -trimpath -o "$part" .)
got="$(sha256sum "$part" | cut -d ' ' -f 1)"
[ "$got" = "$MINIO_SHA256" ] \
  || { echo "MinIO built from $MINIO_COMMIT with check/minio-getconfig-race.patch has sha256 $got, not $MINIO_SHA256" >&2; exit 1; }
mv "$part" "$bin"
printf '%s\n' "$bin"

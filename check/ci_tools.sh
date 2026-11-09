#!/usr/bin/env bash
set -euo pipefail

for v in UV_VERSION UV_SHA256 PYTHON_VERSION GO_VERSION GO_SHA256 MINIO_RELEASE MINIO_COMMIT; do
  [ -n "${!v:-}" ] || { echo "$v is required" >&2; exit 1; }
done
for t in curl sha256sum tar git du; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done

tools="${FBX_CI_TOOLS:-$HOME/.cache/fbx-ci}"
mkdir -p "$tools"

fetch() {
  curl -sSfL --retry 8 --retry-all-errors --retry-delay 5 -o "$3.part" "$1"
  echo "$2  $3.part" | sha256sum -c --quiet - \
    || { rm -f "$3.part"; echo "$1 does not have the pinned SHA-256" >&2; exit 1; }
  mv "$3.part" "$3"
}

uv_dir="$tools/uv-$UV_VERSION"
if [ ! -x "$uv_dir/uv" ]; then
  tmp="$(mktemp -d)"
  fetch "https://github.com/astral-sh/uv/releases/download/$UV_VERSION/uv-x86_64-unknown-linux-gnu.tar.gz" "$UV_SHA256" "$tmp/uv.tar.gz"
  tar -xzf "$tmp/uv.tar.gz" -C "$tmp"
  mkdir -p "$uv_dir"
  mv "$tmp/uv-x86_64-unknown-linux-gnu/uv" "$tmp/uv-x86_64-unknown-linux-gnu/uvx" "$uv_dir/"
  rm -rf "$tmp"
fi
"$uv_dir/uv" --version | grep -qF "uv $UV_VERSION " || { echo "$uv_dir/uv is not uv $UV_VERSION" >&2; exit 1; }

export UV_PYTHON_INSTALL_DIR="$tools/python" UV_CACHE_DIR="$tools/uv-cache"
"$uv_dir/uv" python install --quiet "$PYTHON_VERSION"
venv="${RUNNER_TEMP:-$tools}/venv"
rm -rf "$venv"
"$uv_dir/uv" venv --quiet --python "$PYTHON_VERSION" --python-preference only-managed "$venv"
"$uv_dir/uv" pip install --quiet --python "$venv/bin/python" cogapp==3.6.0 PyYAML==6.0.3 markdown-it-py==4.0.0
"$venv/bin/python3" --version | grep -qxF "Python $PYTHON_VERSION" \
  || { echo "$venv/bin/python3 is not Python $PYTHON_VERSION" >&2; exit 1; }

minio="$HOME/.local/bin/minio"
if ! { [ -x "$minio" ] && grep -a -q "vcs.revision=$MINIO_COMMIT" "$minio"; }; then
  go_dir="$tools/go-$GO_VERSION"
  if [ ! -x "$go_dir/bin/go" ]; then
    tmp="$(mktemp -d)"
    fetch "https://go.dev/dl/go$GO_VERSION.linux-amd64.tar.gz" "$GO_SHA256" "$tmp/go.tar.gz"
    mkdir -p "$go_dir"
    tar -xzf "$tmp/go.tar.gz" -C "$go_dir" --strip-components=1
    rm -rf "$tmp"
  fi
  src="$(mktemp -d)"
  git clone --quiet --depth 1 --branch "$MINIO_RELEASE" https://github.com/minio/minio.git "$src/minio"
  [ "$(git -C "$src/minio" rev-parse HEAD)" = "$MINIO_COMMIT" ] \
    || { echo "MinIO $MINIO_RELEASE is not commit $MINIO_COMMIT" >&2; exit 1; }
  mkdir -p "$HOME/.local/bin"
  (cd "$src/minio" && CGO_ENABLED=0 GOTOOLCHAIN=local GOPATH="$tools/gopath" GOCACHE="$tools/gocache" \
    "$go_dir/bin/go" build -trimpath -o "$minio.part" .)
  mv "$minio.part" "$minio"
  rm -rf "$src"
  grep -a -q "vcs.revision=$MINIO_COMMIT" "$minio" || { echo "$minio was not built from $MINIO_COMMIT" >&2; exit 1; }
fi

target="$tools/target"
if [ -d "$target" ] && [ "$(du -s --block-size=1G "$target" | cut -f1)" -gt 40 ]; then
  rm -rf "$target"
fi

if [ -n "${GITHUB_PATH:-}" ]; then
  echo "$uv_dir" >> "$GITHUB_PATH"
  echo "$venv/bin" >> "$GITHUB_PATH"
fi
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "CARGO_TARGET_DIR=$target" >> "$GITHUB_ENV"
fi
echo "PASS: uv $UV_VERSION, Python $PYTHON_VERSION with the repo-doc tools, and MinIO $MINIO_COMMIT are ready in $tools"

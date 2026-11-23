#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

for v in UV_VERSION UV_SHA256 PYTHON_VERSION NODE_VERSION NODE_SHA256 GO_VERSION GO_SHA256 MINIO_RELEASE MINIO_COMMIT MINIO_SHA256 TERRAFORM_VERSION TERRAFORM_SHA256 FBX_CI_TARGET; do
  [ -n "${!v:-}" ] || { echo "$v is required" >&2; exit 1; }
done
case "$FBX_CI_TARGET" in main | pr) ;; *) echo "FBX_CI_TARGET must be main or pr" >&2; exit 1 ;; esac
for t in curl sha256sum tar git du find; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done

here="$(cd "$(dirname "$0")" && pwd)"
tools="${FBX_CI_TOOLS:-$HOME/.cache/fbx-ci}"
run="${RUNNER_TEMP:-$(mktemp -d)}/fbx-ci"
rm -rf "$run"
mkdir -p "$tools/downloads" "$run"

verified() {
  local url="$1" sha="$2" out="$tools/downloads/$3"
  if [ ! -f "$out" ]; then
    curl -sSfL --retry 40 --retry-all-errors --retry-delay 20 --retry-max-time 900 -o "$out.part" "$url" \
      || { rm -f "$out.part"; echo "could not download $url" >&2; exit 1; }
    mv "$out.part" "$out"
  fi
  echo "$sha  $out" | sha256sum -c --quiet - \
    || { rm -f "$out"; echo "$url does not have the pinned SHA-256" >&2; exit 1; }
  printf '%s\n' "$out"
}

uv_tar="$(verified "https://github.com/astral-sh/uv/releases/download/$UV_VERSION/uv-x86_64-unknown-linux-gnu.tar.gz" "$UV_SHA256" "uv-$UV_VERSION.tar.gz")"
tar -xzf "$uv_tar" -C "$run"
uv="$run/uv-x86_64-unknown-linux-gnu/uv"
"$uv" --version | grep -qF "uv $UV_VERSION " || { echo "$uv is not uv $UV_VERSION" >&2; exit 1; }

export UV_PYTHON_INSTALL_DIR="$tools/python" UV_CACHE_DIR="$tools/uv-cache" UV_HTTP_RETRIES=20
"$uv" python install --quiet "$PYTHON_VERSION"
venv="$run/venv"
"$uv" venv --quiet --python "$PYTHON_VERSION" --python-preference only-managed "$venv"
"$uv" pip install --quiet --require-hashes --python "$venv/bin/python" -r "$here/ci-requirements.txt"
"$uv" pip install --quiet --require-hashes --python "$venv/bin/python" -r "$here/ci-deploy-requirements.txt"
"$venv/bin/python3" --version | grep -qxF "Python $PYTHON_VERSION" \
  || { echo "$venv/bin/python3 is not Python $PYTHON_VERSION" >&2; exit 1; }

terraform_zip="$(verified "https://releases.hashicorp.com/terraform/$TERRAFORM_VERSION/terraform_${TERRAFORM_VERSION}_linux_amd64.zip" "$TERRAFORM_SHA256" "terraform-$TERRAFORM_VERSION.zip")"
mkdir -p "$run/terraform"
"$venv/bin/python3" -m zipfile -e "$terraform_zip" "$run/terraform"
chmod 755 "$run/terraform/terraform"
grep -qxF "Terraform v$TERRAFORM_VERSION" <<<"$("$run/terraform/terraform" version)" \
  || { echo "$run/terraform/terraform is not Terraform $TERRAFORM_VERSION" >&2; exit 1; }

node_tar="$(verified "https://nodejs.org/dist/v$NODE_VERSION/node-v$NODE_VERSION-linux-x64.tar.gz" "$NODE_SHA256" "node-$NODE_VERSION.tar.gz")"
tar -xzf "$node_tar" -C "$run"
node_bin="$run/node-v$NODE_VERSION-linux-x64/bin"
[ "$("$node_bin/node" --version)" = "v$NODE_VERSION" ] || { echo "$node_bin/node is not node v$NODE_VERSION" >&2; exit 1; }

minio="$tools/bin/minio"
if ! { [ -x "$minio" ] && echo "$MINIO_SHA256  $minio" | sha256sum -c --quiet - >/dev/null 2>&1; }; then
  go_tar="$(verified "https://go.dev/dl/go$GO_VERSION.linux-amd64.tar.gz" "$GO_SHA256" "go-$GO_VERSION.tar.gz")"
  tar -xzf "$go_tar" -C "$run"
  git clone --quiet --depth 1 --branch "$MINIO_RELEASE" https://github.com/minio/minio.git "$run/minio"
  [ "$(git -C "$run/minio" rev-parse HEAD)" = "$MINIO_COMMIT" ] \
    || { echo "MinIO $MINIO_RELEASE is not commit $MINIO_COMMIT" >&2; exit 1; }
  git -C "$run/minio" apply "$here/minio-getconfig-race.patch"
  mkdir -p "$tools/bin"
  (cd "$run/minio" && CGO_ENABLED=0 GOTOOLCHAIN=local GOPATH="$tools/gopath" GOCACHE="$tools/gocache" \
    "$run/go/bin/go" build -trimpath -o "$minio.part" .)
  got="$(sha256sum "$minio.part" | cut -d ' ' -f 1)"
  rm -rf "$run/minio" "$run/go"
  [ "$got" = "$MINIO_SHA256" ] \
    || { rm -f "$minio.part"; echo "MinIO built from $MINIO_COMMIT with check/minio-getconfig-race.patch has sha256 $got, not $MINIO_SHA256" >&2; exit 1; }
  mv "$minio.part" "$minio"
fi

target="$tools/target-$FBX_CI_TARGET"
stamp="$tools/target-$FBX_CI_TARGET.sized"
if [ -d "$target" ] && { [ ! -f "$stamp" ] || [ -n "$(find "$stamp" -mmin +1440)" ]; }; then
  if [ "$(du -s --block-size=1G "$target" | cut -f1)" -gt 40 ]; then
    rm -rf "$target"
  fi
  touch "$stamp"
fi

if [ -n "${GITHUB_PATH:-}" ]; then
  printf '%s\n' "$run/uv-x86_64-unknown-linux-gnu" "$venv/bin" "$run/terraform" "$tools/bin" "$node_bin" >> "$GITHUB_PATH"
fi
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "CARGO_TARGET_DIR=$target" >> "$GITHUB_ENV"
  echo "MINIO_BIN=$minio" >> "$GITHUB_ENV"
fi
echo "PASS: uv $UV_VERSION from its checked tarball, Python $PYTHON_VERSION with hash-checked repo-doc and deploy tools, Terraform $TERRAFORM_VERSION from its checked zip, node v$NODE_VERSION from its checked tarball, MinIO $MINIO_COMMIT patched (sha256 $MINIO_SHA256), target $target"

#!/usr/bin/env bash
set -euo pipefail
usage="usage: check/postgres_ca.sh <image>"
image="${1:?$usage}"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v openssl >/dev/null || { echo "openssl is required to make the S3 test chain" >&2; exit 1; }
dir="$(mktemp -d)"
chmod 0755 "$dir"
trap 'rm -rf "$dir"' EXIT
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$dir/root.key" -out "$dir/root.pem" -days 2 -subj "/CN=fbx-s3-test-root" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -keyout "$dir/intermediate.key" -out "$dir/intermediate.csr" -subj "/CN=fbx-s3-test-intermediate" >/dev/null 2>&1
printf 'basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n' > "$dir/ca.ext"
openssl x509 -req -in "$dir/intermediate.csr" -CA "$dir/root.pem" -CAkey "$dir/root.key" -CAcreateserial -out "$dir/intermediate.pem" -days 2 -extfile "$dir/ca.ext" >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -keyout "$dir/leaf.key" -out "$dir/leaf.csr" -subj "/CN=s3.us-east-1.amazonaws.com" >/dev/null 2>&1
printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:s3.us-east-1.amazonaws.com\n' > "$dir/leaf.ext"
openssl x509 -req -in "$dir/leaf.csr" -CA "$dir/intermediate.pem" -CAkey "$dir/intermediate.key" -CAcreateserial -out "$dir/leaf.pem" -days 2 -extfile "$dir/leaf.ext" >/dev/null 2>&1
chmod 0644 "$dir"/*.pem
script="$(cat <<'EOS'
set -eu
bundle=/etc/ssl/certs/ca-certificates.crt
command -v update-ca-certificates >/dev/null || { echo "the image has no update-ca-certificates, so it cannot trust a Debian-installed root" >&2; exit 1; }
su postgres -s /bin/sh -c 'test -s /etc/ssl/certs/ca-certificates.crt' || { echo "postgres cannot read a non-empty system CA bundle at $bundle" >&2; exit 1; }
su postgres -s /bin/sh -c 'command -v openssl >/dev/null' || { echo "postgres cannot run openssl, the library pgBackRest verifies the S3 certificate with" >&2; exit 1; }
if su postgres -s /bin/sh -c 'openssl verify -untrusted /fixtures/intermediate.pem /fixtures/leaf.pem' >/dev/null 2>&1; then
  echo "the S3 test chain verifies before its root is installed, so this check proves nothing" >&2
  exit 1
fi
install -m 0644 /fixtures/root.pem /usr/local/share/ca-certificates/fbx-s3-test-root.crt
update-ca-certificates >/dev/null 2>&1
su postgres -s /bin/sh -c 'openssl verify -untrusted /fixtures/intermediate.pem /fixtures/leaf.pem' >/dev/null || {
  echo "postgres cannot verify the S3 test chain against the image's default trust path" >&2
  exit 1
}
echo "postgres verifies an S3 test chain through the image's default trust path"
EOS
)"
docker run --rm --network none -v "$dir:/fixtures:ro" --entrypoint sh "$image" -c "$script"

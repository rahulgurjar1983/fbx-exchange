#!/usr/bin/env bash
set -euo pipefail
usage="usage: check/postgres_ca.sh <image>"
image="${1:?$usage}"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
script="$(cat <<'EOS'
set -eu
bundle=/etc/ssl/certs/ca-certificates.crt
[ -s "$bundle" ] || { echo "the image has no non-empty system CA bundle at $bundle, so pgBackRest cannot verify the S3 certificate" >&2; exit 1; }
command -v openssl >/dev/null || { echo "the image has no openssl, the library pgBackRest verifies the S3 certificate with" >&2; exit 1; }
awk '/-----BEGIN CERTIFICATE-----/{n++} {print > ("/tmp/cert" n ".pem")}' "$bundle"
ok=0
for f in /tmp/cert*.pem; do
  [ -s "$f" ] || continue
  if openssl x509 -in "$f" -noout -checkend 0 >/dev/null 2>&1 && openssl verify -CAfile "$bundle" "$f" >/dev/null 2>&1; then ok=1; break; fi
done
[ "$ok" = 1 ] || { echo "openssl verifies no certificate chain to a root in $bundle" >&2; exit 1; }
echo "the image verifies a certificate chain to a root in $bundle"
EOS
)"
docker run --rm --network none --entrypoint sh "$image" -c "$script"

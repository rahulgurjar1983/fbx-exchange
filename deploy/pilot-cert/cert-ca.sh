#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in openssl sha256sum mktemp cut install; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/pilot-cert/cert-ca.sh init | sign server|custody|operator <csr> <certificate out> | ca server|custody|operator <out> | inventory <out>"
ca="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}/pilot-cert-ca"
roles="server custody operator"
server_ip=172.31.33.120

spki() { openssl pkey -pubin -in "$1" -outform DER | sha256sum | cut -d' ' -f1; }
cert_spki() {
  local pub
  pub="$(mktemp)"
  openssl x509 -in "$1" -noout -pubkey > "$pub"
  spki "$pub"
  rm -f "$pub"
}
role_ok() { case " $roles " in *" $1 "*) ;; *) echo "$usage" >&2; exit 2 ;; esac; }
owner_only_dir() {
  [ -d "$ca" ] && [ ! -L "$ca" ] && [ "$(stat -c %a "$ca")" = 700 ] && [ "$(stat -c %u "$ca")" = "$(id -u)" ] \
    || { echo "$ca is not an owner-only directory of this user; run init" >&2; exit 1; }
  local r
  for r in $roles; do
    [ -f "$ca/$r-ca.key" ] && [ "$(stat -c %a "$ca/$r-ca.key")" = 600 ] && [ -f "$ca/$r-ca.pem" ] \
      || { echo "$ca/$r-ca.key is missing or not 0600; run init" >&2; exit 1; }
  done
}
known_keys() {
  local f r
  for r in $roles; do cert_spki "$ca/$r-ca.pem"; done
  for f in "$ca"/issued/*.pem; do [ -e "$f" ] && cert_spki "$f"; done
  return 0
}

case "${1:-}" in
  init)
    [ "$#" = 1 ] || { echo "$usage" >&2; exit 2; }
    [ ! -e "$ca" ] || { echo "$ca exists; cert-ca.sh init never replaces a CA" >&2; exit 1; }
    install -d -m 0700 "$ca" "$ca/issued"
    for role in $roles; do
      openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$ca/$role-ca.key" 2>/dev/null
      chmod 0600 "$ca/$role-ca.key"
      openssl req -x509 -new -key "$ca/$role-ca.key" -sha256 -days 730 -subj "/CN=fbx-pilot-cert-$role-ca" \
        -addext "basicConstraints=critical,CA:TRUE,pathlen:0" -addext "keyUsage=critical,keyCertSign,cRLSign" \
        -addext "subjectKeyIdentifier=hash" -out "$ca/$role-ca.pem" 2>/dev/null
      chmod 0644 "$ca/$role-ca.pem"
      echo "spki_sha256 $role-ca $(cert_spki "$ca/$role-ca.pem")"
    done
    ;;
  sign)
    [ "$#" = 4 ] || { echo "$usage" >&2; exit 2; }
    role="$2" csr="$3" out="$4"
    role_ok "$role"
    owner_only_dir
    [ ! -e "$out" ] || { echo "$out exists; cert-ca.sh never replaces a certificate" >&2; exit 1; }
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    openssl req -in "$csr" -noout -verify >/dev/null 2>&1 || { echo "$csr is not a CSR with a valid signature" >&2; exit 1; }
    openssl req -in "$csr" -noout -pubkey > "$work/pub.pem"
    openssl pkey -pubin -in "$work/pub.pem" -noout -text 2>/dev/null | grep -qx 'NIST CURVE: P-256' \
      || { echo "$csr's key is not P-256" >&2; exit 1; }
    digest="$(spki "$work/pub.pem")"
    if known_keys | grep -qxF "$digest"; then echo "refused: $csr's key $digest is already a CA's or an issued leaf's" >&2; exit 1; fi
    case "$role" in
      server) issuer=server; printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" "extendedKeyUsage=serverAuth" \
        "subjectAltName=IP:$server_ip,IP:127.0.0.1" "subjectKeyIdentifier=hash" "authorityKeyIdentifier=keyid" > "$work/ext" ;;
      custody | operator) issuer="$role"; printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" "extendedKeyUsage=clientAuth" \
        "subjectKeyIdentifier=hash" "authorityKeyIdentifier=keyid" > "$work/ext" ;;
    esac
    serial="0x$(openssl rand -hex 16)"
    openssl x509 -req -in "$csr" -CA "$ca/$issuer-ca.pem" -CAkey "$ca/$issuer-ca.key" -set_serial "$serial" -days 365 -sha256 \
      -subj "/CN=fbx-pilot-cert-$role" -copy_extensions none -extfile "$work/ext" -out "$work/leaf.pem" 2>/dev/null
    openssl verify -x509_strict -purpose "$([ "$role" = server ] && echo sslserver || echo sslclient)" -CAfile "$ca/$issuer-ca.pem" "$work/leaf.pem" >/dev/null
    [ "$(cert_spki "$work/leaf.pem")" = "$digest" ] || { echo "the certificate's key is not the CSR's" >&2; exit 1; }
    install -m 0400 "$work/leaf.pem" "$ca/issued/$role-$digest.pem"
    install -m 0400 "$work/leaf.pem" "$out"
    echo "spki_sha256 $role $digest"
    ;;
  ca)
    [ "$#" = 3 ] || { echo "$usage" >&2; exit 2; }
    role_ok "$2"
    owner_only_dir
    [ ! -e "$3" ] || { echo "$3 exists; cert-ca.sh never replaces a file" >&2; exit 1; }
    install -m 0400 "$ca/$2-ca.pem" "$3"
    echo "spki_sha256 $2-ca $(cert_spki "$3")"
    ;;
  inventory)
    [ "$#" = 2 ] || { echo "$usage" >&2; exit 2; }
    owner_only_dir
    [ ! -e "$2" ] || { echo "$2 exists; cert-ca.sh never replaces a file" >&2; exit 1; }
    known_keys | sort -u | { printf '{"spki_sha256": ['; sep=""; while read -r d; do printf '%s"%s"' "$sep" "$d"; sep=", "; done; printf ']}\n'; } > "$2"
    echo "inventory $2"
    ;;
  *) echo "$usage" >&2; exit 2 ;;
esac

#!/usr/bin/env bash
set -euo pipefail
usage="usage: deploy/recovery/verify-approvals.sh <evidence file> <signature> <signature>: two signatures, each by its own key in deploy/recovery/allowed_signers"
for tool in ssh-keygen awk sed sort grep paste mktemp cat; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
[ "$#" = 3 ] || { echo "FAIL: $usage" >&2; exit 2; }
file="$1"
signers="$(cd "$(dirname "$0")" && pwd -P)/allowed_signers"
[ -f "$file" ] || { echo "FAIL: $file is not a file" >&2; exit 1; }
[ -f "$signers" ] || { echo "FAIL: $signers is missing" >&2; exit 1; }
bad="$(awk 'NF && !($2 ~ /(^|,)namespaces="fbx-recovery"(,|$)/ && $3 == "ssh-ed25519" && NF == 4) {print NR}' "$signers")"
[ -z "$bad" ] || { echo "FAIL: $signers line(s) $(echo "$bad" | paste -sd, -) are not '<principal> namespaces=\"fbx-recovery\"[,valid-before=...] ssh-ed25519 <key>'" >&2; exit 1; }
keys="$(awk 'NF {print $4}' "$signers")"
listed="$(grep -c . <<<"$keys" || true)"
[ "$listed" -ge 2 ] || { echo "FAIL: $signers lists $listed keys; the owner adds the two approvers' keys before any approval counts" >&2; exit 1; }
[ "$(sort -u <<<"$keys" | grep -c .)" = "$listed" ] || { echo "FAIL: a key is listed twice in $signers: one key is one approver" >&2; exit 1; }
[ "$(awk 'NF {print $1}' "$signers" | sort -u | grep -c .)" = "$listed" ] || { echo "FAIL: a principal is listed twice in $signers" >&2; exit 1; }
err="$(mktemp)"
trap 'rm -f "$err"' EXIT
seen=()
for sig in "$2" "$3"; do
  principal="$(ssh-keygen -Y find-principals -s "$sig" -f "$signers" 2>"$err")" || { echo "FAIL: $sig is by no key $signers lists, or by an expired one: $(cat "$err")" >&2; exit 1; }
  [ "$(grep -c . <<<"$principal")" = 1 ] || { echo "FAIL: $sig matches more than one principal: $principal" >&2; exit 1; }
  said="$(ssh-keygen -Y verify -f "$signers" -I "$principal" -n fbx-recovery -s "$sig" < "$file" 2>&1)" || { echo "FAIL: $sig does not verify $file for $principal: $said" >&2; exit 1; }
  fingerprint="$(sed -nE "s/^Good \"fbx-recovery\" signature for .+ with [A-Z0-9-]+ key (SHA256:[A-Za-z0-9+\/]+)$/\1/p" <<<"$said")"
  [ -n "$fingerprint" ] || { echo "FAIL: ssh-keygen did not name the key of $sig: $said" >&2; exit 1; }
  for earlier in "${seen[@]}"; do
    [ "${earlier#* }" != "$fingerprint" ] || { echo "FAIL: both signatures are by one key ($fingerprint, ${earlier%% *}); reopening needs two people" >&2; exit 1; }
  done
  seen+=("$principal $fingerprint")
done
echo "PASS: $file is approved by ${seen[0]%% *} (${seen[0]#* }) and ${seen[1]%% *} (${seen[1]#* })"

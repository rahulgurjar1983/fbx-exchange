#!/usr/bin/env bash
set -euo pipefail

[ "$#" = 3 ] || { echo "usage: $0 <url> <sha256> <file name>" >&2; exit 1; }
for t in curl sha256sum mktemp; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done
tools="${FBX_CI_TOOLS:?FBX_CI_TOOLS is required: the runner slot setup sets the tool home of the slot}"
url="$1" sha="$2" out="$tools/downloads/$3"
mkdir -p "$tools/downloads"
if [ -f "$out" ]; then
  echo "$sha  $out" | sha256sum -c --quiet - \
    || { rm -f "$out"; echo "$url does not have the pinned SHA-256" >&2; exit 1; }
else
  part="$(mktemp "$out.XXXXXX.part")"
  curl -sSfL --retry 40 --retry-all-errors --retry-delay 20 --retry-max-time 900 -o "$part" "$url" \
    || { rm -f "$part"; echo "could not download $url" >&2; exit 1; }
  echo "$sha  $part" | sha256sum -c --quiet - \
    || { rm -f "$part"; echo "$url does not have the pinned SHA-256" >&2; exit 1; }
  mv -f "$part" "$out"
fi
printf '%s\n' "$out"

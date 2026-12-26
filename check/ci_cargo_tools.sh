#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

[ "$#" -ge 2 ] || { echo "usage: $0 <pins file> <tool@version>..." >&2; exit 1; }
for t in tar sha256sum mktemp awk cp; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done
: "${FBX_CI_TOOLS:?FBX_CI_TOOLS is required: the runner slot setup sets the tool home of the slot}"
cargo_home="${CARGO_HOME:?CARGO_HOME is required: the runner slot setup sets the Cargo home of the slot}"
here="$(cd "$(dirname "$0")" && pwd)"
pins="$1"
shift
[ -f "$pins" ] || { echo "the pins file $pins is not there" >&2; exit 1; }
bin="$cargo_home/bin"
mkdir -p "$bin"
work=""
trap '[ -z "$work" ] || rm -rf "$work"' EXIT

installed=()
for want in "$@"; do
  tool="${want%%@*}"
  ver="${want#*@}"
  [[ "$tool" =~ ^cargo-[a-z0-9-]+$ ]] && [ "$tool@$ver" = "$want" ] && [ -n "$ver" ] \
    || { echo "'$want' is not tool@version for a cargo tool" >&2; exit 1; }
  line="$(awk -v t="$tool" -v v="$ver" '$1 == t && $2 == v' "$pins")"
  [ -n "$line" ] && [ "$(printf '%s\n' "$line" | wc -l)" = 1 ] \
    || { echo "$pins has no pin for $tool $ver" >&2; exit 1; }
  read -r _ _ sha url member says <<<"$line"
  [[ "$sha" =~ ^[0-9a-f]{64}$ ]] && [ -n "$url" ] && [ -n "$member" ] && [ -n "$says" ] \
    || { echo "the pin for $tool $ver in $pins is not: name version sha256 url member version-line" >&2; exit 1; }
  rm -f "$bin/$tool"
  archive="$("$here/ci_download.sh" "$url" "$sha" "$tool-$ver.tar.gz")"
  work="$(mktemp -d "$bin/.$tool.XXXXXX.part")"
  cp -- "$archive" "$work/archive.tar.gz"
  echo "$sha  $work/archive.tar.gz" | sha256sum -c --quiet - \
    || { echo "$archive changed after its check: it does not have the pinned SHA-256" >&2; exit 1; }
  mkdir "$work/unpacked"
  tar -xzf "$work/archive.tar.gz" -C "$work/unpacked" || { echo "could not unpack $archive" >&2; exit 1; }
  [ -f "$work/unpacked/$member" ] && [ -x "$work/unpacked/$member" ] || { echo "$archive has no executable $member" >&2; exit 1; }
  got="$("$work/unpacked/$member" "${tool#cargo-}" --version)" || { echo "$member ${tool#cargo-} --version failed" >&2; exit 1; }
  [ "$got" = "$says" ] || { echo "$tool from $archive says '$got', not '$says'" >&2; exit 1; }
  mv -f "$work/unpacked/$member" "$bin/$tool"
  rm -rf "$work"
  work=""
  installed+=("$tool $ver")
done
printf -v list '%s, ' "${installed[@]}"
echo "PASS: ${list%, } in $bin from their pinned, SHA-256 checked archives"

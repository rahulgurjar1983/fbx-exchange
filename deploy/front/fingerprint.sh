#!/bin/sh
set -eu
site="$1"
page="$site/index.html"
refs="$(grep -oE '(href|src)="/[^"?#]+"' "$page" | sed -E 's/^(href|src)="\/(.*)"$/\2/' | sort -u)"
[ -n "$refs" ] || { echo "index.html names no file of the site" >&2; exit 1; }
for ref in $refs; do
  [ -f "$site/$ref" ] || { echo "index.html names /$ref, which the site does not hold" >&2; exit 1; }
  sum="$(sha256sum "$site/$ref" | cut -d ' ' -f 1)"
  pattern="$(printf '%s' "$ref" | sed 's/[.]/[.]/g')"
  sed -i -E "s#((href|src)=\"/$pattern)\"#\\1?v=$sum\"#g" "$page"
done
if grep -qE '(href|src)="/[^"?#]+"' "$page"; then
  echo "index.html still names a file without ?v=" >&2
  exit 1
fi

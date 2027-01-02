#!/bin/sh
set -eu
set -f
IFS='
'
fail() {
  echo "fingerprint.sh: $*" >&2
  exit 1
}
site="$1"
page="$site/index.html"
[ -f "$page" ] || fail "$page does not exist"
unsafe="$(cd "$site" && find . -mindepth 1 ! -regex '\./[A-Za-z0-9._/-]+' -print)"
[ -z "$unsafe" ] || fail "a site file's name is outside [A-Za-z0-9._/-]: $unsafe"
files="$(cd "$site" && find . -type f -print | sed 's#^\./##' | sort)"
if grep -n -F '?v=' "$page" >&2; then
  fail "index.html already names a file with ?v=; the build fingerprints the source index.html once"
fi
attrs="$(grep -oiE "(^|[^A-Za-z0-9_:-])(href|src|srcset|poster|action|formaction|data|background|xlink:href)[[:space:]]*=[[:space:]]*(\"[^\"]*\"|'[^']*'|[^[:space:]>]*)" "$page" | sed -E 's/^[^A-Za-z]//')" || true
refs=""
for attr in $attrs; do
  if printf '%s\n' "$attr" | grep -qxE '(href|src)="/[A-Za-z0-9._/-]+"'; then
    ref="$(printf '%s\n' "$attr" | sed -E 's/^(href|src)="\/(.*)"$/\2/')"
    [ -f "$site/$ref" ] || fail "index.html names /$ref, which the site does not hold"
    refs="$refs$ref
"
  else
    fail "index.html has $attr, which is not href=\"/<file>\" or src=\"/<file>\", the only forms the build fingerprints"
  fi
done
[ -n "$refs" ] || fail "index.html names no file of the site"
if grep -n -iE 'url[[:space:]]*\(|@import' "$site/app.css" >&2; then
  fail "app.css loads a file (url() or @import), which the build does not fingerprint"
fi
if grep -n -E 'import[[:space:]]*\(|^[[:space:]]*import[[:space:]]|importScripts|Worker[[:space:]]*\(' "$site/app.js" >&2; then
  fail "app.js loads a file (import, importScripts or a Worker), which the build does not fingerprint"
fi
displayed='Read https://pilot\.fbatchex\.com/skill\.md and trade on FbatchEx'
scanned_css="$(cat "$site/app.css")"
scanned_js="$(sed "s#$displayed##g" "$site/app.js")"
rest="$(sed -E -e 's#(href|src)="/[A-Za-z0-9._/-]+"##g' \
  -e "\|^<code id=\"front-agent-text\">$displayed \(test money only\)\.</code>\$|d" "$page")"
for file in $files; do
  name="${file##*/}"
  for where in app.css app.js; do
    case "$where" in app.css) scanned="$scanned_css" ;; *) scanned="$scanned_js" ;; esac
    if printf '%s\n' "$scanned" | grep -n -F "$name" >&2; then
      fail "$where names $name, a file of the site the build does not fingerprint there"
    fi
  done
  if printf '%s\n' "$rest" | grep -n -F "$name" >&2; then
    fail "index.html names $name outside href=\"/<file>\" or src=\"/<file>\""
  fi
done
header="$site/header.html"
slot='<site-header></site-header>'
include_header() {
  part="$(mktemp)"
  cp "$header" "$part"
  if [ "$1" != "$page" ]; then
    rel="${1#"$site"/}"
    here="/${rel%index.html}"
    [ "$here" != "/docs/quickstart/" ] || here="/docs/"
    sed -i -E "s#<a href=\"$here\"( data-agent-link hidden)?>#<a href=\"$here\" aria-current=\"page\"\\1>#g" "$part"
    case "$rel" in
      terms/index.html)
        sed -i -e 's#<span class="pill-test" id="money" hidden></span>#<span class="pill-test" id="money">TEST MONEY</span>#' \
          -e 's# data-challenge-link hidden>#>#' -e 's# data-agent-link hidden>#>#' "$part"
        ;;
    esac
  fi
  sed -i -e "\|^$slot$|r $part" -e "\|^$slot$|d" "$1"
  rm "$part"
}

if [ -f "$header" ]; then
  pages=""
  for file in $files; do
    case "$file" in
      index.html|*/index.html)
        [ "$(grep -xcF "$slot" "$site/$file" || :)" = 1 ] || fail "$file needs one shared header"
        if [ "$file" != index.html ]; then
          pages="$pages$site/$file
"
        fi
        ;;
    esac
  done
  for file in $files; do
    case "$file" in
      *.css|*.js|*.svg)
        sum="$(sha256sum "$site/$file" | cut -d ' ' -f 1)"
        pattern="$(printf '%s' "$file" | sed 's/[.]/[.]/g')"
        sed -i -E "s#((href|src)=\"/$pattern)\"#\\1?v=$sum\"#g" "$header" $pages
        ;;
    esac
  done
  for html in $pages; do
    include_header "$html"
  done
elif grep -qxF "$slot" "$page"; then
  fail "header.html does not exist"
fi

for ref in $(printf '%s' "$refs" | sort -u); do
  sum="$(sha256sum "$site/$ref" | cut -d ' ' -f 1)"
  pattern="$(printf '%s' "$ref" | sed 's/[.]/[.]/g')"
  sed -i -E "s#((href|src)=\"/$pattern)\"#\\1?v=$sum\"#g" "$page"
done
if grep -n -E '(href|src)="/[A-Za-z0-9._/-]+"' "$page" >&2; then
  fail "index.html still names a file without ?v="
fi
if [ -f "$header" ]; then
  include_header "$page"
  rm "$header"
fi

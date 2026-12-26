#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
CI_DOWNLOAD_HARNESS=1
. "$here/ci_tools_download_selftest.sh"
play="$work/play-tools"
fetch() {
  FBX_CI_TOOLS="$play" python3 -I -c 'import sys; sys.path.insert(0, sys.argv[1]); import pilot_cert_play; print(pilot_cert_play.fetch(sys.argv[2], "tool.tar.gz"))' "$here" "$base/pair"
}
fetch >"$work/c.out" 2>"$work/c.err" &
c=$!
fetch >"$work/d.out" 2>"$work/d.err" &
d=$!
rc_c=0
rc_d=0
wait "$c" || rc_c=$?
wait "$d" || rc_d=$?
[ "$rc_c" = 0 ] && [ "$rc_d" = 0 ] \
  || { echo "FAIL: two cold downloads of one file at once by check/pilot_cert_play.py exited $rc_c and $rc_d: $(cat "$work/c.err" "$work/d.err")" >&2; exit 1; }
for x in c d; do
  [ "$(cat "$work/$x.out")" = "$play/downloads/tool.tar.gz" ] || { echo "FAIL: pilot_cert_play.py download $x gave '$(cat "$work/$x.out")', not the cached file" >&2; exit 1; }
done
[ "$(sha256sum "$play/downloads/tool.tar.gz" | cut -d ' ' -f 1)" = "$sha" ] || { echo "FAIL: the file pilot_cert_play.py cached after two downloads at once is not the served file" >&2; exit 1; }
[ "$(ls -A "$play/downloads")" = tool.tar.gz ] || { echo "FAIL: two pilot_cert_play.py downloads at once left more than the file: $(ls -A "$play/downloads")" >&2; exit 1; }

echo "PASS: two cold downloads of one file at once by check/pilot_cert_play.py end with the checked file and leave nothing else"

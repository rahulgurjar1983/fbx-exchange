#!/usr/bin/env bash
set -euo pipefail

for tool in python3 curl sha256sum head mktemp ls; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
server=""
finish() {
  if [ -n "$server" ]; then kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; fi
  rm -rf "$work"
}
trap finish EXIT

mkdir -p "$work/site"
head -c 4194304 /dev/urandom >"$work/site/tool.tar.gz"
sha="$(sha256sum "$work/site/tool.tar.gz" | cut -d ' ' -f 1)"
cat >"$work/serve.py" <<'PY'
import sys, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
body = open(sys.argv[1], "rb").read()
both = threading.Barrier(2)

class H(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/pair":
            both.wait(60)
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        for i in range(0, len(body), 65536):
            self.wfile.write(body[i:i + 65536])
            time.sleep(0.01)

server = ThreadingHTTPServer(("127.0.0.1", 0), H)
server.daemon_threads = True
with open(sys.argv[2], "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
PY
python3 -I "$work/serve.py" "$work/site/tool.tar.gz" "$work/port.part" &
server=$!
for _ in $(seq 1 100); do [ -s "$work/port.part" ] && break; sleep 0.05; done
[ -s "$work/port.part" ] || { echo "FAIL: the stand-in download server did not start" >&2; exit 1; }
base="http://127.0.0.1:$(cat "$work/port.part")"

tools="$work/tools"
FBX_CI_TOOLS="$tools" "$here/ci_download.sh" "$base/pair" "$sha" tool.tar.gz >"$work/a.out" 2>"$work/a.err" &
a=$!
FBX_CI_TOOLS="$tools" "$here/ci_download.sh" "$base/pair" "$sha" tool.tar.gz >"$work/b.out" 2>"$work/b.err" &
b=$!
rc_a=0
rc_b=0
wait "$a" || rc_a=$?
wait "$b" || rc_b=$?
[ "$rc_a" = 0 ] && [ "$rc_b" = 0 ] \
  || { echo "FAIL: two cold downloads of one file at once exited $rc_a and $rc_b: $(cat "$work/a.err" "$work/b.err")" >&2; exit 1; }
for x in a b; do
  [ "$(cat "$work/$x.out")" = "$tools/downloads/tool.tar.gz" ] || { echo "FAIL: download $x printed '$(cat "$work/$x.out")', not the cached file" >&2; exit 1; }
done
[ "$(sha256sum "$tools/downloads/tool.tar.gz" | cut -d ' ' -f 1)" = "$sha" ] || { echo "FAIL: the cached file after two downloads at once does not have the pinned SHA-256" >&2; exit 1; }
[ "$(ls -A "$tools/downloads")" = tool.tar.gz ] || { echo "FAIL: two downloads at once left more than the file: $(ls -A "$tools/downloads")" >&2; exit 1; }

rc=0
FBX_CI_TOOLS="$tools" "$here/ci_download.sh" "$base/file" "$(printf '0%.0s' $(seq 1 64))" other.tar.gz >/dev/null 2>"$work/bad.err" || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: a download with the wrong SHA-256 was taken" >&2; exit 1; }
[ ! -e "$tools/downloads/other.tar.gz" ] || { echo "FAIL: a download with the wrong SHA-256 stayed in the cache" >&2; exit 1; }
rc=0
env -u FBX_CI_TOOLS "$here/ci_download.sh" "$base/file" "$sha" tool.tar.gz >/dev/null 2>"$work/unset.err" || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: ci_download.sh ran with no FBX_CI_TOOLS, so it used a box-wide cache" >&2; exit 1; }
grep -qF FBX_CI_TOOLS "$work/unset.err" || { echo "FAIL: ci_download.sh refused without naming FBX_CI_TOOLS: $(cat "$work/unset.err")" >&2; exit 1; }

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

echo "PASS: two cold downloads of one file at once, by check/ci_download.sh and by check/pilot_cert_play.py, both end with the checked file and leave nothing else; a wrong SHA-256 or no slot tool home is refused"

#!/usr/bin/env bash
set -euo pipefail

for t in python3 curl seq; do
  command -v "$t" >/dev/null || { echo "FAIL: $t is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
check=""
finish() {
  if [ -n "$check" ]; then kill -9 "$check" 2>/dev/null || true; fi
  rm -rf "$work"
}
trap finish EXIT

cat >"$work/minio" <<'PY'
#!/usr/bin/env python3
import os, select, signal, socket, sys, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
host, port = sys.argv[sys.argv.index("--address") + 1].rsplit(":", 1)
mode, log = os.environ["FAKE_MINIO_MODE"], os.environ["FAKE_MINIO_LOG"]
lock = threading.Lock()
open_lists = [0]

def note(line):
    with lock:
        with open(log, "a") as f:
            f.write(line + "\n")

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, code):
        self.send_response(code)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        if self.path.startswith("/minio/health/live"):
            return self.reply(200)
        if self.path != "/":
            return self.reply(404)
        if mode == "list503":
            return self.reply(503)
        if mode == "listhang":
            with lock:
                open_lists[0] += 1
            try:
                while True:
                    r, _, _ = select.select([self.connection], [], [], 0.05)
                    if r and not self.connection.recv(1, socket.MSG_PEEK):
                        return
            finally:
                with lock:
                    open_lists[0] -= 1
        self.reply(200)

    def do_PUT(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        if self.headers.get("x-amz-bucket-object-lock-enabled") == "true":
            note("create")
        self.reply(200)

    def do_DELETE(self):
        self.reply(204)

def stop(*_):
    time.sleep(0.5)
    with lock:
        n = open_lists[0]
    note(f"stopped with {n} list requests open")
    os._exit(0)

signal.signal(signal.SIGTERM, stop)
if port != "0":
    sys.exit(f"stand-in MinIO: asked for port {port}; the race check must ask for port 0 and read the port MinIO logs, so no other process can take it in between")
server = ThreadingHTTPServer((host, 0), H)
server.daemon_threads = True
line = f"API: http://{host}:{server.server_address[1]} "
if mode == "split":
    print(line[:-4], end="", flush=True)
    time.sleep(float(os.environ["FAKE_MINIO_SPLIT_PAUSE"]))
    print(line[-4:], flush=True)
else:
    print(line, flush=True)
server.serve_forever()
PY
chmod +x "$work/minio"

creates() { grep -c '^create$' "$1" || true; }

descendants() {
  local p
  local -a kids
  for p in "$@"; do
    echo "$p"
    read -r -a kids < <(cat /proc/"$p"/task/*/children 2>/dev/null || true) || true
    [ "${#kids[@]}" = 0 ] || descendants "${kids[@]}"
  done
}

lists_fail() {
  : >"$work/503.log"
  if FAKE_MINIO_MODE=list503 FAKE_MINIO_LOG="$work/503.log" MINIO_BIN="$work/minio" \
    "$here/minio_lock_race.sh" >"$work/503.out" 2>&1; then
    tail -n 3 "$work/503.out" >&2
    echo "FAIL: the race check passed while every ListBuckets got 503" >&2
    return 1
  fi
  grep -q 'ListBuckets' "$work/503.out" || { tail -n 3 "$work/503.out" >&2; echo "FAIL: the race check did not say the listers failed" >&2; return 1; }
}

all_creates_ran() {
  mkdir -p "$work/stub"
  local real_seq got
  real_seq="$(command -v seq)"
  printf '#!/usr/bin/env bash\n[ "$*" = "1 1000" ] && exit 1\nexec %q "$@"\n' "$real_seq" >"$work/stub/seq"
  chmod +x "$work/stub/seq"
  : >"$work/seq.log"
  if PATH="$work/stub:$PATH" FAKE_MINIO_MODE=ok FAKE_MINIO_LOG="$work/seq.log" MINIO_BIN="$work/minio" \
    "$here/minio_lock_race.sh" >"$work/seq.out" 2>&1; then
    got="$(creates "$work/seq.log")"
    [ "$got" = 1000 ] || { tail -n 3 "$work/seq.out" >&2; echo "FAIL: the race check passed after $got lock-enabled creates, not 1000" >&2; return 1; }
  else
    tail -n 3 "$work/seq.out" >&2
    echo "FAIL: the race check failed against a stand-in that answers every call" >&2
    return 1
  fi
}

term_leaves_nothing() {
  local before after rc p kids forked=0
  local -a tree left
  before="$(find /dev/shm -maxdepth 1 -name 'fbx-minio-race.*' | sort)"
  : >"$work/hang.log"
  FAKE_MINIO_MODE=listhang FAKE_MINIO_LOG="$work/hang.log" MINIO_BIN="$work/minio" \
    "$here/minio_lock_race.sh" >"$work/hang.out" 2>&1 &
  check=$!
  for _ in $(seq 1 200); do [ "$(creates "$work/hang.log")" -ge 20 ] && break; sleep 0.05; done
  [ "$(creates "$work/hang.log")" -ge 20 ] || { tail -n 3 "$work/hang.out" >&2; echo "FAIL: the race check made no creates against the stand-in" >&2; return 1; }
  kids="$(cat "/proc/$check/task/$check/children")"
  for _ in $(seq 1 40); do [ "$(cat "/proc/$check/task/$check/children")" = "$kids" ] || forked=$((forked + 1)); sleep 0.01; done
  [ "$forked" = 0 ] || { echo "FAIL: the race check's own shell started processes in $forked of 40 samples while it creates buckets, so a TERM can meet bash inside a command substitution, where it exits 2, not 143" >&2; return 1; }
  mapfile -t tree < <(descendants "$check")
  kill -TERM "$check"
  rc=0
  wait "$check" || rc=$?
  check=""
  [ "$rc" = 143 ] || { tail -n 3 "$work/hang.out" >&2; echo "FAIL: the race check exited $rc after TERM, not 143" >&2; return 1; }
  grep -qx 'stopped with 0 list requests open' "$work/hang.log" \
    || { grep -v '^create$' "$work/hang.log" >&2; echo "FAIL: a lister's curl was still in flight when the race check stopped MinIO" >&2; return 1; }
  left=()
  for p in "${tree[@]}"; do [ -d "/proc/$p" ] && left+=("$p $(tr '\0' ' ' <"/proc/$p/cmdline")"); done
  [ "${#left[@]}" = 0 ] || { printf '%s\n' "${left[@]}" >&2; echo "FAIL: processes of the race check are left after TERM" >&2; return 1; }
  after="$(find /dev/shm -maxdepth 1 -name 'fbx-minio-race.*' | sort)"
  [ "$after" = "$before" ] || { echo "FAIL: the race check left data in /dev/shm: $(comm -13 <(echo "$before") <(echo "$after"))" >&2; return 1; }
}

split_line_read_whole() {
  local got
  : >"$work/split.log"
  if FAKE_MINIO_MODE=split FAKE_MINIO_SPLIT_PAUSE=3 FAKE_MINIO_LOG="$work/split.log" MINIO_BIN="$work/minio" \
    "$here/minio_lock_race.sh" >"$work/split.out" 2>&1; then
    got="$(creates "$work/split.log")"
    [ "$got" = 1000 ] || { tail -n 3 "$work/split.out" >&2; echo "FAIL: the race check passed after $got creates when MinIO wrote its API line in two parts" >&2; return 1; }
  else
    tail -n 3 "$work/split.out" >&2
    echo "FAIL: the race check failed when MinIO wrote its API line in two parts with a pause between: it read the port from the half-written line" >&2
    return 1
  fi
}

port_reader_reads_whole_lines() {
  local script="$1" reader log="$work/reader.log" got
  reader="$(sed -n '/^minio_api_port() {$/,/^}$/p' "$here/$script")"
  [ -n "$reader" ] || { echo "FAIL: $script has no minio_api_port reader, so it reads the port from whatever part of the API line is written" >&2; return 1; }
  got="$(
    eval "$reader"
    printf 'MinIO Object Storage Server\nAPI: http://127.0.0.1:456' >"$log"
    printf 'partial=%s\n' "$(minio_api_port "$log" || true)"
    printf '78 \n' >>"$log"
    printf 'whole=%s\n' "$(minio_api_port "$log" || true)"
    printf 'API: http://127.0.0.1:0 \nAPI: http://127.0.0.1:65536\n' >"$log"
    printf 'out-of-range=%s\n' "$(minio_api_port "$log" || true)"
    rm -f "$log"
    printf 'missing=%s\n' "$(minio_api_port "$log" 2>&1 || true)"
  )"
  [ "$got" = "$(printf 'partial=\nwhole=45678\nout-of-range=\nmissing=')" ] \
    || { echo "FAIL: $script's port reader answered: $(tr '\n' ' ' <<<"$got") (want no port from a half-written line, 45678 from the whole line, no port for 0 or 65536 or a missing log)" >&2; return 1; }
}

tests=(lists_fail all_creates_ran term_leaves_nothing split_line_read_whole "port_reader_reads_whole_lines minio_lock_race.sh" "port_reader_reads_whole_lines test_env.sh")
failed=0
for t in "${tests[@]}"; do
  read -r -a call <<<"$t"
  "${call[@]}" || failed=$((failed + 1))
done
[ "$failed" = 0 ] || { echo "FAIL: $failed of ${#tests[@]} race check self-tests failed" >&2; exit 1; }

echo "PASS: the race check fails when every list fails, passes only after 1000 creates, after TERM ends its listers' requests before MinIO and leaves nothing, and reaches MinIO when its API line is written in two parts; the port readers of minio_lock_race.sh and test_env.sh take a port only from a whole line, in range"

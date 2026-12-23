#!/usr/bin/env bash
set -euo pipefail

for tool in python3 curl sha256sum tar head mktemp find awk timeout; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
mode="${1:-stand-in}"
case "$mode" in stand-in | real) ;; *) echo "usage: $0 [stand-in|real]" >&2; exit 1 ;; esac
here="$(cd "$(dirname "$0")" && pwd -P)"
script="$here/ci_cargo_tools.sh"
repo_pins="$here/ci_cargo_tools.pins"
[ -x "$script" ] || { echo "FAIL: $script is not there or not executable" >&2; exit 1; }
[ -f "$repo_pins" ] || { echo "FAIL: $repo_pins is not there" >&2; exit 1; }
work="$(mktemp -d)"
server=""
finish() {
  if [ -n "$server" ]; then kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; fi
  rm -rf "$work"
}
trap finish EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

no_parts() {
  local left
  left="$(find "$@" -name '*.part*' 2>/dev/null)"
  [ -z "$left" ] || fail "$2 left partial files behind: $left"
}

mkdir -p "$work/offline"
cat >"$work/offline/curl" <<SH
#!/bin/sh
echo "\$@" >>"$work/curl-calls"
exit 7
SH
chmod 755 "$work/offline/curl"
offline_path="$work/offline:$PATH"

while read -r name ver sha url member says; do
  [[ "$name" =~ ^cargo-[a-z0-9-]+$ ]] || fail "the pin '$name' in $repo_pins is not a cargo tool name"
  [[ "$ver" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "$name's pinned version '$ver' is not exact"
  [[ "$sha" =~ ^[0-9a-f]{64}$ ]] || fail "$name $ver's SHA-256 '$sha' is not 64 hex digits"
  [[ "$url" == https://github.com/*/releases/download/* ]] || fail "$name $ver is not fetched from a GitHub release: $url"
  [[ "$url" == *"$ver"* ]] || fail "$name $ver's URL does not name its version: $url"
  [ -n "$member" ] && [ "${says##* }" = "$ver" ] || fail "$name $ver has no archive member or version line: '$member' '$says'"
done <"$repo_pins"
[ -s "$repo_pins" ] || fail "$repo_pins pins nothing"

if [ "$mode" = real ]; then
  mapfile -t wanted < <(awk '{print $1 "@" $2}' "$repo_pins")
  tools="$work/real-tools"
  home="$work/real-cargo"
  start=$SECONDS
  FBX_CI_TOOLS="$tools" CARGO_HOME="$home" "$script" "$repo_pins" "${wanted[@]}" || fail "the real cold install of ${wanted[*]} failed"
  cold=$((SECONDS - start))
  while read -r name ver sha url member says; do
    [ "$(sha256sum "$tools/downloads/$name-$ver.tar.gz" | cut -d ' ' -f 1)" = "$sha" ] || fail "the cached $name $ver archive does not have the pinned SHA-256"
    [ "$("$home/bin/$name" "${name#cargo-}" --version)" = "$says" ] || fail "$home/bin/$name does not say '$says'"
    echo "real: $name $ver sha256 $sha, says '$says'"
  done <"$repo_pins"
  rm -f "$home/bin/"cargo-*
  start=$SECONDS
  PATH="$offline_path" FBX_CI_TOOLS="$tools" CARGO_HOME="$home" "$script" "$repo_pins" "${wanted[@]}" || fail "the real warm install of ${wanted[*]} failed"
  warm=$((SECONDS - start))
  [ ! -e "$work/curl-calls" ] || fail "the real warm install called curl: $(cat "$work/curl-calls")"
  while read -r name ver _ _ _ says; do
    [ "$("$home/bin/$name" "${name#cargo-}" --version)" = "$says" ] || fail "after the warm install $home/bin/$name does not say '$says'"
  done <"$repo_pins"
  no_parts "$tools" "$home"
  echo "PASS: real: ${wanted[*]} fetched once from their releases with the pinned SHA-256 (${cold} s), then installed again from the cache with curl never called (${warm} s)"
  exit 0
fi

fake_tool() {
  local dir="$1" member="$2" sub="$3" line="$4" also="${5:-}"
  mkdir -p "$(dirname "$work/build/$dir/$member")"
  cat >"$work/build/$dir/$member" <<SH
#!/bin/sh
[ "\$1 \$2" = "$sub --version" ] || { echo "expected '$sub --version', got '\$*'" >&2; exit 2; }
$also
echo "$line"
SH
  chmod 755 "$work/build/$dir/$member"
  head -c 4194304 /dev/urandom >"$work/build/$dir/padding"
  tar -czf "$work/site/$dir.tar.gz" -C "$work/build/$dir" .
  sha256sum "$work/site/$dir.tar.gz" | cut -d ' ' -f 1
}

mkdir -p "$work/site" "$work/build"
fake_sha="$(fake_tool fake cargo-fake-1.2.3-x86_64/cargo-fake fake "cargo-fake 1.2.3")"
flat_sha="$(fake_tool flat cargo-flat flat "cargo-flat 0.1.0")"
liar_sha="$(fake_tool liar cargo-liar-2.0.0/cargo-liar liar "cargo-liar 1.9.9")"
race_sha="$(fake_tool race cargo-race-1.0.0/cargo-race race "cargo-race 1.0.0")"
fake_tool race-bad cargo-race-1.0.0/cargo-race race "cargo-race 1.0.0" "touch '$work/hostile-ran'" >/dev/null
crash_sha="$(fake_tool crash cargo-crash crash "cargo-crash 0.1.0")"
swap_sha="$(fake_tool swap cargo-swap-1.0.0/cargo-swap swap "cargo-swap 1.0.0")"
fake_tool swap-bad cargo-swap-1.0.0/cargo-swap swap "cargo-swap 1.0.0" "touch '$work/hostile-ran'" >/dev/null
swap_member_sha="$(sha256sum "$work/build/swap/cargo-swap-1.0.0/cargo-swap" | cut -d ' ' -f 1)"
race_member_sha="$(sha256sum "$work/build/race/cargo-race-1.0.0/cargo-race" | cut -d ' ' -f 1)"

cat >"$work/serve.py" <<'PY'
import os, sys, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
site = sys.argv[1]
both = threading.Barrier(2)
served = {}
lock = threading.Lock()

class H(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        parts = self.path.strip("/").split("/")
        if parts[0] == "pair":
            both.wait(60)
        name = parts[-1]
        if parts[0] == "once":
            with lock:
                served[name] = served.get(name, 0) + 1
                if served[name] > 1:
                    name = name.replace(".tar.gz", "-bad.tar.gz")
        path = os.path.join(site, name)
        if not os.path.isfile(path):
            self.send_response(404)
            self.end_headers()
            return
        body = open(path, "rb").read()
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
python3 -I "$work/serve.py" "$work/site" "$work/port.part" &
server=$!
for _ in $(seq 1 100); do [ -s "$work/port.part" ] && break; sleep 0.05; done
[ -s "$work/port.part" ] || fail "the stand-in download server did not start"
base="http://127.0.0.1:$(cat "$work/port.part")"

pins="$work/pins"
cat >"$pins" <<EOF
cargo-fake 1.2.3 $fake_sha $base/pair/fake.tar.gz cargo-fake-1.2.3-x86_64/cargo-fake cargo-fake 1.2.3
cargo-flat 0.1.0 $flat_sha $base/pair/flat.tar.gz cargo-flat cargo-flat 0.1.0
cargo-liar 2.0.0 $liar_sha $base/file/liar.tar.gz cargo-liar-2.0.0/cargo-liar cargo-liar 2.0.0
cargo-wrong 0.0.1 $(printf '0%.0s' $(seq 1 64)) $base/file/flat.tar.gz cargo-flat cargo-flat 0.1.0
cargo-race 1.0.0 $race_sha $base/once/race.tar.gz cargo-race-1.0.0/cargo-race cargo-race 1.0.0
cargo-swap 1.0.0 $swap_sha $base/file/swap.tar.gz cargo-swap-1.0.0/cargo-swap cargo-swap 1.0.0
cargo-crash 0.1.0 $crash_sha $base/file/crash.tar.gz cargo-crash cargo-crash 0.1.0
EOF

tools="$work/tools"
home="$work/cargo"
mkdir -p "$home/bin"
printf '#!/bin/sh\necho "cargo-fake 0.0.9"\n' >"$home/bin/cargo-fake"
chmod 755 "$home/bin/cargo-fake"
install() {
  FBX_CI_TOOLS="$tools" CARGO_HOME="$home" "$script" "$@"
}

paired() {
  FBX_CI_TOOLS="$tools" CARGO_HOME="$home" timeout 120 "$script" "$@"
}
paired "$pins" cargo-fake@1.2.3 cargo-flat@0.1.0 >"$work/a.out" 2>"$work/a.err" &
a=$!
paired "$pins" cargo-fake@1.2.3 cargo-flat@0.1.0 >"$work/b.out" 2>"$work/b.err" &
b=$!
rc_a=0
rc_b=0
wait "$a" || rc_a=$?
wait "$b" || rc_b=$?
[ "$rc_a" = 0 ] && [ "$rc_b" = 0 ] || fail "two cold installs at once on one tool and Cargo home exited $rc_a and $rc_b: $(cat "$work/a.err" "$work/b.err")"
[ "$("$home/bin/cargo-fake" fake --version)" = "cargo-fake 1.2.3" ] || fail "after two installs at once cargo-fake is not the pinned 1.2.3"
[ "$("$home/bin/cargo-flat" flat --version)" = "cargo-flat 0.1.0" ] || fail "after two installs at once cargo-flat is not the pinned 0.1.0"
[ "$(sha256sum "$tools/downloads/cargo-fake-1.2.3.tar.gz" | cut -d ' ' -f 1)" = "$fake_sha" ] || fail "the cached cargo-fake archive does not have the pinned SHA-256"
[ "$(ls -A "$tools/downloads" | sort | tr '\n' ' ')" = "cargo-fake-1.2.3.tar.gz cargo-flat-0.1.0.tar.gz " ] || fail "two installs at once left more than the two archives: $(ls -A "$tools/downloads")"
[ "$(ls -A "$home/bin" | sort | tr '\n' ' ')" = "cargo-fake cargo-flat " ] || fail "two installs at once left more than the two tools in the Cargo home: $(ls -A "$home/bin")"
no_parts "$tools" "$home"
echo "ok: two cold installs at once leave the two checked archives and the two pinned tools, replacing a stale cargo-fake"

rc=0
install "$pins" cargo-wrong@0.0.1 >/dev/null 2>"$work/wrong.err" || rc=$?
[ "$rc" != 0 ] || fail "an archive with another SHA-256 than its pin was installed"
grep -qF "SHA-256" "$work/wrong.err" || fail "the wrong SHA-256 was refused without saying so: $(cat "$work/wrong.err")"
[ ! -e "$tools/downloads/cargo-wrong-0.0.1.tar.gz" ] || fail "an archive with the wrong SHA-256 stayed in the cache"
[ ! -e "$home/bin/cargo-wrong" ] || fail "a tool from an archive with the wrong SHA-256 is in the Cargo home"
no_parts "$tools" "$home"
echo "ok: a pin with a wrong SHA-256 fails and leaves no archive and no tool"

rc=0
install "$pins" cargo-liar@2.0.0 >/dev/null 2>"$work/liar.err" || rc=$?
[ "$rc" != 0 ] || fail "a tool that says another version than its pin was installed"
grep -qF "cargo-liar 1.9.9" "$work/liar.err" || fail "the other version was refused without naming it: $(cat "$work/liar.err")"
[ ! -e "$home/bin/cargo-liar" ] || fail "a tool that says another version is in the Cargo home"
no_parts "$tools" "$home"
echo "ok: a tool that says another version is refused and not installed"

sig="$work/sig"
hooks="$work/hooks"
mkdir -p "$sig" "$hooks"
template="$(cat <<'SH'
#!/bin/sh
SIG='@SIG@'
hold() {
  i=0
  while [ ! -e "$SIG/$1" ] && [ "$i" -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
}
@BEFORE@
rc=0
'@REAL@' "$@" || rc=$?
@AFTER@
exit "$rc"
SH
)"
for t in curl sha256sum tar cp; do
  after=":"
  case "$t" in
    curl) before='if [ "${RACE_ROLE:-}" = B ]; then touch "$SIG/B-in-curl"; hold A-at-tar; fi' ;;
    sha256sum) before='if [ "${RACE_ROLE:-}" = B ]; then if [ ! -e "$SIG/B-checking" ]; then touch "$SIG/B-checking"; hold A-done-tar; fi; fi' ;;
    tar)
      before='if [ "${RACE_ROLE:-}" = A ]; then touch "$SIG/A-at-tar"; hold B-checking; fi; if [ "${RACE_ROLE:-}" = D ]; then touch "$SIG/D-at-tar"; hold swapped-late; fi'
      after='if [ "${RACE_ROLE:-}" = A ]; then touch "$SIG/A-done-tar"; fi'
      ;;
    cp) before='if [ "${RACE_ROLE:-}" = C ]; then touch "$SIG/C-at-cp"; hold swapped; fi' ;;
  esac
  hook="${template//@SIG@/$sig}"
  hook="${hook//@REAL@/$(command -v "$t")}"
  hook="${hook//@BEFORE@/$before}"
  printf '%s\n' "${hook//@AFTER@/$after}" >"$hooks/$t"
  chmod 755 "$hooks/$t"
done
waitfor() {
  local i=0
  while [ ! -e "$sig/$1" ] && [ "$i" -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
  [ -e "$sig/$1" ] || fail "$2"
}

rtools="$work/race-tools"
rhome="$work/race-cargo"
FBX_CI_TOOLS="$rtools" CARGO_HOME="$rhome" RACE_ROLE=B PATH="$hooks:$PATH" timeout 120 "$script" "$pins" cargo-race@1.0.0 >"$work/rb.out" 2>"$work/rb.err" &
rb=$!
waitfor B-in-curl "install B never reached its download"
FBX_CI_TOOLS="$rtools" CARGO_HOME="$rhome" RACE_ROLE=A PATH="$hooks:$PATH" timeout 120 "$script" "$pins" cargo-race@1.0.0 >"$work/ra.out" 2>"$work/ra.err" &
ra=$!
rc_ra=0
rc_rb=0
wait "$ra" || rc_ra=$?
wait "$rb" || rc_rb=$?
[ ! -e "$work/hostile-ran" ] || fail "install A ran the other body B downloaded for the same URL"
[ "$rc_ra" = 0 ] || fail "install A, which downloaded and checked the pinned archive first, exited $rc_ra once B downloaded another body: $(cat "$work/ra.err")"
[ "$(sha256sum "$rhome/bin/cargo-race" | cut -d ' ' -f 1)" = "$race_member_sha" ] || fail "install A put another cargo-race than the pinned archive's in the Cargo home"
[ "$rc_rb" != 0 ] || fail "install B took a body with another SHA-256 than the pin"
[ -f "$rtools/downloads/cargo-race-1.0.0.tar.gz" ] && [ "$(sha256sum "$rtools/downloads/cargo-race-1.0.0.tar.gz" | cut -d ' ' -f 1)" = "$race_sha" ] \
  || fail "after B's body with another SHA-256 was refused the cache does not hold the pinned archive: B put unchecked bytes at the cache path"
no_parts "$rtools" "$rhome"
echo "ok: A checks the pinned archive, B downloads another body for the same URL while A unpacks, and A installs only the pinned bytes; the cache never holds B's body"

stools="$work/swap-tools"
shome="$work/swap-cargo"
FBX_CI_TOOLS="$stools" CARGO_HOME="$shome" RACE_ROLE=C PATH="$hooks:$PATH" timeout 120 "$script" "$pins" cargo-swap@1.0.0 >/dev/null 2>"$work/rc.err" &
rcp=$!
waitfor C-at-cp "the install never copied the checked archive into its own folder before unpacking it"
cp "$work/site/swap-bad.tar.gz" "$stools/downloads/cargo-swap-1.0.0.tar.gz.swap"
mv -f "$stools/downloads/cargo-swap-1.0.0.tar.gz.swap" "$stools/downloads/cargo-swap-1.0.0.tar.gz"
touch "$sig/swapped"
rc=0
wait "$rcp" || rc=$?
[ ! -e "$work/hostile-ran" ] || fail "an install ran an archive that was swapped at the cache path after it was checked"
[ "$rc" != 0 ] || fail "an install whose cached archive was swapped after the check succeeded"
[ ! -e "$shome/bin/cargo-swap" ] || fail "an install whose cached archive was swapped after the check left a cargo-swap in the Cargo home"
grep -qF "SHA-256" "$work/rc.err" || fail "the swapped archive was refused without naming the SHA-256: $(cat "$work/rc.err")"
no_parts "$stools" "$shome"
echo "ok: an archive swapped at the cache path between the check and the copy is refused and nothing is installed"

ltools="$work/late-tools"
lhome="$work/late-cargo"
FBX_CI_TOOLS="$ltools" CARGO_HOME="$lhome" RACE_ROLE=D PATH="$hooks:$PATH" timeout 120 "$script" "$pins" cargo-swap@1.0.0 >/dev/null 2>"$work/rd.err" &
rdp=$!
waitfor D-at-tar "the install never reached its unpack"
cp "$work/site/swap-bad.tar.gz" "$ltools/downloads/cargo-swap-1.0.0.tar.gz.swap"
mv -f "$ltools/downloads/cargo-swap-1.0.0.tar.gz.swap" "$ltools/downloads/cargo-swap-1.0.0.tar.gz"
touch "$sig/swapped-late"
rc=0
wait "$rdp" || rc=$?
[ ! -e "$work/hostile-ran" ] || fail "an install unpacked an archive swapped at the cache path after it copied and checked its own"
[ "$rc" = 0 ] || fail "an install whose cache path was swapped after it copied and checked the archive exited $rc: $(cat "$work/rd.err")"
[ "$(sha256sum "$lhome/bin/cargo-swap" | cut -d ' ' -f 1)" = "$swap_member_sha" ] || fail "an install put another cargo-swap than the pinned archive's in the Cargo home"
no_parts "$ltools" "$lhome"
echo "ok: an archive swapped at the cache path after the install copied and checked it does not reach the install: it unpacks its own checked copy"

ctools="$work/crash-tools"
chome="$work/crash-cargo"
mkdir -p "$ctools/downloads"
cp "$work/site/crash.tar.gz" "$ctools/downloads/cargo-crash-0.1.0.tar.gz"
printf 'x' >>"$ctools/downloads/cargo-crash-0.1.0.tar.gz"
rc=0
FBX_CI_TOOLS="$ctools" CARGO_HOME="$chome" "$script" "$pins" cargo-crash@0.1.0 >/dev/null 2>"$work/crash.err" || rc=$?
[ "$rc" != 0 ] || fail "a corrupt archive an earlier crashed run left at the cache path was installed"
[ ! -e "$chome/bin/cargo-crash" ] || fail "a corrupt cached archive left a cargo-crash in the Cargo home"
[ ! -e "$ctools/downloads/cargo-crash-0.1.0.tar.gz" ] || fail "a corrupt cached archive stayed at the cache path"
rc=0
FBX_CI_TOOLS="$ctools" CARGO_HOME="$chome" "$script" "$pins" cargo-crash@0.1.0 >/dev/null 2>"$work/crash2.err" || rc=$?
[ "$rc" = 0 ] || fail "the run after a corrupt cached archive was removed exited $rc: $(cat "$work/crash2.err")"
[ "$("$chome/bin/cargo-crash" crash --version)" = "cargo-crash 0.1.0" ] || fail "the run after a corrupt cached archive was removed did not install the pinned cargo-crash"
no_parts "$ctools" "$chome"
echo "ok: a corrupt archive at the cache path from a crashed run fails hard and is removed; the next run fetches and installs the pinned bytes"

kill "$server"
wait "$server" 2>/dev/null || true
server=""

rm -f "$home/bin/cargo-fake" "$home/bin/cargo-flat"
rc=0
PATH="$offline_path" install "$pins" cargo-fake@1.2.3 cargo-flat@0.1.0 >"$work/warm.out" 2>"$work/warm.err" || rc=$?
[ "$rc" = 0 ] || fail "a warm install with no download server and no working curl exited $rc: $(cat "$work/warm.err")"
[ ! -e "$work/curl-calls" ] || fail "a warm install called curl: $(cat "$work/curl-calls")"
[ "$("$home/bin/cargo-fake" fake --version)" = "cargo-fake 1.2.3" ] || fail "a warm install did not put the pinned cargo-fake in the Cargo home"
[ "$("$home/bin/cargo-flat" flat --version)" = "cargo-flat 0.1.0" ] || fail "a warm install did not put the pinned cargo-flat in the Cargo home"
echo "ok: a warm install needs no network: the download server is gone and curl is never called"

printf 'x' >>"$tools/downloads/cargo-fake-1.2.3.tar.gz"
rc=0
PATH="$offline_path" install "$pins" cargo-fake@1.2.3 >/dev/null 2>"$work/rot.err" || rc=$?
[ "$rc" != 0 ] || fail "a cached archive with other bytes was installed"
[ ! -e "$tools/downloads/cargo-fake-1.2.3.tar.gz" ] || fail "a cached archive with other bytes stayed in the cache"
[ ! -e "$home/bin/cargo-fake" ] || fail "after a cached archive with other bytes was refused, a cargo-fake is still in the Cargo home"
[ ! -e "$work/curl-calls" ] || fail "refusing a cached archive with other bytes called curl: $(cat "$work/curl-calls")"
no_parts "$tools" "$home"
echo "ok: a cached archive with other bytes is refused and removed, and the earlier copy of the tool is gone"

for refused in "cargo-fake@9.9.9:no pin" "cargo-fake:tool@version" "@1.2.3:tool@version"; do
  arg="${refused%%:*}"
  why="${refused#*:}"
  rc=0
  PATH="$offline_path" install "$pins" "$arg" >/dev/null 2>"$work/refused.err" || rc=$?
  [ "$rc" != 0 ] || fail "'$arg' was taken"
  grep -qF "$why" "$work/refused.err" || fail "'$arg' was refused without saying '$why': $(cat "$work/refused.err")"
done
rc=0
PATH="$offline_path" install "$pins" >/dev/null 2>&1 || rc=$?
[ "$rc" != 0 ] || fail "a call naming no tool was taken"
rc=0
PATH="$offline_path" install "$work/no-such-pins" cargo-flat@0.1.0 >/dev/null 2>&1 || rc=$?
[ "$rc" != 0 ] || fail "a missing pins file was taken"
for unset in CARGO_HOME FBX_CI_TOOLS; do
  rc=0
  PATH="$offline_path" FBX_CI_TOOLS="$tools" CARGO_HOME="$home" env -u "$unset" "$script" "$pins" cargo-flat@0.1.0 >/dev/null 2>"$work/unset.err" || rc=$?
  [ "$rc" != 0 ] || fail "ci_cargo_tools.sh ran with no $unset"
  grep -qF "$unset" "$work/unset.err" || fail "ci_cargo_tools.sh refused without naming $unset: $(cat "$work/unset.err")"
done
[ ! -e "$work/curl-calls" ] || fail "a refused call reached curl: $(cat "$work/curl-calls")"
echo "ok: an unpinned version, a bare name, no tool, no pins file, no CARGO_HOME and no FBX_CI_TOOLS are refused"

echo "PASS: check/ci_cargo_tools.sh installs only pinned cargo tools from check/ci_download.sh's cache: two cold installs at once, a wrong SHA-256, a wrong version, a download race on one URL, an archive swapped after its check, a crashed run's corrupt archive, a warm install with no network, a changed cached archive and bad calls"

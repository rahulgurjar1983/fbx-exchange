#!/usr/bin/env bash
set -euo pipefail

for t in sha256sum mktemp; do
  command -v "$t" >/dev/null || { echo "FAIL: $t is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
[ -f "$here/minio-getconfig-race.patch" ] || { echo "FAIL: $here/minio-getconfig-race.patch is missing" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/stub"
cat >"$work/stub/git" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
echo "git $*" >>"$STUB_LOG"
if [ "$1" = clone ]; then mkdir -p "${*: -1}"; exit 0; fi
if [ "$1" = -C ] && [ "$3" = rev-parse ]; then echo "$STUB_HEAD"; exit 0; fi
if [ "$1" = -C ] && [ "$3" = apply ]; then [ -f "$4" ] || exit 1; touch "$2/.patched"; exit 0; fi
exit 1
SH
cat >"$work/stub/go" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
if [ "$1" = version ]; then echo "go version $STUB_GO linux/amd64"; exit 0; fi
[ "$1" = build ] || exit 1
echo "go build GOFLAGS=[${GOFLAGS-unset}] GOEXPERIMENT=[${GOEXPERIMENT-unset}] CGO_ENABLED=[${CGO_ENABLED-unset}] GOOS=[${GOOS-unset}] GOARCH=[${GOARCH-unset}] GOAMD64=[${GOAMD64-unset}] GOTOOLCHAIN=[${GOTOOLCHAIN-unset}] args=[$*] patched=[$([ -e .patched ] && echo yes || echo no)]" >>"$STUB_LOG"
out=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = -o ]; then out="$2"; shift; fi
  shift
done
[ -n "$out" ] || exit 1
if [ -e .patched ]; then printf '%s' "$STUB_PATCHED_BYTES" >"$out"; else printf '%s' "$STUB_PLAIN_BYTES" >"$out"; fi
chmod +x "$out"
SH
chmod +x "$work/stub/git" "$work/stub/go"

export STUB_PATCHED_BYTES="patched minio" STUB_PLAIN_BYTES="plain minio" STUB_GO=go1.24.13 STUB_HEAD=c0ffee
pin="$(printf '%s' "$STUB_PATCHED_BYTES" | sha256sum | cut -d ' ' -f 1)"
pinned_path="minio/${pin:0:16}/minio"

run_build() {
  local name="$1"
  shift
  mkdir -p "$work/$name"
  STUB_LOG="$work/$name/log" PATH="$work/stub:$PATH" FBX_CI_TOOLS="$work/$name/tools" \
    MINIO_RELEASE=RELEASE.test MINIO_COMMIT=c0ffee MINIO_SHA256="$pin" GO_VERSION=1.24.13 \
    GOFLAGS=-race GOEXPERIMENT=boringcrypto GOAMD64=v3 "$@" "$here/ci_minio_build.sh" "${CASE_ARGS[@]}" \
    >"$work/$name/out" 2>"$work/$name/err"
}

failed=0
bad() { echo "FAIL: $*" >&2; failed=$((failed + 1)); }

mkdir -p "$work/fresh/tools/bin"
printf '%s' "$STUB_PATCHED_BYTES" >"$work/fresh/tools/bin/minio"
chmod +x "$work/fresh/tools/bin/minio"
CASE_ARGS=(cached)
rc=0
run_build fresh env || rc=$?
[ "$rc" = 3 ] || bad "cached with only an older branch's bin/minio exited $rc, not 3 (build needed)"
CASE_ARGS=(build "$work/stub/go")
rc=0
run_build fresh env || rc=$?
if [ "$rc" = 0 ]; then
  [ "$(tail -n 1 "$work/fresh/out")" = "$work/fresh/tools/$pinned_path" ] || bad "build printed $(tail -n 1 "$work/fresh/out"), not the pinned path"
  [ "$(sha256sum <"$work/fresh/tools/$pinned_path" | cut -d ' ' -f 1)" = "$pin" ] || bad "the pinned path does not hold the pinned build"
  grep -q "^git -C .* apply $here/minio-getconfig-race.patch\$" "$work/fresh/log" || bad "the build did not apply minio-getconfig-race.patch"
  grep -q 'GOFLAGS=\[\] GOEXPERIMENT=\[\] CGO_ENABLED=\[0\] GOOS=\[linux\] GOARCH=\[amd64\] GOAMD64=\[v1\] GOTOOLCHAIN=\[local\] args=\[build -trimpath ' "$work/fresh/log" \
    || bad "the build did not set its own Go settings: $(grep '^go build' "$work/fresh/log")"
  [ "$(cat "$work/fresh/tools/bin/minio")" = "$STUB_PATCHED_BYTES" ] || bad "the build touched the older branch's bin/minio"
  CASE_ARGS=(cached)
  rc=0
  run_build fresh env || rc=$?
  if ! { [ "$rc" = 0 ] && [ "$(tail -n 1 "$work/fresh/out")" = "$work/fresh/tools/$pinned_path" ]; }; then bad "cached after a build exited $rc and printed $(tail -n 1 "$work/fresh/out")"; fi
else
  bad "a build with good stand-ins exited $rc: $(cat "$work/fresh/err")"
fi

mkdir -p "$work/stale/tools/${pinned_path%/minio}"
printf 'old bytes' >"$work/stale/tools/$pinned_path"
chmod +x "$work/stale/tools/$pinned_path"
CASE_ARGS=(cached)
rc=0
run_build stale env || rc=$?
[ "$rc" = 3 ] || bad "cached with a non-matching file at the pinned path exited $rc, not 3"

CASE_ARGS=(build "$work/stub/go")
rc=0
run_build oldgo env STUB_GO=go1.24.12 || rc=$?
if ! { [ "$rc" != 0 ] && grep -q 'go1.24.12' "$work/oldgo/err"; }; then bad "a go1.24.12 build exited $rc and did not name the version"; fi
[ ! -e "$work/oldgo/tools/$pinned_path" ] || bad "a go1.24.12 build left a binary"

rc=0
run_build nopatch env STUB_PATCHED_BYTES=other || rc=$?
if ! { [ "$rc" != 0 ] && grep -q "$(printf 'other' | sha256sum | cut -c1-16)" "$work/nopatch/err"; }; then bad "a build with the wrong sha256 exited $rc and did not print the sha it got"; fi
[ -z "$(find "$work/nopatch/tools" -name 'minio*' -type f 2>/dev/null)" ] || bad "a build with the wrong sha256 left a file: $(find "$work/nopatch/tools" -name 'minio*' -type f)"

rc=0
run_build wronghead env STUB_HEAD=deadbeef || rc=$?
if ! { [ "$rc" != 0 ] && [ ! -e "$work/wronghead/tools/$pinned_path" ]; }; then bad "a clone at the wrong commit exited $rc"; fi

rc=0
run_build nopin env MINIO_SHA256= || rc=$?
if ! { [ "$rc" != 0 ] && grep -q MINIO_SHA256 "$work/nopin/err"; }; then bad "an empty MINIO_SHA256 exited $rc without naming it"; fi

[ "$failed" = 0 ] || { echo "FAIL: $failed ci_minio_build.sh self-test claims failed" >&2; exit 1; }
echo "PASS: ci_minio_build.sh builds only to the pinned path with its own Go settings and the patch, rebuilds a file there that does not match, and refuses a wrong Go, commit or sha256"

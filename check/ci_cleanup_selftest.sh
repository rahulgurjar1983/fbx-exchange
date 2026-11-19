#!/usr/bin/env bash
set -euo pipefail

for tool in sh timeout grep pkill pgrep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/ws"
cat >"$work/bin/docker" <<'STUB'
#!/bin/sh
case "$STUB_REFUSE $*" in
  "ps ps "*) echo "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?" >&2; exit 9 ;;
  "down compose -p fbx-smoke-selftest down "*) echo "Error response from daemon: stand-in refusal of down" >&2; exit 17 ;;
  "rm rm "*) echo "Error response from daemon: stand-in refusal of rm" >&2; exit 3 ;;
esac
case "$*" in
  "ps -a --format "*) echo "fbx-smoke-selftest|$STUB_WS" ;;
  "ps -aq --filter "*) [ "$STUB_REFUSE" = rm ] && echo 0123456789ab ;;
esac
exit 0
STUB
chmod 755 "$work/bin/docker"

run() {
  rc=0
  env PATH="$work/bin:$PATH" STUB_REFUSE="$1" STUB_WS="$work/ws" GITHUB_WORKSPACE="$work/ws" \
    RUNNER_TRACKING_ID="${RUNNER_TRACKING_ID:-github_selftest_this_$$}" FBX_CI_MINIO_DATA="$work/minio-data" \
    "$here/ci_cleanup.sh" >"$work/out" 2>"$work/err" || rc=$?
}

run none
[ "$rc" = 0 ] || { echo "FAIL: the clean-up exited $rc against a docker that answers every call" >&2; cat "$work/err" >&2; exit 1; }
grep -q "^PASS: removed 1 Compose project" "$work/out" || { echo "FAIL: the clean-up did not take down the one project" >&2; cat "$work/out" >&2; exit 1; }

for refuse in "ps:could not list Docker's containers:9:Cannot connect to the Docker daemon" \
  "down:could not take down the Compose project fbx-smoke-selftest:17:stand-in refusal of down" \
  "rm:could not remove a test environment's database:3:stand-in refusal of rm"; do
  IFS=: read -r call says code text <<<"$refuse"
  run "$call"
  [ "$rc" != 0 ] || { echo "FAIL: the clean-up passed when docker refused $call" >&2; exit 1; }
  grep -qF "$says" "$work/err" || { echo "FAIL: the clean-up did not say it $says" >&2; cat "$work/err" >&2; exit 1; }
  grep -qF "exit $code" "$work/err" || { echo "FAIL: the clean-up did not give docker's exit $code when it refused $call" >&2; cat "$work/err" >&2; exit 1; }
  grep -qF "$text" "$work/err" || { echo "FAIL: the clean-up did not show docker's own words when it refused $call" >&2; cat "$work/err" >&2; exit 1; }
done

echo "PASS: ci_cleanup.sh shows Docker's own error text and exit code for each refused call"

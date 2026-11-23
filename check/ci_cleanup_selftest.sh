#!/usr/bin/env bash
set -euo pipefail

for tool in sh timeout grep cp pkill pgrep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/bad-sort" "$work/ws" "$work/check"
cp "$here/ci_cleanup.sh" "$here/ci_minio_stop.sh" "$work/check/"
cat >"$work/check/ci_leftover_stop.sh" <<'STUB'
#!/bin/sh
echo "${STUB_STOP_LINE:-PASS: stopped 0 process(es) an earlier job of this runner left}"
STUB
cat >"$work/bin/docker" <<'STUB'
#!/bin/sh
case "$STUB_REFUSE $*" in
  "ps ps "*) echo "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?" >&2; exit 9 ;;
  "down compose -p fbx-smoke-selftest down "*) echo "Error response from daemon: stand-in refusal of down" >&2; exit 17 ;;
  "hang compose -p fbx-smoke-selftest down "*) trap '' TERM; exec sleep 60 ;;
  "rm rm "*) echo "Error response from daemon: stand-in refusal of rm" >&2; exit 3 ;;
esac
case "$*" in
  "ps -a --format "*) echo "fbx-smoke-selftest|$STUB_WS" ;;
  "ps -aq --filter "*) [ "$STUB_REFUSE" = rm ] && echo 0123456789ab ;;
esac
exit 0
STUB
cat >"$work/bad-sort/sort" <<'STUB'
#!/bin/sh
echo "sort: stand-in failure" >&2
exit 2
STUB
chmod 755 "$work/bin/docker" "$work/bad-sort/sort" "$work/check/ci_leftover_stop.sh"

run() {
  rc=0
  env PATH="$2:$PATH" STUB_REFUSE="$1" STUB_WS="$work/ws" GITHUB_WORKSPACE="$work/ws" FBX_CI_DOCKER_BOUND_S=1 FBX_CI_DOCKER_DOWN_BOUND_S=1 \
    FBX_CI_MINIO_DATA="$work/minio-data" timeout 40 "$work/check/ci_cleanup.sh" >"$work/out" 2>"$work/err" || rc=$?
}

run none "$work/bin"
[ "$rc" = 0 ] || { echo "FAIL: the clean-up exited $rc against a docker that answers every call" >&2; cat "$work/err" >&2; exit 1; }
grep -q "^PASS: removed 1 Compose project" "$work/out" || { echo "FAIL: the clean-up did not take down the one project" >&2; cat "$work/out" >&2; exit 1; }

for refuse in "ps:could not list Docker's containers:exit 9:Cannot connect to the Docker daemon" \
  "down:could not take down the Compose project fbx-smoke-selftest:exit 17:stand-in refusal of down" \
  "rm:could not remove a test environment's database:exit 3:stand-in refusal of rm" \
  "hang:could not take down the Compose project fbx-smoke-selftest within its time bound:exit 137:" \
  "sort:could not sort Docker's project list:exit 2:sort: stand-in failure"; do
  IFS=: read -r call says code text <<<"$refuse"
  path="$work/bin"
  [ "$call" != sort ] || path="$work/bad-sort:$work/bin"
  run "$call" "$path"
  [ "$rc" != 124 ] || { echo "FAIL: the clean-up was still running 40 s after docker hung on $call" >&2; cat "$work/err" >&2; exit 1; }
  [ "$rc" != 0 ] || { echo "FAIL: the clean-up passed when $call failed" >&2; cat "$work/out" >&2; exit 1; }
  grep -qF "$says" "$work/err" || { echo "FAIL: the clean-up did not say it $says" >&2; cat "$work/err" >&2; exit 1; }
  grep -qF "$code" "$work/err" || { echo "FAIL: the clean-up did not give the $code of the $call that failed" >&2; cat "$work/err" >&2; exit 1; }
  grep -qF "$text" "$work/err" || { echo "FAIL: the clean-up did not show the failing $call's own words" >&2; cat "$work/err" >&2; exit 1; }
done

STUB_STOP_LINE="PASS: stand-in stopper" run none "$work/bin"
[ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "FAIL: the clean-up passed (exit $rc) when the leftover stopper printed no count" >&2; cat "$work/out" >&2; exit 1; }
grep -qF "the leftover stopper printed no 'PASS: stopped N process(es)' line" "$work/err" \
  || { echo "FAIL: the clean-up did not say the leftover stopper printed no count" >&2; cat "$work/err" >&2; exit 1; }

echo "PASS: ci_cleanup.sh fails when the leftover stopper prints no count, shows the error text and exit code of each refused Docker call and of a failed sort, and stops a hung Docker call at its bound"

#!/usr/bin/env bash
set -euo pipefail

for tool in sh timeout grep cp cat date sleep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/ws" "$work/check"
cp "$here"/ci_*.sh "$here/test_env.sh" "$here/remove_test_db.sh" "$work/check/"
cat >"$work/check/ci_leftover_stop.sh" <<'STUB'
#!/bin/sh
echo "PASS: stopped $STUB_STOPPED process(es) an earlier job of this runner left"
STUB
cat >"$work/bin/docker" <<'STUB'
#!/bin/sh
calls="$STUB_STATE/calls"
n=$(($(cat "$calls" 2>/dev/null || echo 0) + 1))
echo "$n" >"$calls"
echo "$n docker $*" >>"$STUB_STATE/log"
case "$STUB_SLOW:$n:$*" in
  first:1:*) sleep 2 ;;
  hang-once:1:*) exec sleep 60 ;;
  second-list:*:"ps -aq --filter "*) sleep 2 ;;
esac
case "$*" in
  "ps -a --format "*) echo "fbx-smoke-selftest|$STUB_WS" ;;
esac
exit 0
STUB
chmod 755 "$work/bin/docker" "$work/check/ci_leftover_stop.sh"

run() {
  rm -rf "$work/state"
  mkdir "$work/state"
  rc=0
  env PATH="$work/bin:$PATH" STUB_STOPPED="$1" STUB_SLOW="$2" STUB_STATE="$work/state" STUB_WS="$work/ws" \
    GITHUB_WORKSPACE="$work/ws" FBX_CI_DOCKER_BOUND_S=1 FBX_CI_DOCKER_DOWN_BOUND_S=1 FBX_CI_DOCKER_SETTLE_S=6 \
    FBX_CI_MINIO_DATA="$work/minio-data" timeout 40 "$work/check/ci_cleanup.sh" >"$work/out" 2>"$work/err" || rc=$?
}
show() { cat "$work/out" "$work/err" "$work/state/log" >&2 2>/dev/null || true; }

run 2 first
[ "$rc" = 0 ] || { echo "FAIL: after 2 leftovers were stopped, a Docker that answers its first call in 2 s failed the clean-up (exit $rc) at list bound 1 s, settle 6 s" >&2; show; exit 1; }
grep -Eq "^Docker answered in [0-9]+ s after 2 leftover process\(es\) were stopped \(settle bound 6 s\)$" "$work/out" \
  || { echo "FAIL: the clean-up did not print how long Docker took to answer after the stop" >&2; show; exit 1; }
grep -q "^PASS: removed 1 Compose project" "$work/out" || { echo "FAIL: the clean-up did not go on to take down the project after Docker answered" >&2; show; exit 1; }
grep -q "stopped its test_env.sh environment" "$work/out" || { echo "FAIL: after the settle wait the clean-up did not stop its checkout's test_env.sh environment" >&2; show; exit 1; }
echo "PASS: after 2 leftovers were stopped, Docker's slow first answer (2 s) is waited for within the settle bound, and its time is printed"

run 0 first
[ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "FAIL: with no leftover stopped, a first Docker list that takes 2 s passed at bound 1 s (exit $rc)" >&2; show; exit 1; }
grep -qF "could not list Docker's containers within its time bound" "$work/err" \
  || { echo "FAIL: with no leftover stopped, the slow first list did not fail at its own bound" >&2; show; exit 1; }
echo "PASS: with no leftover stopped there is no settle wait: a 2 s first list fails at its 1 s bound"

run 2 hang-once
[ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "FAIL: after 2 leftovers were stopped, a Docker that hangs once and then answers passed (exit $rc)" >&2; show; exit 1; }
grep -qF "Docker did not answer within the settle bound of 6 s after 2 leftover process(es) were stopped (exit 124)" "$work/err" \
  || { echo "FAIL: a Docker that hung through the settle bound was not named with its bound and exit 124" >&2; show; exit 1; }
[ "$(cat "$work/state/calls")" = 1 ] || { echo "FAIL: the clean-up called Docker again after the settle wait failed" >&2; show; exit 1; }
echo "PASS: a Docker that hangs through the settle bound fails the clean-up at 6 s with exit 124, with no second try"

run 2 second-list
[ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "FAIL: after the settle wait, a second list that takes 2 s passed at bound 1 s (exit $rc)" >&2; show; exit 1; }
grep -qF "could not list this checkout's test databases within its time bound" "$work/err" \
  || { echo "FAIL: a slow second list did not fail at its own 1 s bound" >&2; show; exit 1; }
echo "PASS: after the settle wait every Docker call keeps its own bound: a 2 s second list fails at 1 s"

rm -rf "$work/state"
mkdir "$work/state"
rc=0
env -u FBX_CI_MINIO_DATA -u FBX_SLOT PATH="$work/bin:$PATH" STUB_STOPPED=0 STUB_SLOW=none STUB_STATE="$work/state" STUB_WS="$work/ws" \
  GITHUB_WORKSPACE="$work/ws" FBX_CI_DOCKER_BOUND_S=1 FBX_CI_DOCKER_DOWN_BOUND_S=1 FBX_CI_DOCKER_SETTLE_S=6 \
  timeout 40 "$work/check/ci_cleanup.sh" >"$work/out" 2>"$work/err" || rc=$?
[ "$rc" = 0 ] || { echo "FAIL: the clean-up exited $rc on a hosted runner, where no check/ci_slot.sh set FBX_CI_MINIO_DATA" >&2; show; exit 1; }
grep -qxF "PASS: removed 1 Compose project(s) and 0 test database(s) left from this repo's checkout, its 0 test host(s), stopped its test_env.sh environment" "$work/out" \
  || { echo "FAIL: the clean-up with no slot did not stop its test_env.sh environment alone" >&2; show; exit 1; }
echo "PASS: without a slot (FBX_CI_MINIO_DATA unset, as on a hosted runner) the clean-up stops the checkout's test_env.sh environment and exits 0 without naming a slot's MinIO"

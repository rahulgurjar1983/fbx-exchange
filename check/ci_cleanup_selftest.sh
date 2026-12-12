#!/usr/bin/env bash
set -euo pipefail

for tool in sh timeout grep cp pkill pgrep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
for tool in docker curl sha256sum; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
[ -x "$minio_bin" ] || { echo "MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }
work="$(mktemp -d)"
shm="$(mktemp -d /dev/shm/fbx-cleanup-slots.XXXXXX)"
finish() {
  for n in a b; do
    if [ -x "$work/slot-$n/check/test_env.sh" ]; then "$work/slot-$n/check/test_env.sh" stop >/dev/null 2>&1 || true; fi
  done
  for f in "$shm"/*.pid; do
    if [ -f "$f" ]; then kill "$(cat "$f")" 2>/dev/null || true; fi
  done
  rm -rf "$work" "$shm"
}
trap finish EXIT
mkdir -p "$work/bin" "$work/state" "$work/bad-sort" "$work/ws" "$work/check"
cp "$here"/ci_*.sh "$here/test_env.sh" "$here/remove_test_db.sh" "$work/check/"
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
  "inprogress rm "* | "stuck rm "*)
    touch "$STUB_STATE/rm-called"
    echo "Error response from daemon: removal of container 0123456789ab is already in progress" >&2
    exit 1
    ;;
esac
case "$*" in
  "ps -a --format "*) echo "fbx-smoke-selftest|$STUB_WS" ;;
  "ps -aq --filter "*)
    case "$STUB_REFUSE" in
      rm | stuck) echo 0123456789ab ;;
      inprogress) [ -e "$STUB_STATE/rm-called" ] || echo 0123456789ab ;;
    esac
    ;;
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
  rm -f "$work/state/rm-called"
  env PATH="$2:$PATH" STUB_REFUSE="$1" STUB_STATE="$work/state" STUB_WS="$work/ws" GITHUB_WORKSPACE="$work/ws" FBX_CI_DOCKER_BOUND_S=1 FBX_CI_DOCKER_DOWN_BOUND_S=1 \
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

run inprogress "$work/bin"
[ "$rc" = 0 ] || { echo "FAIL: the clean-up exited $rc when another removal of its test database was already in progress and then finished" >&2; cat "$work/err" >&2; exit 1; }
grep -q "^PASS: removed 1 Compose project(s) and 1 test database(s)" "$work/out" || { echo "FAIL: the clean-up did not count the test database another removal took away" >&2; cat "$work/out" >&2; exit 1; }

run stuck "$work/bin"
[ "$rc" != 124 ] || { echo "FAIL: the clean-up was still running 40 s after another removal of its test database stuck" >&2; cat "$work/err" >&2; exit 1; }
[ "$rc" != 0 ] || { echo "FAIL: the clean-up passed when its test database was still there after another removal of it was in progress" >&2; cat "$work/out" >&2; exit 1; }
grep -qF "could not remove a test environment's database within its time bound: it was still there" "$work/err" \
  || { echo "FAIL: the clean-up did not say its test database was still there at its bound" >&2; cat "$work/err" >&2; exit 1; }
grep -qF "removal of container 0123456789ab is already in progress" "$work/err" \
  || { echo "FAIL: the clean-up did not show Docker's own words about the removal in progress" >&2; cat "$work/err" >&2; exit 1; }

stop_run() {
  rc=0
  rm -f "$work/state/rm-called"
  env PATH="$work/bin:$PATH" STUB_REFUSE="$1" STUB_STATE="$work/state" FBX_TEST_ENV_REMOVE_BOUND_S=1 \
    timeout 40 "$work/check/test_env.sh" stop >"$work/out" 2>"$work/err" || rc=$?
}
stop_run inprogress
[ "$rc" = 0 ] || { echo "FAIL: test_env.sh stop exited $rc when another removal of its test database was already in progress and then finished" >&2; cat "$work/err" >&2; exit 1; }
stop_run stuck
[ "$rc" != 124 ] || { echo "FAIL: test_env.sh stop was still running 40 s after another removal of its test database stuck" >&2; cat "$work/err" >&2; exit 1; }
[ "$rc" != 0 ] || { echo "FAIL: test_env.sh stop passed when its test database was still there after another removal of it was in progress" >&2; exit 1; }
grep -qF "could not remove a test environment's database within its time bound: it was still there" "$work/err" \
  || { echo "FAIL: test_env.sh stop did not say its test database was still there at its bound" >&2; cat "$work/err" >&2; exit 1; }
grep -qF "removal of container 0123456789ab is already in progress" "$work/err" \
  || { echo "FAIL: test_env.sh stop did not show Docker's own words about the removal in progress" >&2; cat "$work/err" >&2; exit 1; }
stop_run rm
[ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "FAIL: test_env.sh stop exited $rc when Docker refused to remove its test database" >&2; exit 1; }
grep -qF "stand-in refusal of rm" "$work/err" || { echo "FAIL: test_env.sh stop did not show Docker's refusal" >&2; cat "$work/err" >&2; exit 1; }

STUB_STOP_LINE="PASS: stand-in stopper" run none "$work/bin"
[ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "FAIL: the clean-up passed (exit $rc) when the leftover stopper printed no count" >&2; cat "$work/out" >&2; exit 1; }
grep -qF "the leftover stopper printed no 'PASS: stopped N process(es)' line" "$work/err" \
  || { echo "FAIL: the clean-up did not say the leftover stopper printed no count" >&2; cat "$work/err" >&2; exit 1; }

slot_minio() {
  local data="$shm/$1-minio-data" log="$shm/$1.log" port=""
  mkdir -p "$data"
  MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret "$minio_bin" server "$data" --address 127.0.0.1:0 >"$log" 2>&1 &
  echo "$!" >"$shm/$1.pid"
  for _ in $(seq 1 60); do
    port="$(sed -n 's|^API: http://127\.0\.0\.1:\([0-9][0-9]*\).*|\1|p' "$log" | head -n 1)"
    [ -n "$port" ] && curl -sf -o /dev/null --max-time 2 "http://127.0.0.1:$port/minio/health/live" && break
    port=""
    sleep 1
  done
  [ -n "$port" ] || { echo "FAIL: slot $1's MinIO did not start: $(cat "$log")" >&2; exit 1; }
  echo "http://127.0.0.1:$port"
}
serving() { curl -sf -o /dev/null --max-time 2 "$1/minio/health/live"; }
field() { sed -n "s|.*$1=\([^ ]*\).*|\1|p" <<<"$2" | head -n 1; }
for n in a b; do
  mkdir -p "$work/slot-$n/check"
  cp "$here"/ci_*.sh "$here/test_env.sh" "$here/remove_test_db.sh" "$work/slot-$n/check/"
  cp "$work/check/ci_leftover_stop.sh" "$work/slot-$n/check/"
  "$work/slot-$n/check/test_env.sh" >"$work/slot-$n.env" || { echo "FAIL: slot $n's test environment did not start" >&2; exit 1; }
done
env_a="$(cat "$work/slot-a.env")"
env_b="$(cat "$work/slot-b.env")"
ci_a="$(slot_minio a)"
ci_b="$(slot_minio b)"
ws_a="$(cd "$work/slot-a" && pwd -P)"
ws_b="$(cd "$work/slot-b" && pwd -P)"
tag_a="$(printf '%s' "$ws_a" | sha256sum | cut -c1-16)"
mkdir -p "$work/two-runners/actions-runner-fbx-exchange" "$work/two-runners/actions-runner-fbx-exchange-r2"
printf '{"agentName": "fbx-exchange-dl380-2"}' >"$work/two-runners/actions-runner-fbx-exchange/.runner"
printf '{"agentName": "fbx-exchange-dl380-2-r2"}' >"$work/two-runners/actions-runner-fbx-exchange-r2/.runner"
rc=0
env HOME="$work/two-runners" DOCKER_CONFIG="${DOCKER_CONFIG:-$HOME/.docker}" MINIO_BIN="$minio_bin" GITHUB_WORKSPACE="$ws_a" FBX_CI_MINIO_DATA="$shm/a-minio-data" \
  "$work/slot-a/check/ci_cleanup.sh" >"$work/out" 2>"$work/err" || rc=$?
[ "$rc" = 0 ] || { echo "FAIL: slot a's clean-up exited $rc against a real Docker on a host with two fbx-exchange runners registered" >&2; cat "$work/err" >&2; exit 1; }
[ -z "$(docker ps -aq --filter "label=fbx.test-env.root=$ws_a")" ] || { echo "FAIL: slot a's clean-up left its test database" >&2; exit 1; }
! serving "$(field FBX_TEST_S3_ENDPOINT "$env_a")" || { echo "FAIL: slot a's clean-up left the MinIO of its checkout's test_env.sh environment running" >&2; exit 1; }
[ ! -e "/dev/shm/fbx-minio-$tag_a" ] || { echo "FAIL: slot a's clean-up left its test_env.sh MinIO data in /dev/shm" >&2; exit 1; }
! serving "$ci_a" || { echo "FAIL: slot a's clean-up left its slot's MinIO running" >&2; exit 1; }
[ ! -e "$shm/a-minio-data" ] || { echo "FAIL: slot a's clean-up left its slot's MinIO data" >&2; exit 1; }
[ -n "$(docker ps -q --filter "label=fbx.test-env.root=$ws_b")" ] || { echo "FAIL: slot a's clean-up removed slot b's test database" >&2; exit 1; }
serving "$(field FBX_TEST_S3_ENDPOINT "$env_b")" || { echo "FAIL: slot a's clean-up stopped slot b's test_env.sh MinIO" >&2; exit 1; }
serving "$ci_b" || { echo "FAIL: slot a's clean-up stopped slot b's MinIO" >&2; exit 1; }
[ -d "$shm/b-minio-data" ] || { echo "FAIL: slot a's clean-up removed slot b's MinIO data" >&2; exit 1; }
echo "PASS: a slot's clean-up removes its checkout's test_env.sh PostgreSQL and MinIO and its slot's MinIO and leaves another slot's serving, on a host with two fbx-exchange runners registered; ci_cleanup.sh fails when the leftover stopper prints no count, shows the error text and exit code of each refused Docker call and of a failed sort, waits within its bound for a test database another removal is already taking away and fails if it is still there (so does test_env.sh stop), and stops a hung Docker call at its bound"

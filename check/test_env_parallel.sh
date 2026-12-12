#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
command -v docker >/dev/null || { echo "FAIL: docker is required" >&2; exit 1; }
command -v curl >/dev/null || { echo "FAIL: curl is required" >&2; exit 1; }
minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
[ -x "$minio_bin" ] || { echo "FAIL: MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }
work="$(mktemp -d)"
shm="$(mktemp -d /dev/shm/fbx-slot-pair.XXXXXX)"
cleanup() {
  for n in a b; do
    if [ -x "$work/$n/check/test_env.sh" ]; then "$work/$n/check/test_env.sh" stop >/dev/null 2>&1 || true; fi
  done
  for f in "$shm"/*.pid; do
    if [ -f "$f" ]; then kill "$(cat "$f")" 2>/dev/null || true; fi
  done
  rm -rf "$work" "$shm"
}
trap cleanup EXIT
for n in a b; do
  mkdir -p "$work/$n/check"
  cp "$root/check/test_env.sh" "$root/check/remove_test_db.sh" "$work/$n/check/"
done
field() { sed -n "s|.*$1=\([^ ]*\).*|\1|p" <<<"$2" | head -n 1; }
db_port() { sed -n 's|.*@127.0.0.1:\([0-9]*\)/.*|\1|p' <<<"$1"; }
alive() {
  local port
  port="$(db_port "$1")"
  [ -n "$port" ] && (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null \
    && curl -sf -o /dev/null --max-time 5 "$2/minio/health/live"
}
s3() {
  curl -s -o /dev/null -w '%{http_code}' --max-time 10 --aws-sigv4 "aws:amz:us-east-1:s3" \
    --user fbxtest:fbxtest-secret "$@"
}
"$work/a/check/test_env.sh" >"$work/a.env" 2>"$work/a.err" &
pa=$!
"$work/b/check/test_env.sh" >"$work/b.env" 2>"$work/b.err" &
pb=$!
wait "$pa" || { echo "FAIL: the first of two simultaneous starts failed: $(cat "$work/a.err")" >&2; exit 1; }
wait "$pb" || { echo "FAIL: the second of two simultaneous starts failed: $(cat "$work/b.err")" >&2; exit 1; }
env_a="$(cat "$work/a.env")"; env_b="$(cat "$work/b.env")"
db_a="$(field FBX_TEST_DATABASE_URL "$env_a")"; s3_a="$(field FBX_TEST_S3_ENDPOINT "$env_a")"
db_b="$(field FBX_TEST_DATABASE_URL "$env_b")"; s3_b="$(field FBX_TEST_S3_ENDPOINT "$env_b")"
[ -n "$db_a" ] && [ -n "$s3_a" ] && [ -n "$db_b" ] && [ -n "$s3_b" ] \
  || { echo "FAIL: test_env.sh printed no database or bucket: '$env_a' '$env_b'" >&2; exit 1; }
[ "$db_a" != "$db_b" ] && [ "$s3_a" != "$s3_b" ] \
  || { echo "FAIL: two worktrees got the same database or bucket: $db_a $s3_a" >&2; exit 1; }
alive "$db_a" "$s3_a" || { echo "FAIL: the first worktree's database or bucket is not up" >&2; exit 1; }
alive "$db_b" "$s3_b" || { echo "FAIL: the second worktree's database or bucket is not up" >&2; exit 1; }
for x in a b; do
  tag="$(printf '%s' "$(cd "$work/$x" && pwd -P)" | sha256sum | cut -c1-16)"
  pid="$(head -n 1 "/dev/shm/fbx-minio-$tag.pid")"
  tr '\0' '\n' <"/proc/$pid/cmdline" | grep -qxF 127.0.0.1:0 \
    || { echo "FAIL: worktree $x's MinIO was not asked for port 0 (it runs: $(tr '\0' ' ' <"/proc/$pid/cmdline")), so another process can take its port between the pick and the bind" >&2; exit 1; }
done
for x in a b; do
  s="s3_$x"
  [ "$(s3 -X PUT "${!s}/only-$x")" = 200 ] || { echo "FAIL: could not make a bucket in worktree $x" >&2; exit 1; }
done
[ "$(s3 "$s3_b/only-a")" = 404 ] && [ "$(s3 "$s3_a/only-b")" = 404 ] \
  || { echo "FAIL: one worktree's MinIO sees the other's bucket: they share data" >&2; exit 1; }
env_a2="$("$work/a/check/test_env.sh")"
alive "$(field FBX_TEST_DATABASE_URL "$env_a2")" "$(field FBX_TEST_S3_ENDPOINT "$env_a2")" \
  || { echo "FAIL: the first worktree's restarted database or bucket is not up" >&2; exit 1; }
alive "$db_b" "$s3_b" || { echo "FAIL: restarting the first worktree's environment killed the second's" >&2; exit 1; }
[ "$(s3 "$s3_b/only-b")" = 200 ] || { echo "FAIL: restarting the first worktree's environment wiped the second's data" >&2; exit 1; }
s3_a2="$(field FBX_TEST_S3_ENDPOINT "$env_a2")"; db_a2="$(field FBX_TEST_DATABASE_URL "$env_a2")"
"$work/a/check/test_env.sh" stop
[ -z "$(docker ps -aq --filter "publish=$(db_port "$db_a2")")" ] \
  || { echo "FAIL: stop left the first worktree's PostgreSQL container" >&2; exit 1; }
! curl -sf -o /dev/null --max-time 2 "$s3_a2/minio/health/live" \
  || { echo "FAIL: stop left the first worktree's MinIO running" >&2; exit 1; }
alive "$db_b" "$s3_b" || { echo "FAIL: stopping the first worktree's environment killed the second's" >&2; exit 1; }
tag_a="$(printf '%s' "$(cd "$work/a" && pwd -P)" | sha256sum | cut -c1-16)"
data_a="/dev/shm/fbx-minio-$tag_a"
runs_data() { [ -r "/proc/$1/cmdline" ] && tr '\0' '\n' <"/proc/$1/cmdline" | grep -qxF "$2"; }
unrecorded_minio() {
  local log="$shm/unrecorded.log" port=""
  mkdir -p "$data_a"
  (MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret "$minio_bin" server "$data_a" --address 127.0.0.1:0 >"$log" 2>&1 &
    echo "$!" >"$shm/unrecorded.pid")
  for _ in $(seq 1 60); do
    port="$(sed -n 's|^API: http://127\.0\.0\.1:\([0-9][0-9]*\).*|\1|p' "$log" | head -n 1)"
    [ -n "$port" ] && curl -sf -o /dev/null --max-time 2 "http://127.0.0.1:$port/minio/health/live" && break
    port=""
    sleep 1
  done
  [ -n "$port" ] || { echo "FAIL: the planted MinIO of the first worktree did not start: $(cat "$log")" >&2; exit 1; }
  [ ! -e "/dev/shm/fbx-minio-$tag_a.pid" ] || { echo "FAIL: the first worktree has a PID file before the planted MinIO, so this does not test the window before the PID is written" >&2; exit 1; }
  head -n 1 "$shm/unrecorded.pid"
}
orphan="$(unrecorded_minio)"
"$work/a/check/test_env.sh" stop
! runs_data "$orphan" "$data_a" || { echo "FAIL: test_env.sh stop left a MinIO of its checkout that has no PID file (started, then cancelled before its PID was written)" >&2; exit 1; }
[ ! -e "$data_a" ] || { echo "FAIL: test_env.sh stop left the first worktree's MinIO data" >&2; exit 1; }
orphan="$(unrecorded_minio)"
env_a3="$("$work/a/check/test_env.sh")"
! runs_data "$orphan" "$data_a" || { echo "FAIL: test_env.sh start left a MinIO of its checkout that has no PID file running beside its new one" >&2; exit 1; }
alive "$(field FBX_TEST_DATABASE_URL "$env_a3")" "$(field FBX_TEST_S3_ENDPOINT "$env_a3")" \
  || { echo "FAIL: the first worktree's environment did not start after an unrecorded MinIO was stopped" >&2; exit 1; }
"$work/a/check/test_env.sh" stop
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
ep_r1="$(slot_minio r1)"
ep_r2="$(slot_minio r2)"
for x in r1 r2; do
  ep="ep_$x"
  [ "$(s3 -X PUT "${!ep}/slot-$x")" = 200 ] || { echo "FAIL: could not make a bucket in slot $x's MinIO" >&2; exit 1; }
done
FBX_CI_MINIO_DATA="$shm/r1-minio-data" "$root/check/ci_minio_stop.sh"
! curl -sf -o /dev/null --max-time 2 "$ep_r1/minio/health/live" || { echo "FAIL: slot r1's stop left its MinIO running" >&2; exit 1; }
[ ! -e "$shm/r1-minio-data" ] || { echo "FAIL: slot r1's stop left its MinIO data" >&2; exit 1; }
[ "$(s3 "$ep_r2/slot-r2")" = 200 ] || { echo "FAIL: slot r1's stop took slot r2's MinIO or its bucket" >&2; exit 1; }
alive "$db_b" "$s3_b" || { echo "FAIL: slot r1's stop killed the second worktree's environment" >&2; exit 1; }
FBX_CI_MINIO_DATA="$shm/r2-minio-data" "$root/check/ci_minio_stop.sh"
! curl -sf -o /dev/null --max-time 2 "$ep_r2/minio/health/live" || { echo "FAIL: slot r2's stop left its MinIO running" >&2; exit 1; }
echo "PASS: two worktrees started at once get their own PostgreSQL and MinIO, ports and data; restarting or stopping one leaves the other running; each MinIO is asked for port 0; a MinIO started but not yet recorded in the PID file is stopped by the next stop or start; two slots' MinIOs run at once and each slot's stop leaves the other serving its bucket"

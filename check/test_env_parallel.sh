#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
command -v docker >/dev/null || { echo "FAIL: docker is required" >&2; exit 1; }
command -v curl >/dev/null || { echo "FAIL: curl is required" >&2; exit 1; }
work="$(mktemp -d)"
cleanup() {
  for n in a b; do [ -x "$work/$n/check/test_env.sh" ] && "$work/$n/check/test_env.sh" stop >/dev/null 2>&1; done
  rm -rf "$work"
}
trap cleanup EXIT
for n in a b; do
  mkdir -p "$work/$n/check"
  cp "$root/check/test_env.sh" "$work/$n/check/"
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
  eval "s=\$s3_$x"
  [ "$(s3 -X PUT "$s/only-$x")" = 200 ] || { echo "FAIL: could not make a bucket in worktree $x" >&2; exit 1; }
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
echo "PASS: two worktrees started at once get their own PostgreSQL and MinIO, ports and data; restarting or stopping one leaves the other running"

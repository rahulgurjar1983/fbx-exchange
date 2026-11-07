#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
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
alive() {
  local db="$1" s3="$2" port
  port="$(sed -n 's|.*@127.0.0.1:\([0-9]*\)/.*|\1|p' <<<"$db")"
  [ -n "$port" ] && (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null \
    && curl -sf -o /dev/null --max-time 5 "$s3/minio/health/live"
}
env_a="$("$work/a/check/test_env.sh")"
env_b="$("$work/b/check/test_env.sh")"
db_a="$(field FBX_TEST_DATABASE_URL "$env_a")"; s3_a="$(field FBX_TEST_S3_ENDPOINT "$env_a")"
db_b="$(field FBX_TEST_DATABASE_URL "$env_b")"; s3_b="$(field FBX_TEST_S3_ENDPOINT "$env_b")"
[ -n "$db_a" ] && [ -n "$s3_a" ] && [ -n "$db_b" ] && [ -n "$s3_b" ] \
  || { echo "FAIL: test_env.sh printed no database or bucket: '$env_a' '$env_b'" >&2; exit 1; }
[ "$db_a" != "$db_b" ] && [ "$s3_a" != "$s3_b" ] \
  || { echo "FAIL: two worktrees got the same database or bucket: $db_a $s3_a" >&2; exit 1; }
alive "$db_a" "$s3_a" || { echo "FAIL: the first worktree's database or bucket died when the second started" >&2; exit 1; }
alive "$db_b" "$s3_b" || { echo "FAIL: the second worktree's database or bucket is not up" >&2; exit 1; }
env_a2="$("$work/a/check/test_env.sh")"
alive "$(field FBX_TEST_DATABASE_URL "$env_a2")" "$(field FBX_TEST_S3_ENDPOINT "$env_a2")" \
  || { echo "FAIL: the first worktree's restarted database or bucket is not up" >&2; exit 1; }
alive "$db_b" "$s3_b" || { echo "FAIL: restarting the first worktree's environment killed the second's" >&2; exit 1; }
"$work/a/check/test_env.sh" stop
alive "$db_b" "$s3_b" || { echo "FAIL: stopping the first worktree's environment killed the second's" >&2; exit 1; }
echo "PASS: two worktrees get their own PostgreSQL and MinIO on their own ports; restarting or stopping one leaves the other running"

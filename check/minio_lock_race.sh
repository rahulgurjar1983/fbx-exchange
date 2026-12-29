#!/usr/bin/env bash
set -euo pipefail

creates=1000
listers=4
for t in curl openssl base64 sed date wc; do
  command -v "$t" >/dev/null || { echo "FAIL: $t is required" >&2; exit 1; }
done
minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
[ -x "$minio_bin" ] || { echo "FAIL: MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }

minio_api_port() {
  local line port
  [ -f "$1" ] || return 1
  while IFS= read -r line; do
    [[ "$line" =~ ^API:\ http://127\.0\.0\.1:([0-9]{1,5})([[:space:]]|$) ]] || continue
    port=$((10#${BASH_REMATCH[1]}))
    if [ "$port" -ge 1 ] && [ "$port" -le 65535 ]; then
      printf '%s\n' "$port"
      return 0
    fi
  done <"$1"
  return 1
}

data="$(mktemp -d /dev/shm/fbx-minio-race.XXXXXX)"
log="$data.log"
minio_pid=""
creates_pid=""
lister_pids=()
stop_listers() {
  local p
  for p in "${lister_pids[@]}"; do kill -- "-$p" 2>/dev/null || true; done
  for p in "${lister_pids[@]}"; do
    for ((w = 0; w < 100; w++)); do kill -0 -- "-$p" 2>/dev/null || break; sleep 0.05; done
    kill -9 -- "-$p" 2>/dev/null || true
    wait "$p" 2>/dev/null || true
  done
  lister_pids=()
}
cleanup() {
  if [ -n "$creates_pid" ]; then
    kill "$creates_pid" 2>/dev/null || true
    wait "$creates_pid" 2>/dev/null || true
  fi
  stop_listers
  if [ -n "$minio_pid" ]; then
    kill "$minio_pid" 2>/dev/null || true
    wait "$minio_pid" 2>/dev/null || true
  fi
  rm -rf "$data" "$log" "$data".lists.*
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret \
  "$minio_bin" server "$data/d" --address 127.0.0.1:0 >"$log" 2>&1 &
minio_pid=$!
ready=0
ep=""
for ((i = 0; i < 60; i++)); do
  kill -0 "$minio_pid" 2>/dev/null || { cat "$log" >&2; echo "FAIL: MinIO exited" >&2; exit 1; }
  port="$(minio_api_port "$log")" && ep="http://127.0.0.1:$port" || ep=""
  if [ -n "$ep" ] && curl -sf -o /dev/null --max-time 2 "$ep/minio/health/live"; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "FAIL: MinIO did not start in 60 seconds" >&2; exit 1; }

sig=(--aws-sigv4 "aws:amz:us-east-1:s3" --user "fbxtest:fbxtest-secret" --max-time 10)
body='<ObjectLockConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><ObjectLockEnabled>Enabled</ObjectLockEnabled><Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>1</Days></DefaultRetention></Rule></ObjectLockConfiguration>'
md5="$(printf '%s' "$body" | openssl md5 -binary | base64)"
[ -n "$md5" ] || { echo "FAIL: no Content-MD5" >&2; exit 1; }

set -m
for ((n = 0; n < listers; n++)); do
  : >"$data.lists.$n"
  (while :; do
    c="$(curl -s -o /dev/null -w '%{http_code}' "${sig[@]}" "$ep/" || true)"
    [ "$c" != 200 ] || echo >>"$data.lists.$n"
  done) &
  lister_pids+=($!)
done
set +m

create_buckets() {
  start="$(date +%s)"
  bad=0
  done_creates=0
  for ((i = 1; i <= creates; i++)); do
    b="lock-race-$(printf '%06d' "$i")"
    c="$(curl -s -o /dev/null -w '%{http_code}' "${sig[@]}" -X PUT -H "x-amz-bucket-object-lock-enabled: true" "$ep/$b" || true)"
    done_creates=$((done_creates + 1))
    if [ "$c" != 200 ]; then
      bad=$((bad + 1))
      echo "create $b -> $c"
      continue
    fi
    p="$(curl -s -o /dev/null -w '%{http_code}' "${sig[@]}" -X PUT -H "Content-MD5: $md5" \
      -H "Content-Type: application/xml" --data-binary "$body" "$ep/$b?object-lock" || true)"
    if [ "$p" != 200 ]; then
      bad=$((bad + 1))
      echo "lock $b -> $p"
    fi
    d="$(curl -s -o /dev/null -w '%{http_code}' "${sig[@]}" -X DELETE "$ep/$b" || true)"
    [ "$d" = 204 ] || { echo "FAIL: delete $b -> $d" >&2; exit 1; }
  done
  took=$(($(date +%s) - start))
  printf '%s %s %s\n' "$bad" "$done_creates" "$took" >"$data.lists.creates"
}
create_buckets &
creates_pid=$!
rc=0
wait "$creates_pid" || rc=$?
creates_pid=""
[ "$rc" = 0 ] || exit 1
read -r bad done_creates took <"$data.lists.creates"

dead=0
for p in "${lister_pids[@]}"; do kill -0 "$p" 2>/dev/null || dead=$((dead + 1)); done
stop_listers
lists=0
idle=0
for ((n = 0; n < listers; n++)); do
  got="$(wc -l <"$data.lists.$n")"
  lists=$((lists + got))
  [ "$got" -gt 0 ] || idle=$((idle + 1))
done
rm -f "$data".lists.*
kill -0 "$minio_pid" 2>/dev/null || { echo "FAIL: MinIO exited during the run" >&2; exit 1; }

[ "$done_creates" = "$creates" ] || { echo "FAIL: $done_creates of $creates creates ran" >&2; exit 1; }
if [ "$dead" != 0 ] || [ "$idle" != 0 ]; then
  echo "FAIL: of $listers ListBuckets loops, $dead died and $idle got no 200 ($lists in all)"
  exit 1
fi
if [ "$bad" != 0 ]; then
  echo "FAIL: $bad of $creates lock-enabled creates beside $listers ListBuckets loops ($lists lists) got a create or lock PUT other than 200 (${took} s, $minio_bin)"
  exit 1
fi
echo "PASS: $creates lock-enabled creates beside $listers ListBuckets loops ($lists lists answered 200), every create and lock PUT 200 (${took} s, $minio_bin)"

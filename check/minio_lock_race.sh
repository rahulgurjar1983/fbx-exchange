#!/usr/bin/env bash
set -euo pipefail

creates=1000
listers=4
for t in curl openssl base64 python3 seq date; do
  command -v "$t" >/dev/null || { echo "FAIL: $t is required" >&2; exit 1; }
done
minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
[ -x "$minio_bin" ] || { echo "FAIL: MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }

data="$(mktemp -d /dev/shm/fbx-minio-race.XXXXXX)"
log="$data.log"
minio_pid=""
lister_pids=()
cleanup() {
  for p in "${lister_pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${lister_pids[@]}"; do wait "$p" 2>/dev/null || true; done
  if [ -n "$minio_pid" ]; then
    kill "$minio_pid" 2>/dev/null || true
    wait "$minio_pid" 2>/dev/null || true
  fi
  rm -rf "$data" "$log"
}
trap cleanup EXIT

port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
ep="http://127.0.0.1:$port"
MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret \
  "$minio_bin" server "$data/d" --address "127.0.0.1:$port" >"$log" 2>&1 &
minio_pid=$!
ready=0
for _ in $(seq 1 60); do
  kill -0 "$minio_pid" 2>/dev/null || { cat "$log" >&2; echo "FAIL: MinIO exited" >&2; exit 1; }
  if curl -sf -o /dev/null --max-time 2 "$ep/minio/health/live"; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "FAIL: MinIO did not start in 60 seconds" >&2; exit 1; }

sig=(--aws-sigv4 "aws:amz:us-east-1:s3" --user "fbxtest:fbxtest-secret" --max-time 10)
body='<ObjectLockConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><ObjectLockEnabled>Enabled</ObjectLockEnabled><Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>1</Days></DefaultRetention></Rule></ObjectLockConfiguration>'
md5="$(printf '%s' "$body" | openssl md5 -binary | base64)"
[ -n "$md5" ] || { echo "FAIL: no Content-MD5" >&2; exit 1; }

for _ in $(seq 1 "$listers"); do
  (while :; do curl -s -o /dev/null "${sig[@]}" "$ep/" || true; done) &
  lister_pids+=($!)
done

start="$(date +%s)"
bad=0
for i in $(seq 1 "$creates"); do
  b="lock-race-$(printf '%06d' "$i")"
  c="$(curl -s -o /dev/null -w '%{http_code}' "${sig[@]}" -X PUT -H "x-amz-bucket-object-lock-enabled: true" "$ep/$b" || true)"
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
kill -0 "$minio_pid" 2>/dev/null || { echo "FAIL: MinIO exited during the run" >&2; exit 1; }

if [ "$bad" != 0 ]; then
  echo "FAIL: $bad of $creates lock-enabled creates beside $listers ListBuckets loops got a create or lock PUT other than 200 (${took} s, $minio_bin)"
  exit 1
fi
echo "PASS: $creates lock-enabled creates beside $listers ListBuckets loops, every create and lock PUT 200 (${took} s, $minio_bin)"

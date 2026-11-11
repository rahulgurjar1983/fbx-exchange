#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$here/.." && pwd -P)"
data="$(mktemp -d /dev/shm/fbx-ci-minio-selftest.XXXXXX)"
trap 'rm -rf "$data"' EXIT

python3 -c '
import os, signal, sys, time
data = sys.argv[3]
stopping = []
signal.signal(signal.SIGTERM, lambda *_: stopping.append(time.monotonic()))
while not stopping or time.monotonic() - stopping[0] < 1.0:
    os.makedirs(os.path.join(data, ".minio.sys", "buckets"), exist_ok=True)
    open(os.path.join(data, ".minio.sys", "buckets", str(time.monotonic_ns())), "w").close()
    time.sleep(0.01)
' minio server "$data" &
writer=$!
sleep 0.5

GITHUB_WORKSPACE="$root" FBX_CI_MINIO_DATA="$data" "$here/ci_cleanup.sh" >/dev/null \
  || { echo "FAIL: ci_cleanup.sh failed while a MinIO was still writing as it stopped" >&2; kill "$writer" 2>/dev/null; exit 1; }
if kill -0 "$writer" 2>/dev/null; then
  kill -9 "$writer"
  echo "FAIL: ci_cleanup.sh returned while the MinIO it stopped was still running" >&2
  exit 1
fi
wait "$writer" || true
[ ! -e "$data" ] || { echo "FAIL: ci_cleanup.sh left MinIO's data behind: $data" >&2; exit 1; }

echo "PASS: ci_cleanup.sh waits for CI's MinIO to stop before it removes its data"

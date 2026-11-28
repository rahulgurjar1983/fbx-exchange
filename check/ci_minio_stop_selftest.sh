#!/usr/bin/env bash
set -euo pipefail

command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
data="$(mktemp -d /dev/shm/fbx-ci-minio-selftest.XXXXXX)"
other="${data}-other"
writer=""
bystander=""
finish() {
  for pid in $writer $bystander; do kill -9 "$pid" 2>/dev/null || true; done
  rm -rf "$work" "$data" "$other"
}
trap finish EXIT

cat >"$work/minio" <<'PY'
#!/usr/bin/env python3
import os, signal, sys, time
data, ready = sys.argv[2], sys.argv[3]
stopping = []
signal.signal(signal.SIGTERM, lambda *_: stopping.append(time.monotonic()))
open(ready, "w").close()
while not stopping or time.monotonic() - stopping[0] < 1.0:
    os.makedirs(os.path.join(data, ".minio.sys", "buckets"), exist_ok=True)
    open(os.path.join(data, ".minio.sys", "buckets", str(time.monotonic_ns())), "w").close()
    time.sleep(0.01)
PY
chmod +x "$work/minio"
"$work/minio" server "$data" "$work/ready" &
writer=$!
"$work/minio" server "$other" "$work/ready-other" &
bystander=$!
for _ in $(seq 1 200); do [ -e "$work/ready" ] && [ -e "$work/ready-other" ] && break; sleep 0.05; done
[ -e "$work/ready" ] && [ -e "$work/ready-other" ] || { echo "FAIL: the stand-in MinIOs did not start" >&2; exit 1; }

FBX_CI_MINIO_DATA="$data" "$here/ci_minio_stop.sh" \
  || { echo "FAIL: ci_minio_stop.sh failed while a MinIO was still writing as it stopped" >&2; exit 1; }
kill -0 "$writer" 2>/dev/null && { echo "FAIL: ci_minio_stop.sh returned while the MinIO it stopped was still running" >&2; exit 1; }
[ ! -e "$data" ] || { echo "FAIL: ci_minio_stop.sh left MinIO's data behind: $data" >&2; exit 1; }
kill -0 "$bystander" 2>/dev/null || { echo "FAIL: ci_minio_stop.sh stopped a MinIO serving another path" >&2; exit 1; }

rc=0
env -u FBX_CI_MINIO_DATA "$here/ci_minio_stop.sh" >"$work/unset.out" 2>&1 || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: ci_minio_stop.sh ran with no FBX_CI_MINIO_DATA, so it stopped and removed a box-wide default that another slot may hold" >&2; exit 1; }
grep -qF FBX_CI_MINIO_DATA "$work/unset.out" || { echo "FAIL: ci_minio_stop.sh refused without naming FBX_CI_MINIO_DATA: $(cat "$work/unset.out")" >&2; exit 1; }
kill -0 "$bystander" 2>/dev/null || { echo "FAIL: ci_minio_stop.sh with no FBX_CI_MINIO_DATA stopped a MinIO serving another path" >&2; exit 1; }

echo "PASS: ci_minio_stop.sh refuses to run without its slot's FBX_CI_MINIO_DATA, waits for CI's MinIO to stop before it removes its data, and leaves a MinIO on another path alone"

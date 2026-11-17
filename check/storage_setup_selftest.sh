#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
script="$root/deploy/minio/storage-setup.sh"
[ -f "$script" ] || { echo "FAIL: $script, the storage setup, is missing" >&2; exit 1; }
for tool in sh timeout sleep date grep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"
cat >"$work/bin/mc" <<'STUB'
#!/bin/sh
echo "$*" >>"$STUB_LOG"
case "$*" in
  "$STUB_HANG"*) exec sleep 60 ;;
esac
case "$*" in
  "admin user add local fbx-exchange") cat >/dev/null ;;
  "admin user info local fbx-exchange --json") printf '%s\n' '{"status":"success","accessKey":"fbx-exchange","policyName":"fbx-journal"}' ;;
esac
STUB
chmod 755 "$work/bin/mc"

run() {
  local hang="$1"
  : >"$work/calls"
  local started
  rc=0
  started="$(date +%s)"
  env -i PATH="$work/bin:/usr/bin:/bin" MINIO_ROOT_USER=fbx MINIO_ROOT_PASSWORD=stand-in FBX_S3_SECRET=stand-in \
    FBX_MC_BOUND_S=1 STUB_LOG="$work/calls" STUB_HANG="$hang" \
    timeout 30 sh "$script" >"$work/out" 2>"$work/err" || rc=$?
  elapsed=$(( $(date +%s) - started ))
}

run "no call hangs"
[ "$rc" = 0 ] || { echo "FAIL: the storage setup exited $rc against an mc that answers every call" >&2; cat "$work/err" >&2; exit 1; }
grep -qxF "storage: user fbx-exchange holds only policy fbx-journal" "$work/out" \
  || { echo "FAIL: the storage setup did not confirm fbx-exchange's one policy" >&2; cat "$work/out" "$work/err" >&2; exit 1; }

for hang in "admin user add local fbx-exchange" "admin user info local fbx-exchange --json"; do
  run "$hang"
  [ "$rc" != 0 ] && [ "$rc" != 124 ] \
    || { echo "FAIL: with '$hang' stalled the storage setup exited $rc, not its own failure" >&2; cat "$work/err" >&2; exit 1; }
  [ "$elapsed" -le 10 ] || { echo "FAIL: with '$hang' stalled the storage setup took $elapsed s against a 1 s bound" >&2; exit 1; }
  call="mc $(cut -d' ' -f1-3 <<<"$hang")"
  grep -qxF "storage: $call did not answer within 1 s" "$work/err" \
    || { echo "FAIL: with '$hang' stalled the storage setup did not name the call" >&2; cat "$work/err" >&2; exit 1; }
  [ "$(grep -cxF "$hang" "$work/calls")" = 1 ] \
    || { echo "FAIL: the stalled call '$hang' was made $(grep -cxF "$hang" "$work/calls") times, not once" >&2; exit 1; }
done
echo "PASS: an mc call that stalls stops the storage setup within its bound, naming the call, which is made once; with every call answered the setup passes"

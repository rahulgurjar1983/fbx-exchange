#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
compose="$root/deploy/compose.yaml"
[ -f "$compose" ] || { echo "FAIL: $compose is missing" >&2; exit 1; }
for tool in python3 sh timeout sleep grep cat; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
real_timeout="$(command -v timeout)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python3 - "$compose" >"$work/setup.sh" <<'PY'
import sys
import yaml
service = yaml.safe_load(open(sys.argv[1]))["services"]["databases"]
if service["entrypoint"] != ["sh", "-c"] or len(service["command"]) != 1:
    sys.exit(f"FAIL: the databases service is not one sh -c script: {service['entrypoint']} {len(service['command'])}")
sys.stdout.write(service["command"][0].replace("$$", "$"))
PY
mkdir -p "$work/bin"
cat >"$work/bin/psql" <<'STUB'
#!/bin/sh
echo "psql $*" >>"$STUB_LOG"
[ "$STUB_HANG" = psql ] && exec sleep 60
cat >/dev/null
STUB
chmod 755 "$work/bin/psql"
cat >"$work/bin/timeout" <<STUB
#!/bin/sh
echo "timeout \$1" >>"\$STUB_LOG"
exec "$real_timeout" "\$@"
STUB
chmod 755 "$work/bin/timeout"

run() {
  local hang="$1"; shift
  : >"$work/calls"
  rc=0
  "$real_timeout" 120 env -i PATH="$work/bin:/usr/bin:/bin" POSTGRES_PASSWORD=stand-in FBX_KEYS_PASSWORD=stand-in \
    STUB_LOG="$work/calls" STUB_HANG="$hang" "$@" sh "$work/setup.sh" >"$work/out" 2>"$work/err" || rc=$?
}

run nothing
[ "$rc" = 0 ] || { echo "FAIL: the database setup exited $rc against a psql that answers, with no bound set" >&2; cat "$work/err" >&2; exit 1; }
[ "$(grep '^timeout ' "$work/calls")" = "timeout 60" ] \
  || { echo "FAIL: with FBX_PSQL_BOUND_S unset the setup did not bound psql at 60 s: $(grep '^timeout ' "$work/calls" | tr '\n' ' ')" >&2; exit 1; }

run nothing FBX_PSQL_BOUND_S=1
[ "$rc" = 0 ] || { echo "FAIL: the database setup exited $rc against a psql that answers" >&2; cat "$work/err" >&2; exit 1; }
grep -qx "databases: psql took [0-9]* s" "$work/err" \
  || { echo "FAIL: the database setup did not say how long its psql call took" >&2; cat "$work/err" >&2; exit 1; }

run psql FBX_PSQL_BOUND_S=1
[ "$rc" = 1 ] \
  || { echo "FAIL: with psql stalled the database setup exited $rc, not 1, its own failure" >&2; cat "$work/err" >&2; exit 1; }
grep -qxF "databases: psql did not answer within 1 s" "$work/err" \
  || { echo "FAIL: with psql stalled the database setup did not name the call" >&2; cat "$work/err" >&2; exit 1; }
[ "$(grep -c '^psql ' "$work/calls")" = 1 ] \
  || { echo "FAIL: the stalled psql call was made $(grep -c '^psql ' "$work/calls") times, not once" >&2; exit 1; }
echo "PASS: a psql call that stalls stops the database setup with its own failure, naming the call past its bound, made once, with exit 1; with psql answering the setup passes and says how long it took; unset, the bound is 60 s"

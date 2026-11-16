#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"
cat >"$work/bin/docker" <<'STUB'
#!/bin/sh
case " $* " in
  *" compose version "*) exit 0 ;;
  *" exec "*) exit 124 ;;
  *) exit 0 ;;
esac
STUB
chmod 755 "$work/bin/docker"
rc=0
PATH="$work/bin:$PATH" "$root/check/docker_smoke.sh" >"$work/out" 2>"$work/err" || rc=$?
[ "$rc" = 124 ] || { echo "FAIL: the smoke exited $rc, not the timed-out call's 124" >&2; cat "$work/err" >&2; exit 1; }
grep -qE '^FAIL: docker_smoke\.sh line [0-9]+ exited 124: timeout 30 "\$\{compose\[@\]\}" exec -T postgres psql -v ON_ERROR_STOP=1 -U postgres -tAc "\$1"$' "$work/err" \
  || { echo "FAIL: the smoke did not name the pg call that timed out, unexpanded" >&2; cat "$work/err" >&2; exit 1; }
grep -qE '^FAIL: docker_smoke\.sh line [0-9]+ exited 124: held="\$\(pg ' "$work/err" \
  || { echo "FAIL: the smoke did not name the caller of the pg call that timed out" >&2; cat "$work/err" >&2; exit 1; }
echo "PASS: a smoke step that stops prints its line and its command as written, the caller's too, and keeps its exit status"

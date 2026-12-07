#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd -P)"
script="$root/deploy/recovery/restore-database.sh"
for tool in python3 grep; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"
cat > "$work/bin/docker" <<'FAKE'
#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG"
case "$*" in
  *" ps -q") [ -z "${FAKE_RUNNING:-}" ] || echo "$FAKE_RUNNING" ;;
  *" config --format json") echo '{"name":"fbx"}' ;;
  "volume inspect "*) exit 1 ;;
  *" run --rm --no-deps -T exchange restore mark") exit "${FAKE_MARK_RC:-0}" ;;
  *"--entrypoint pgbackrest"*) echo "P00 INFO: restore command end: completed successfully" ;;
esac
FAKE
chmod 755 "$work/bin/docker"
failures=0
attempt() {
  local name="$1" log="$work/$1.log"
  shift
  : > "$log"
  set +e
  env "$@" FAKE_LOG="$log" PATH="$work/bin:$PATH" FBX_COMPOSE="-p fbx -f compose.yaml" bash "$script" newest > "$work/$name.out" 2>&1
  rc=$?
  set -e
  mark_line="$( (grep -n ' exchange restore mark$' "$log" || true) | head -1 | cut -d: -f1)"
  restore_line="$( (grep -n 'entrypoint pgbackrest' "$log" || true) | head -1 | cut -d: -f1)"
}
attempt marked FAKE_MARK_RC=0
if [ "$rc" = 0 ] && [ -n "$mark_line" ] && [ -n "$restore_line" ] && [ "$mark_line" -lt "$restore_line" ]; then
  echo "PASS restore-database.sh marks the data volume (restore mark) before pgBackRest restores anything"
else
  echo "FAIL restore-database.sh: exit $rc, mark at line ${mark_line:-none}, pgbackrest at line ${restore_line:-none}: $(tail -3 "$work/marked.out")"
  failures=$((failures + 1))
fi
attempt refused FAKE_MARK_RC=1
if [ "$rc" != 0 ] && [ -n "$mark_line" ] && [ -z "$restore_line" ]; then
  echo "PASS a failed mark ends restore-database.sh before pgBackRest runs"
else
  echo "FAIL a failed mark: exit $rc, mark at line ${mark_line:-none}, pgbackrest at line ${restore_line:-none}"
  failures=$((failures + 1))
fi
attempt running FAKE_RUNNING=abc123
if [ "$rc" != 0 ] && [ -z "$mark_line" ] && [ -z "$restore_line" ]; then
  echo "PASS a running stack is refused before the mark and the restore"
else
  echo "FAIL a running stack: exit $rc, mark at line ${mark_line:-none}, pgbackrest at line ${restore_line:-none}"
  failures=$((failures + 1))
fi
[ "$failures" = 0 ] || { echo "$failures failed" >&2; exit 1; }

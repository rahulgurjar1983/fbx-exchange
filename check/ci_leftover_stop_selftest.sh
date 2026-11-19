#!/usr/bin/env bash
set -euo pipefail

for tool in setsid sh sleep grep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
stop="$here/ci_leftover_stop.sh"
work="$(mktemp -d)"
this="${RUNNER_TRACKING_ID:-github_selftest_this_$$}"
old="github_selftest_old_$$"
finish() {
  for file in "$work"/*.pid; do
    if [ -s "$file" ]; then kill -9 "$(<"$file")" 2>/dev/null || true; fi
  done
  rm -rf "$work"
}
trap finish EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
fields() {
  local s
  s="$(cat "/proc/$1/stat" 2>/dev/null)" || return 1
  printf '%s\n' "${s##*) }"
}
alive() {
  local state
  state="$(fields "$1")" || return 1
  [ "${state%% *}" != Z ]
}

[ -f "$stop" ] || fail "there is no $stop"
before="$(RUNNER_TRACKING_ID="$this" bash -c '. "$1"; leftovers' _ "$stop")" \
  || fail "the stopper could not list leftovers before the test started any"
[ -z "$before" ] || fail "processes this self-test did not start would be stopped: $before"

stand_in() {
  local name="$1" id="$2" body="$3"
  if [ -n "$id" ]; then
    env RUNNER_TRACKING_ID="$id" setsid -f sh -c "echo \$\$ > \"\$0\"; $body" "$work/$name.pid"
  else
    env -u RUNNER_TRACKING_ID setsid -f sh -c "echo \$\$ > \"\$0\"; $body" "$work/$name.pid"
  fi
}
stand_in leftover "$old" 'exec sleep 300'
stand_in stubborn "$old" 'trap "" TERM; exec sleep 300'
stand_in ours "$this" 'exec sleep 300'
stand_in unmarked "" 'exec sleep 300'
for _ in $(seq 1 200); do
  [ -s "$work/leftover.pid" ] && [ -s "$work/stubborn.pid" ] && [ -s "$work/ours.pid" ] && [ -s "$work/unmarked.pid" ] && break
  sleep 0.05
done
for name in leftover stubborn ours unmarked; do
  [ -s "$work/$name.pid" ] || fail "the stand-in $name did not start"
done
leftover="$(<"$work/leftover.pid")"
stubborn="$(<"$work/stubborn.pid")"
ours="$(<"$work/ours.pid")"
unmarked="$(<"$work/unmarked.pid")"
for pid in "$leftover" "$stubborn"; do
  grep -qz "^RUNNER_TRACKING_ID=$old\$" "/proc/$pid/environ" || fail "stand-in $pid does not carry the old job's id"
  read -r _ parent _ <<<"$(fields "$pid")"
  [ "$parent" != "$$" ] || fail "stand-in $pid is still this test's child, not an orphan"
done
kill -TERM "$stubborn"
sleep 0.5
alive "$stubborn" || fail "the stubborn stand-in did not ignore TERM"

RUNNER_TRACKING_ID="$this" bash -c '. "$1"; leftover "$2" "0::/fbx-selftest-elsewhere.slice/runner-b.service" "$3"' _ "$stop" "$leftover" "$this" \
  && fail "a process with another job's id in another cgroup counts as a leftover"
RUNNER_TRACKING_ID="$this" bash -c '. "$1"; leftover "$2" "$(<"/proc/$2/cgroup")" "$3"' _ "$stop" "$leftover" "$this" \
  || fail "a process with another job's id in this cgroup does not count as a leftover"

if PATH="$work/no-tools" RUNNER_TRACKING_ID="$this" "$BASH" "$stop" >"$work/no-tools.out" 2>&1; then
  fail "the stopper passed with no ps on PATH"
fi
grep -q "ps is required" "$work/no-tools.out" || fail "the stopper did not name the missing ps: $(cat "$work/no-tools.out")"
if env -u RUNNER_TRACKING_ID "$stop" >"$work/no-id.out" 2>&1; then
  fail "the stopper passed with RUNNER_TRACKING_ID unset"
fi
grep -q "RUNNER_TRACKING_ID" "$work/no-id.out" || fail "the stopper did not name the unset RUNNER_TRACKING_ID: $(cat "$work/no-id.out")"
alive "$leftover" || fail "the stopper stopped a process before it failed on a missing tool or id"

cat >"$work/parent.sh" <<'SH'
RUNNER_TRACKING_ID="$1" "$2" >"$3" 2>&1
echo $? >"$4"
SH
env RUNNER_TRACKING_ID="$old" bash "$work/parent.sh" "$this" "$stop" "$work/run.out" "$work/run.rc" || true
[ -s "$work/run.rc" ] || fail "the stopper killed its own parent, which carries another job's id"
[ "$(<"$work/run.rc")" = 0 ] || fail "the stopper failed: $(cat "$work/run.out")"
alive "$leftover" && fail "a leftover with another job's id is still alive"
alive "$stubborn" && fail "a leftover that ignores TERM is still alive"
alive "$ours" || fail "a process with this job's id was stopped"
alive "$unmarked" || fail "a process with no tracking id was stopped"
grep -q "^PASS: stopped 2 process" "$work/run.out" || fail "the stopper's line does not count the 2 leftovers: $(cat "$work/run.out")"
grep -q "sleep (pid $leftover, " "$work/run.out" || fail "the stopper's line does not name the leftover: $(cat "$work/run.out")"
grep -q "$old" "$work/run.out" && fail "the stopper printed a process's environment"

echo "PASS: ci_leftover_stop.sh stops an earlier job's leftovers (TERM, then KILL), spares this job's, unmarked and ancestor processes and another cgroup's, and fails on a missing tool or id"

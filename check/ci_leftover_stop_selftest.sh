#!/usr/bin/env bash
set -euo pipefail

for tool in setsid sh sleep grep env cp id systemd-run; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
stop="$here/ci_leftover_stop.sh"
work="$(mktemp -d)"
this="${RUNNER_TRACKING_ID:-github_selftest_this_$$}"
old="github_selftest_old_$$"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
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
stopper() {
  env RUNNER_TRACKING_ID="$this" GITHUB_WORKSPACE="$work/ws" FBX_CI_TOOLS="$work/tools" "$@"
}

[ -f "$stop" ] || fail "there is no $stop"
sleep_bin="$(command -v sleep)"
mkdir -p "$work/ws/target/debug" "$work/tools/target-pr/debug" "$work/elsewhere" "$work/no-tools" "$work/bad-ps"
cp "$sleep_bin" "$work/ws/target/debug/fbx-ws-in"
cp "$sleep_bin" "$work/tools/target-pr/debug/fbx-target-in"
cp "$sleep_bin" "$work/elsewhere/fbx-outside"
printf '#!/bin/sh\necho "ps: stand-in failure" >&2\nexit 1\n' >"$work/bad-ps/ps"
chmod 755 "$work/bad-ps/ps"

cat >"$work/list.sh" <<'SH'
. "$1"
leftovers
SH
before="$(stopper bash "$work/list.sh" "$stop")" \
  || fail "the stopper could not list leftovers before the test started any"
[ -z "$before" ] || fail "processes this self-test did not start would be stopped: $before"

scope="$(systemd-run --user --scope -q cat /proc/self/cgroup 2>&1)" \
  || fail "systemd-run --user --scope refused: $scope"
[ "$scope" != "$(cat /proc/$$/cgroup)" ] || fail "systemd-run --user --scope ran in this test's own cgroup"

cat >"$work/stand-in.sh" <<'SH'
pidfile="$1"
shift
echo $$ >"$pidfile"
exec "$@"
SH
cat >"$work/stubborn.sh" <<'SH'
trap '' TERM
echo $$ >"$1"
exec sleep 300
SH
cat >"$work/parent.sh" <<'SH'
env -i "$3" 300 &
echo $! >"$2"
echo $$ >"$1"
wait
SH
cat >"$work/dropper.sh" <<'SH'
trap 'exec env -u RUNNER_TRACKING_ID "$3" 300' TERM
"$3" 300 &
echo $! >"$2"
echo $$ >"$1"
wait
SH
env RUNNER_TRACKING_ID="$old" setsid -f sh "$work/stand-in.sh" "$work/leftover.pid" sleep 300
env RUNNER_TRACKING_ID="$old" setsid -f sh "$work/stubborn.sh" "$work/stubborn.pid"
env RUNNER_TRACKING_ID="$old" setsid -f sh "$work/parent.sh" "$work/parent.pid" "$work/child.pid" "$sleep_bin"
env RUNNER_TRACKING_ID="$old" setsid -f sh "$work/dropper.sh" "$work/dropper.pid" "$work/dropper-child.pid" "$sleep_bin"
env RUNNER_TRACKING_ID="$this" setsid -f sh "$work/stand-in.sh" "$work/ours.pid" sleep 300
setsid -f sh "$work/stand-in.sh" "$work/in-ws.pid" env -i "$work/ws/target/debug/fbx-ws-in" 300
setsid -f sh "$work/stand-in.sh" "$work/in-target.pid" env -i "$work/tools/target-pr/debug/fbx-target-in" 300
setsid -f sh "$work/stand-in.sh" "$work/outside.pid" env -i "$work/elsewhere/fbx-outside" 300
(env RUNNER_TRACKING_ID="$old" systemd-run --user --scope -q sh "$work/stand-in.sh" "$work/elsewhere.pid" sleep 300 >/dev/null 2>&1 &)
names="leftover stubborn parent child dropper dropper-child ours in-ws in-target outside elsewhere"
for _ in $(seq 1 200); do
  ready=1
  for name in $names; do [ -s "$work/$name.pid" ] || ready=0; done
  [ "$ready" = 0 ] || break
  sleep 0.05
done
for name in $names; do [ -s "$work/$name.pid" ] || fail "the stand-in $name did not start"; done
leftover="$(<"$work/leftover.pid")"
stubborn="$(<"$work/stubborn.pid")"
parent="$(<"$work/parent.pid")"
child="$(<"$work/child.pid")"
dropper="$(<"$work/dropper.pid")"
dropper_child="$(<"$work/dropper-child.pid")"
ours="$(<"$work/ours.pid")"
in_ws="$(<"$work/in-ws.pid")"
in_target="$(<"$work/in-target.pid")"
outside="$(<"$work/outside.pid")"
elsewhere="$(<"$work/elsewhere.pid")"
for pid in "$leftover" "$stubborn" "$parent" "$dropper"; do
  grep -qz "^RUNNER_TRACKING_ID=$old\$" "/proc/$pid/environ" || fail "stand-in $pid does not carry the old job's id"
  read -r _ ppid _ <<<"$(fields "$pid")"
  [ "$ppid" != "$$" ] || fail "stand-in $pid is still this test's child, not an orphan"
done
for pid in "$child" "$in_ws" "$in_target" "$outside"; do
  if grep -qz "^RUNNER_TRACKING_ID=" "/proc/$pid/environ"; then fail "stand-in $pid carries a tracking id"; fi
done
[ "$(cat "/proc/$elsewhere/cgroup")" != "$(cat /proc/$$/cgroup)" ] || fail "the systemd-run stand-in is in this test's cgroup"
kill -TERM "$stubborn"
sleep 0.5
alive "$stubborn" || fail "the stubborn stand-in did not ignore TERM"

if stopper env PATH="$work/no-tools" "$BASH" "$stop" >"$work/no-tools.out" 2>&1; then
  fail "the stopper passed with no ps on PATH"
fi
grep -q "ps is required" "$work/no-tools.out" || fail "the stopper did not name the missing ps: $(cat "$work/no-tools.out")"
if stopper env -u RUNNER_TRACKING_ID "$stop" >"$work/no-id.out" 2>&1; then
  fail "the stopper passed with RUNNER_TRACKING_ID unset"
fi
grep -q "RUNNER_TRACKING_ID" "$work/no-id.out" || fail "the stopper did not name the unset RUNNER_TRACKING_ID: $(cat "$work/no-id.out")"
if stopper env PATH="$work/bad-ps:$PATH" "$stop" >"$work/bad-ps.out" 2>&1; then
  fail "the stopper passed when ps failed on a live leftover: $(cat "$work/bad-ps.out")"
fi
grep -q "could not name" "$work/bad-ps.out" || fail "the stopper did not say ps could not name a leftover: $(cat "$work/bad-ps.out")"
for pid in "$leftover" "$stubborn" "$parent" "$child" "$dropper" "$dropper_child" "$in_ws" "$in_target"; do
  alive "$pid" || fail "the stopper signalled pid $pid before it failed on a missing tool, id or ps"
done

cat >"$work/run.sh" <<'SH'
RUNNER_TRACKING_ID="$1" "$2" >"$3" 2>&1
echo $? >"$4"
SH
stopper env RUNNER_TRACKING_ID="$old" bash "$work/run.sh" "$this" "$stop" "$work/run.out" "$work/run.rc" || true
[ -s "$work/run.rc" ] || fail "the stopper killed its own parent, which carries another job's id"
[ "$(<"$work/run.rc")" = 0 ] || fail "the stopper failed: $(cat "$work/run.out")"
alive "$leftover" && fail "a leftover with another job's id is still alive"
alive "$stubborn" && fail "a leftover that ignores TERM is still alive"
alive "$parent" && fail "a leftover parent of an env -i child is still alive"
alive "$child" && fail "an env -i child of a leftover is still alive"
alive "$dropper_child" && fail "the child of a leftover that drops its id is still alive"
alive "$in_ws" && fail "an env -i orphan running from the workspace is still alive"
alive "$in_target" && fail "an env -i orphan running from a CI target is still alive"
alive "$dropper" || fail "a process that dropped its id after TERM was killed"
alive "$ours" || fail "a process with this job's id was stopped"
alive "$outside" || fail "an env -i orphan running from outside the workspace and targets was stopped"
alive "$elsewhere" || fail "a process with another job's id in another cgroup was stopped"
grep -q "^PASS: stopped 7 process" "$work/run.out" || fail "the stopper's line does not count the 7 leftovers: $(cat "$work/run.out")"
for pid in "$leftover" "$in_ws" "$in_target" "$child"; do
  grep -qE "[a-z-]+ \\(pid $pid, [0-9]+ s old\\)" "$work/run.out" || fail "the stopper's line does not name pid $pid: $(cat "$work/run.out")"
done
grep -q "fbx-ws-in (pid $in_ws, " "$work/run.out" || fail "the stopper's line does not name the workspace orphan: $(cat "$work/run.out")"
if grep -q "pid $dropper," "$work/run.out"; then fail "the stopper named a process it did not stop: $(cat "$work/run.out")"; fi
if grep -q "$old" "$work/run.out"; then fail "the stopper printed a process's environment"; fi

echo "PASS: ci_leftover_stop.sh stops an earlier job's leftovers, their env -i children and env -i orphans from the workspace or a CI target (TERM, then KILL); spares this job's, ancestor, outside and other-cgroup processes and one that drops its id; fails on a missing tool, id or ps"

#!/usr/bin/env bash
set -euo pipefail
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
. "$here/lib.sh"
staging_args "$@"
no_more_args "$@"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
own_marker
[ -d "$state" ] || fail "the state $state is missing"
[ ! -f "$state/stopped" ] || refuse "$(cat "$state/stopped")"
user_manager
stack_env
rc=0
why="$(journal_switched)" || rc=$?
case "$rc" in
  0) ;;
  1) refuse "$why: the deadline stays $(utc "$deadline") ($journal_limit_hours h); run extend.sh $chain again after the next hourly snapshot" ;;
  *) fail "$why; the deadline stays $(utc "$deadline") ($journal_limit_hours h)" ;;
esac
arm_timer "$long_timer" "$long_deadline" \
  || fail "the $journal_long_hours h stop timer $long_timer.timer could not be armed and shown at $(utc "$long_deadline"); the $journal_limit_hours h timer $timer.timer stays"
if systemctl --user is-active --quiet "$timer.timer"; then
  systemctl --user stop "$timer.timer" || fail "systemctl could not stop the $journal_limit_hours h timer $timer.timer; both timers are armed"
fi
printf '%s\n' "$long_deadline" > "$state/.extended.part"
mv -f "$state/.extended.part" "$state/extended"
echo "PASS: the $chain journal holds its encoding-5 snapshot record; the stack stops at $(utc "$long_deadline") ($journal_long_hours h after its launch at $(utc "$marker_launched")), then run wipe.sh $chain"

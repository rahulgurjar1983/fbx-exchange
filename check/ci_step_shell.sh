#!/usr/bin/env bash
set -uo pipefail
for tool in setsid pkill pgrep sleep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
env --default-signal=INT true 2>/dev/null || { echo "env --default-signal (coreutils 8.31 or later) is required" >&2; exit 1; }
read -r up _ </proc/uptime 2>/dev/null && [[ "$up" =~ ^[0-9]+\.[0-9]+$ ]] || { echo "/proc/uptime is required" >&2; exit 1; }
pg=""
now() {
  local up
  read -r up _ </proc/uptime || { echo "could not read /proc/uptime" >&2; NOW=999999999999; return; }
  NOW=$((10#${up/./}))
}
left() {
  local rc=0
  pgrep -s "$1" >/dev/null || rc=$?
  case "$rc" in
    0) return 0 ;;
    1) ;;
    *)
      [ -n "${PGREP_FAILED:-}" ] || echo "pgrep -s $1 failed (exit $rc), so the session counts as not empty" >&2
      PGREP_FAILED=1
      return 0
      ;;
  esac
  kill -0 "$1" 2>/dev/null
}
empty_within() {
  now
  local end=$((NOW + $2))
  while [ "$NOW" -lt "$end" ]; do
    left "$1" || return 0
    sleep 0.1
    now
  done
  ! left "$1"
}
send() {
  pkill "-$1" -s "$2"
  kill "-$1" "$2" 2>/dev/null
}
stop() {
  trap '' INT TERM
  local sid="${pg:-${!:-}}"
  [ -n "$sid" ] || exit "$1"
  send INT "$sid"
  empty_within "$sid" 300 && exit "$1"
  send TERM "$sid"
  empty_within "$sid" 200 && exit "$1"
  send KILL "$sid"
  empty_within "$sid" 100 && exit "$1"
  local out rc=0 rest=()
  out="$(pgrep -s "$sid")" || rc=$?
  case "$rc" in
    0) mapfile -t rest <<<"$out" ;;
    1) rest=("$sid") ;;
    *) echo "could not count the step's processes after KILL (pgrep exit $rc)" >&2; exit "$1" ;;
  esac
  echo "${#rest[@]} process(es) of the step outlived KILL" >&2
  exit "$1"
}
trap 'stop 130' INT
trap 'stop 143' TERM
setsid env --default-signal=INT,QUIT bash -e "$1" &
pg=$!
wait "$pg"

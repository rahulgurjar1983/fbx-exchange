#!/usr/bin/env bash
set -uo pipefail
for tool in setsid pkill pgrep sleep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
env --default-signal=INT true 2>/dev/null || { echo "env --default-signal (coreutils 8.31 or later) is required" >&2; exit 1; }
pg=""
empty_within() {
  local end=$((${EPOCHREALTIME/./} + $2))
  while [ "${EPOCHREALTIME/./}" -lt "$end" ]; do
    pgrep -s "$1" >/dev/null || return 0
    sleep 0.1
  done
  ! pgrep -s "$1" >/dev/null
}
stop() {
  trap '' INT TERM
  local sid="${pg:-${!:-}}"
  [ -n "$sid" ] || exit "$1"
  pkill -INT -s "$sid"
  empty_within "$sid" 3000000 && exit "$1"
  pkill -TERM -s "$sid"
  empty_within "$sid" 2000000 && exit "$1"
  pkill -KILL -s "$sid"
  empty_within "$sid" 1000000 && exit "$1"
  local left=()
  mapfile -t left < <(pgrep -s "$sid")
  echo "${#left[@]} process(es) of the step outlived KILL" >&2
  exit "$1"
}
trap 'stop 130' INT
trap 'stop 143' TERM
setsid env --default-signal=INT,QUIT bash -e "$1" &
pg=$!
wait "$pg"

#!/usr/bin/env bash
set -uo pipefail
for tool in setsid timeout tail seq sleep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
env --default-signal=INT true 2>/dev/null || { echo "env --default-signal (coreutils 8.31 or later) is required" >&2; exit 1; }
setsid env --default-signal=INT,QUIT bash -e "$1" &
pg=$!
stop() {
  trap '' INT TERM
  kill -TERM -- "-$pg" 2>/dev/null
  timeout 5 tail -s 0.1 --pid="$pg" -f /dev/null
  kill -KILL -- "-$pg" 2>/dev/null
  for _ in $(seq 1 20); do kill -0 -- "-$pg" 2>/dev/null || break; sleep 0.05; done
  exit "$1"
}
trap 'stop 130' INT
trap 'stop 143' TERM
wait "$pg"

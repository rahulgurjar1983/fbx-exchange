#!/usr/bin/env bash
set -euo pipefail

[ "$#" -ge 3 ] || { echo "usage: $0 BOUND_S DOCKER_PS_FILTER CONTAINER..." >&2; exit 1; }
bound="$1"
filter="$2"
shift 2
for tool in docker timeout grep date sleep; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
deadline=$(($(date +%s) + bound))
rc=0
out="$(timeout -k 10 "$bound" docker rm -f -v "$@" 2>&1)" || rc=$?
[ "$rc" != 0 ] || exit 0
case "$rc" in
  124 | 137)
    echo "could not remove a test environment's database within its time bound (exit $rc): ${out:-its error is above}" >&2
    exit 1
    ;;
esac
if grep -qvE '^Error response from daemon: removal of container [^ ]+ is already in progress$' <<<"$out"; then
  echo "could not remove a test environment's database (exit $rc): $out" >&2
  exit 1
fi
while :; do
  left=$((deadline - $(date +%s)))
  if [ "$left" -le 0 ]; then
    echo "could not remove a test environment's database within its time bound: it was still there $bound s after Docker said: $out" >&2
    exit 1
  fi
  lrc=0
  still="$(timeout -k 10 "$left" docker ps -aq --filter "$filter")" || lrc=$?
  if [ "$lrc" != 0 ]; then
    echo "could not list the test databases while another removal of them was in progress (exit $lrc)" >&2
    exit 1
  fi
  [ -n "$still" ] || exit 0
  sleep 1
done

#!/usr/bin/env bash
set -euo pipefail

[ "$#" -ge 3 ] || { echo "usage: $0 BOUND_S DOCKER_PS_FILTER CONTAINER..." >&2; exit 1; }
bound="$1"
filter="$2"
shift 2
what="a test environment's database"
what="${FBX_REMOVE_WHAT:-$what}"
for tool in docker timeout grep date sleep sed; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
now_ms() {
  local ns
  ns="$(date +%s%N)"
  echo $((ns / 1000000))
}
grace=10
diagnose() {
  local ps line prc=0 room
  room=$((deadline + grace * 1000 - $(now_ms)))
  if [ "$room" -le 0 ]; then
    echo "docker ps -a was not run: nothing was left of the bound and its $grace s kill grace" >&2
  else
    ps="$(timeout -s KILL "$((room / 1000)).$(printf '%03d' $((room % 1000)))" docker ps -a 2>&1)" || prc=$?
    case "$prc" in
      124 | 137) echo "docker ps -a did not answer within the $room ms left of the bound and its $grace s kill grace (exit $prc)" >&2 ;;
      *)
        while IFS= read -r line; do echo "docker ps -a: $line"; done <<<"$ps" >&2
        [ "$prc" = 0 ] || echo "docker ps -a exited $prc" >&2
        grep -i 'removal in progress' <<<"$ps" | sed 's/^/removal in progress: /' >&2 || echo "removal in progress: none listed" >&2
        ;;
    esac
  fi
  sed 's/^/io pressure: /' /proc/pressure/io >&2 || echo "io pressure: /proc/pressure/io could not be read" >&2
}
deadline=$(($(now_ms) + bound * 1000))
rc=0
out="$(timeout -k "$grace" "$bound" docker rm -f -v "$@" 2>&1)" || rc=$?
[ "$rc" != 0 ] || exit 0
case "$rc" in
  124 | 137)
    echo "could not remove $what within its time bound (exit $rc): ${out:-its error is above}" >&2
    diagnose
    exit 1
    ;;
esac
if grep -qvE '^Error response from daemon: removal of container [^ ]+ is already in progress$' <<<"$out"; then
  echo "could not remove $what (exit $rc): $out" >&2
  exit 1
fi
polled=0
while :; do
  left=$((deadline - $(now_ms)))
  if [ "$left" -le 0 ]; then
    if [ "$polled" = 1 ]; then
      echo "could not remove $what within its time bound: it was still there $bound s after Docker said: $out" >&2
      diagnose
      exit 1
    fi
    left=1
  fi
  lrc=0
  still="$(timeout -k "$grace" "$(((left + 999) / 1000))" docker ps -aq --filter "$filter")" || lrc=$?
  case "$lrc" in
    124 | 137)
      echo "could not list the test containers within its time bound while another removal of them was in progress (exit $lrc)" >&2
      diagnose
      exit 1
      ;;
  esac
  if [ "$lrc" != 0 ]; then
    echo "could not list the test databases while another removal of them was in progress (exit $lrc)" >&2
    exit 1
  fi
  [ -n "$still" ] || exit 0
  polled=1
  left=$((deadline - $(now_ms)))
  [ "$left" -gt 0 ] || continue
  [ "$left" -lt 1000 ] || left=1000
  sleep "$((left / 1000)).$(printf '%03d' $((left % 1000)))"
done

#!/usr/bin/env bash
set -euo pipefail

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

tracking_id() {
  local kv=""
  while IFS= read -r -d '' kv || [ -n "$kv" ]; do
    case "$kv" in
      RUNNER_TRACKING_ID=*) printf '%s' "${kv#RUNNER_TRACKING_ID=}"; return 0 ;;
    esac
    kv=""
  done <"/proc/$1/environ"
}

cgroup_of() {
  REPLY=""
  { IFS= read -r -d '' REPLY || [ -n "$REPLY" ]; } 2>/dev/null <"/proc/$1/cgroup" || return 1
  REPLY="${REPLY%$'\n'}"
}

leftover() {
  local pid="$1" cgroup="$2" this="$3" id
  [ -O "/proc/$pid" ] || return 1
  cgroup_of "$pid" || return 1
  [ "$REPLY" = "$cgroup" ] || return 1
  if ! id="$(tracking_id "$pid" 2>/dev/null)"; then
    alive "$pid" || return 1
    echo "could not read the environment of pid $pid, a live process in this job's cgroup" >&2
    exit 1
  fi
  [ -n "$id" ] && [ "$id" != "$this" ]
}

leftovers() {
  local this="${RUNNER_TRACKING_ID:?RUNNER_TRACKING_ID is required: the runner sets it for every job step}"
  local cgroup pid parent dir
  local -A spare=()
  cgroup_of $$ || { echo "could not read this job's cgroup" >&2; exit 1; }
  cgroup="$REPLY"
  pid=$$
  while [ "$pid" -gt 1 ]; do
    spare[$pid]=1
    parent=""
    read -r _ parent _ <<<"$(fields "$pid")" || true
    [ -n "$parent" ] || break
    pid="$parent"
  done
  for dir in /proc/[0-9]*; do
    pid="${dir#/proc/}"
    [ -z "${spare[$pid]:-}" ] || continue
    if leftover "$pid" "$cgroup" "$this"; then echo "$pid"; fi
  done
}

wait_gone() {
  local pid left
  for _ in $(seq 1 40); do
    left=0
    for pid in "$@"; do
      if alive "$pid"; then left=1; fi
    done
    [ "$left" = 1 ] || return 0
    sleep 0.25
  done
  return 1
}

main() {
  for tool in ps sleep cat seq; do
    command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
  done
  : "${RUNNER_TRACKING_ID:?RUNNER_TRACKING_ID is required: the runner sets it for every job step}"
  local stopped=() pids=() found pid what age name
  for _ in 1 2 3; do
    found="$(leftovers)"
    [ -n "$found" ] || break
    mapfile -t pids <<<"$found"
    for pid in "${pids[@]}"; do
      what="$(ps -o etimes=,comm= -p "$pid" 2>/dev/null)" || continue
      read -r age name <<<"$what"
      stopped+=("$name (pid $pid, $age s old)")
      kill -TERM "$pid" 2>/dev/null || true
    done
    if ! wait_gone "${pids[@]}"; then
      for pid in "${pids[@]}"; do kill -KILL "$pid" 2>/dev/null || true; done
      wait_gone "${pids[@]}" || true
    fi
  done
  found="$(leftovers)"
  if [ -n "$found" ]; then
    echo "an earlier job's process did not stop after TERM, 10 s and KILL: ${found//$'\n'/ }" >&2
    exit 1
  fi
  local list=""
  [ ${#stopped[@]} -eq 0 ] || list=": $(printf '%s, ' "${stopped[@]}")"
  echo "PASS: stopped ${#stopped[@]} process(es) an earlier job of this runner left${list%, }"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main
fi

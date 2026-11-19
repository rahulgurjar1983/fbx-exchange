#!/usr/bin/env bash
set -euo pipefail

fatal() {
  echo "$*" >&2
  exit 1
}

stat_of() {
  local s=""
  { IFS= read -r s || [ -n "$s" ]; } 2>/dev/null <"/proc/$1/stat" || return 1
  read -r -a STAT <<<"${s##*) }"
}

alive() {
  stat_of "$1" || return 1
  [ "${STAT[0]}" != Z ]
}

gone() {
  alive "$1" || return 0
  [ "${STAT[19]}" != "$2" ]
}

same() {
  alive "$1" || return 1
  [ "${STAT[19]}" = "$2" ] || return 1
  [ -O "/proc/$1" ] || return 1
  cgroup_of "$1" || return 1
  [ "$REPLY" = "$CGROUP" ]
}

tracking_id() {
  local kv=""
  ID=""
  while IFS= read -r -d '' kv || [ -n "$kv" ]; do
    case "$kv" in
      RUNNER_TRACKING_ID=*) ID="${kv#RUNNER_TRACKING_ID=}"; return 0 ;;
    esac
    kv=""
  done 2>/dev/null <"/proc/$1/environ"
}

cgroup_of() {
  REPLY=""
  { IFS= read -r -d '' REPLY || [ -n "$REPLY" ]; } 2>/dev/null <"/proc/$1/cgroup" || return 1
  REPLY="${REPLY%$'\n'}"
}

setup() {
  THIS="${RUNNER_TRACKING_ID:?RUNNER_TRACKING_ID is required: the runner sets it for every job step}"
  local ws="${GITHUB_WORKSPACE:?GITHUB_WORKSPACE is required}" tools dir root
  tools="${FBX_CI_TOOLS:-${HOME:?HOME is required}/.cache/fbx-ci}"
  root="$(cd "$ws" && pwd -P)" || fatal "could not resolve GITHUB_WORKSPACE $ws"
  ROOTS=("$root")
  for dir in "$tools/target-main" "$tools/target-pr"; do
    [ -d "$dir" ] || continue
    root="$(cd "$dir" && pwd -P)" || fatal "could not resolve the CI target $dir"
    ROOTS+=("$root")
  done
  cgroup_of $$ || fatal "could not read this job's cgroup"
  CGROUP="$REPLY"
}

exe_under_roots() {
  local exe root
  exe="$(readlink "/proc/$1/exe" 2>/dev/null)" || return 2
  exe="${exe% (deleted)}"
  for root in "${ROOTS[@]}"; do
    case "$exe" in "$root"/*) return 0 ;; esac
  done
  return 1
}

leftover() {
  local pid="$1" rc=0
  tracking_id "$pid" || { alive "$pid" && fatal "could not read the environment of pid $pid, a live process in this job's cgroup"; return 1; }
  if [ -n "$ID" ]; then
    [ "$ID" != "$THIS" ]
    return
  fi
  [ "${STAT[1]}" = 1 ] || return 1
  exe_under_roots "$pid" || rc=$?
  [ "$rc" != 2 ] || { alive "$pid" && fatal "could not read the executable of pid $pid, a live orphan in this job's cgroup"; return 1; }
  [ "$rc" = 0 ]
}

collect() {
  local pid parent dir i
  local -A spare=() parents=() starts=() matched=() taken=()
  local -a candidates=() queue=()
  pid=$$
  while [ "$pid" -gt 1 ]; do
    spare[$pid]=1
    stat_of "$pid" || break
    pid="${STAT[1]}"
  done
  for dir in /proc/[0-9]*; do
    pid="${dir#/proc/}"
    [ -z "${spare[$pid]:-}" ] || continue
    [ -O "$dir" ] || continue
    cgroup_of "$pid" || continue
    [ "$REPLY" = "$CGROUP" ] || continue
    alive "$pid" || continue
    parents[$pid]="${STAT[1]}"
    starts[$pid]="${STAT[19]}"
    candidates+=("$pid")
    if leftover "$pid"; then matched[$pid]=1; fi
  done
  K_PID=()
  K_START=()
  K_KIND=()
  for pid in "${candidates[@]}"; do
    [ -n "${matched[$pid]:-}" ] || continue
    [ -z "${matched[${parents[$pid]}]:-}" ] || continue
    queue+=("$pid")
  done
  i=0
  while [ "$i" -lt "${#queue[@]}" ]; do
    parent="${queue[$i]}"
    i=$((i + 1))
    [ -z "${taken[$parent]:-}" ] || continue
    taken[$parent]=1
    K_PID+=("$parent")
    K_START+=("${starts[$parent]}")
    if [ -n "${matched[$parent]:-}" ]; then K_KIND+=(match); else K_KIND+=(child); fi
    for pid in "${candidates[@]}"; do
      if [ "${parents[$pid]}" = "$parent" ]; then queue+=("$pid"); fi
    done
  done
}

leftovers() {
  setup
  collect
  if [ "${#K_PID[@]}" -gt 0 ]; then printf '%s\n' "${K_PID[@]}"; fi
}

qualifies() {
  same "$1" "$2" || return 1
  [ "$3" = child ] || leftover "$1"
}

wait_gone() {
  local i left
  for _ in $(seq 1 40); do
    left=0
    for i in "${!SIGNALLED[@]}"; do
      if qualifies "${K_PID[$i]}" "${K_START[$i]}" "${K_KIND[$i]}"; then left=1; fi
    done
    [ "$left" = 1 ] || return 0
    sleep 0.25
  done
  return 1
}

main() {
  for tool in ps sleep seq readlink; do
    command -v "$tool" >/dev/null || fatal "$tool is required"
  done
  setup
  local stopped=() names=() i pid what age name
  for _ in 1 2 3; do
    collect
    [ "${#K_PID[@]}" -gt 0 ] || break
    names=()
    SIGNALLED=()
    for i in "${!K_PID[@]}"; do
      pid="${K_PID[$i]}"
      qualifies "$pid" "${K_START[$i]}" "${K_KIND[$i]}" || continue
      if ! what="$(ps -o etimes=,comm= -p "$pid" 2>&1)"; then
        qualifies "$pid" "${K_START[$i]}" "${K_KIND[$i]}" || continue
        fatal "could not name pid $pid, a live leftover: ps said: $what"
      fi
      read -r age name <<<"$what"
      names[i]="$name (pid $pid, $age s old)"
    done
    for i in "${!names[@]}"; do
      pid="${K_PID[$i]}"
      qualifies "$pid" "${K_START[$i]}" "${K_KIND[$i]}" || continue
      kill -TERM "$pid" 2>/dev/null || { qualifies "$pid" "${K_START[$i]}" "${K_KIND[$i]}" && fatal "could not send TERM to pid $pid"; continue; }
      SIGNALLED[i]=1
    done
    if ! wait_gone; then
      for i in "${!SIGNALLED[@]}"; do
        pid="${K_PID[$i]}"
        qualifies "$pid" "${K_START[$i]}" "${K_KIND[$i]}" || continue
        kill -KILL "$pid" 2>/dev/null || { qualifies "$pid" "${K_START[$i]}" "${K_KIND[$i]}" && fatal "could not send KILL to pid $pid"; continue; }
      done
      wait_gone || true
    fi
    for i in "${!SIGNALLED[@]}"; do
      if gone "${K_PID[$i]}" "${K_START[$i]}"; then stopped+=("${names[$i]}"); fi
    done
  done
  collect
  if [ "${#K_PID[@]}" -gt 0 ]; then
    fatal "an earlier job's process did not stop after TERM, 10 s and KILL: ${K_PID[*]}"
  fi
  local list=""
  [ ${#stopped[@]} -eq 0 ] || list=": $(printf '%s, ' "${stopped[@]}")"
  echo "PASS: stopped ${#stopped[@]} process(es) an earlier job of this runner left${list%, }"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main
fi

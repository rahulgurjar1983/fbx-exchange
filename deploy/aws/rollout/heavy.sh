exec 6>&2
heavy_waited_ms=0
heavy_opened=no
heavy_locked=no
HEAVY_REASON=""

heavy_say() { printf '%s HOST %s\n' "$(date -u +%FT%T.%3NZ)" "$*" >&6; }

heavy_reading() {
  awk '$1 == "some" { for (i = 2; i <= NF; i++) if ($i ~ /^avg10=[0-9]+(\.[0-9]+)?$/) { sub(/^avg10=/, "", $i); printf "%g\n", $i; found++ } }
       END { exit found == 1 ? 0 : 1 }' "${FBX_ROLLOUT_IO_PRESSURE:-/proc/pressure/io}" 2>/dev/null
}

heavy_above() { awk -v r="$1" -v m="$2" 'BEGIN { exit !(r + 0 > m + 0) }'; }

heavy_admit() {
  local label="${1:?heavy step label}" mode="${2:?heavy step mode}" lock="${FBX_ROLLOUT_HEAVY_LOCK:-/run/fbx-rollout-heavy.lock}"
  local max="${FBX_ROLLOUT_IO_AVG10_MAX:?missing rollout IO pressure bound}" cap="${FBX_ROLLOUT_IO_WAIT_MS:?missing rollout IO wait budget}"
  local poll="${FBX_ROLLOUT_IO_POLL_MS:?missing rollout IO poll budget}" reading why said=no unreadable=no
  [[ "$max" =~ ^[0-9]+$ && "$cap" =~ ^[0-9]+$ && "$poll" =~ ^[1-9][0-9]*$ ]] || { echo "the rollout IO budgets are not whole numbers: $max $cap $poll" >&2; exit 1; }
  case "$mode" in stop | skip) ;; *) echo "heavy step mode is stop or skip, not $mode" >&2; exit 1 ;; esac
  if [ "$heavy_opened" = no ]; then
    exec 7>>"$lock"
    heavy_opened=yes
  fi
  while :; do
    why=""
    unreadable=no
    if [ "$heavy_locked" = no ]; then
      if flock -x -n 7; then heavy_locked=yes; else why="another heavy rollout step holds $lock"; fi
    fi
    if [ "$heavy_locked" = yes ]; then
      if reading="$(heavy_reading)"; then
        if ! heavy_above "$reading" "$max"; then
          heavy_say "IO-GUARD running: $label at IO pressure some avg10=$reading (bound $max, waited $heavy_waited_ms ms)"
          return 0
        fi
        why="IO pressure some avg10=$reading stayed above $max"
      else
        why="IO pressure some avg10 could not be read from ${FBX_ROLLOUT_IO_PRESSURE:-/proc/pressure/io}"
        unreadable=yes
      fi
    fi
    if [ "$unreadable" = yes ] || [ "$heavy_waited_ms" -ge "$cap" ]; then
      HEAVY_REASON="$why for $heavy_waited_ms ms (cap $cap ms)"
      if [ "$mode" = stop ]; then
        heavy_say "STOP io-pressure: $label not started: $HEAVY_REASON; nothing of this step ran"
        exit 75
      fi
      heavy_say "IO-GUARD skipped: $label: $HEAVY_REASON"
      return 75
    fi
    if [ "$said" = no ]; then
      heavy_say "IO-GUARD waiting: $label: $why (bound $max, cap $cap ms)"
      said=yes
    fi
    sleep "$(awk -v ms="$poll" 'BEGIN { printf "%.3f", ms / 1000 }')"
    heavy_waited_ms=$((heavy_waited_ms + poll))
  done
}

heavy_start() {
  heavy_admit "$@" || return
  if ! { renice -n 19 -p "$$" >/dev/null && ionice -c 3 -p "$$"; }; then
    heavy_say "STOP io-priority: $1 could not lower its own CPU and IO priority"
    exit 1
  fi
}

heavy_between() { heavy_admit "$@"; }

heavy_idle() {
  local rc=0
  nice -n 19 ionice -c 3 "$@" 7>&- || rc=$?
  return "$rc"
}

heavy() {
  local label="${1:?heavy step label}" mode="${2:?heavy step mode}"
  shift 2
  heavy_admit "$label" "$mode" || return
  heavy_idle "$@"
}

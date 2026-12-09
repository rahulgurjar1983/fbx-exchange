#!/usr/bin/env bash
set -euo pipefail

command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
home="${HOME:?HOME is required}"

slot_of() {
  if [[ "$1" =~ ^fbx-exchange-dl380-[0-9]+$ ]]; then
    printf 'r1\n'
  elif [[ "$1" =~ ^fbx-exchange-dl380-[0-9]+-(r[1-4]|l1|x[12])$ ]]; then
    printf '%s\n' "${BASH_REMATCH[1]}"
  else
    return 1
  fi
}

registered_name() {
  python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1], encoding="utf-8-sig"))["agentName"])' "$1"
}

if [ -n "${RUNNER_NAME:-}" ]; then
  [ -z "${FBX_SLOT:-}" ] || { echo "FBX_SLOT is $FBX_SLOT in a runner job; a runner's slot comes from its name ($RUNNER_NAME)" >&2; exit 1; }
  slot="$(slot_of "$RUNNER_NAME")" \
    || { echo "runner $RUNNER_NAME has no slot: a slot runner is named fbx-exchange-dl380-<server> (slot r1), fbx-exchange-dl380-<server>-r<2-4> the light runner fbx-exchange-dl380-<server>-l1 or the aux runners fbx-exchange-dl380-<server>-x<1-2>" >&2; exit 1; }
  own=""
  holders=()
  for reg in "$home"/actions-runner-*/.runner; do
    [ -f "$reg" ] || continue
    name="$(registered_name "$reg")" || { echo "could not read the runner registration $reg" >&2; exit 1; }
    held="$(slot_of "$name")" || continue
    [ "$name" != "$RUNNER_NAME" ] || own="$reg"
    [ "$held" != "$slot" ] || holders+=("$reg")
  done
  [ -n "$own" ] || { echo "runner $RUNNER_NAME is not registered under $home/actions-runner-*/.runner on this host" >&2; exit 1; }
  [ "${#holders[@]}" = 1 ] || { echo "slot $slot is held by ${#holders[@]} runners on this host: ${holders[*]}" >&2; exit 1; }
else
  case "${FBX_SLOT:-}" in
    a1 | a2) slot="$FBX_SLOT" ;;
    *) echo "outside a runner job FBX_SLOT must be a1 or a2, not '${FBX_SLOT:-}'; a runner's slot comes from its name" >&2; exit 1 ;;
  esac
fi

if [ "$slot" = r1 ]; then
  tools="$home/.cache/fbx-ci"
  minio_data=/dev/shm/minio-data
else
  tools="$home/.cache/fbx-ci-$slot"
  minio_data="/dev/shm/fbx-$slot-minio-data"
fi
mkdir -p "$tools"
settings="FBX_SLOT=$slot
FBX_CI_TOOLS=$tools
CARGO_HOME=$tools/cargo
RUSTUP_HOME=$tools/rustup
FBX_CI_MINIO_DATA=$minio_data"
if [ -n "${GITHUB_ENV:-}" ]; then
  printf '%s\n' "$settings" >>"$GITHUB_ENV"
fi
if [ -n "${GITHUB_PATH:-}" ]; then
  printf '%s\n' "$tools/cargo/bin" >>"$GITHUB_PATH"
fi
printf '%s\n' "$settings"

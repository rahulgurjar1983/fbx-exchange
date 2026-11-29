#!/usr/bin/env bash
set -euo pipefail

command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
home="${HOME:?HOME is required}"
legacy=/dev/shm/minio-data

runners=()
for reg in "$home"/actions-runner-*/.runner; do
  [ -f "$reg" ] || continue
  name="$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1], encoding="utf-8-sig"))["agentName"])' "$reg")" \
    || { echo "could not read the runner registration $reg" >&2; exit 1; }
  [[ "$name" =~ ^fbx-exchange-dl380-[0-9]+(-r[1-4])?$ ]] && runners+=("$reg")
done
if [ "${#runners[@]}" -gt 1 ]; then
  echo "this host has ${#runners[@]} fbx-exchange runners (${runners[*]}): the one-time clean-up of the old $legacy MinIO is safe only with one, because with two it may belong to an old-branch job running now; remove check/ci_legacy_minio_stop.sh before adding runners (slots-migration.md)" >&2
  exit 1
fi

old=()
others=()
for proc in /proc/[0-9]*; do
  [ -O "$proc" ] || continue
  args=()
  mapfile -d '' -t args <"$proc/cmdline" 2>/dev/null || continue
  named=0
  for a in "${args[@]}"; do [ "$a" != "$legacy" ] || named=1; done
  [ "$named" = 1 ] || continue
  if [ "${#args[@]}" = 5 ] && [ "${args[0]##*/}" = minio ] && [ "${args[1]}" = server ] && [ "${args[2]}" = "$legacy" ] \
    && [ "${args[3]}" = --address ] && [ "${args[4]}" = 127.0.0.1:9100 ]; then
    old+=("${proc#/proc/}")
  else
    others+=("${proc#/proc/} ${args[*]}")
  fi
done
if [ "${#others[@]}" -gt 0 ]; then
  printf '%s\n' "${others[@]}" >&2
  echo "these processes name $legacy with other arguments than the old CI MinIO ('minio server $legacy --address 127.0.0.1:9100'), so the clean-up leaves $legacy and them alone and stops" >&2
  exit 1
fi

runs() { [ -r "/proc/$1/cmdline" ] && tr '\0' '\n' <"/proc/$1/cmdline" | grep -qxF "$legacy"; }
for p in "${old[@]}"; do kill "$p" 2>/dev/null || true; done
for p in "${old[@]}"; do
  for _ in $(seq 1 40); do runs "$p" || break; sleep 0.25; done
  if runs "$p"; then echo "the old CI MinIO $p on $legacy did not stop within 10 s" >&2; exit 1; fi
done
rm -rf "$legacy"
echo "PASS: stopped ${#old[@]} old CI MinIO(s) on $legacy port 9100 and removed $legacy"

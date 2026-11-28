#!/usr/bin/env bash
set -euo pipefail

for tool in python3 grep mktemp; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

register() {
  mkdir -p "$1/actions-runner-$2"
  python3 -I -c 'import json, sys; open(sys.argv[1], "w", encoding="utf-8-sig").write(json.dumps({"agentName": sys.argv[2], "gitHubUrl": "https://github.com/rahulgurjar1983/" + sys.argv[3]}))' \
    "$1/actions-runner-$2/.runner" "$3" "$4"
}

slot() {
  local home="$1"
  shift
  rc=0
  : >"$work/env"
  : >"$work/path"
  env -u FBX_SLOT -u RUNNER_NAME HOME="$home" GITHUB_ENV="$work/env" GITHUB_PATH="$work/path" "$@" "$here/ci_slot.sh" >"$work/out" 2>"$work/err" || rc=$?
}

value() { sed -n "s|^$1=||p" "$2" | head -n 1; }

fail() { echo "FAIL: $1" >&2; cat "$work/out" "$work/err" >&2; exit 1; }

host="$work/host"
register "$host" fbx-exchange fbx-exchange-dl380-7 fbx-exchange
register "$host" fbx-custody fbx-custody-dl380-7 fbx-custody
register "$host" fbx-exchange-r2 fbx-exchange-dl380-7-r2 fbx-exchange

slot "$host" RUNNER_NAME=fbx-exchange-dl380-7
[ "$rc" = 0 ] || fail "the slot of runner fbx-exchange-dl380-7 was refused (exit $rc)"
declare -A first
for key in FBX_SLOT FBX_CI_TOOLS CARGO_HOME RUSTUP_HOME FBX_CI_MINIO_DATA; do
  first[$key]="$(value "$key" "$work/out")"
  [ -n "${first[$key]}" ] || fail "ci_slot.sh printed no $key"
  [ "$(value "$key" "$work/env")" = "${first[$key]}" ] || fail "ci_slot.sh did not write $key=${first[$key]} to GITHUB_ENV"
done
[ "${first[FBX_SLOT]}" = r1 ] || fail "runner fbx-exchange-dl380-7 got slot ${first[FBX_SLOT]}, not r1"
[ "${first[FBX_CI_TOOLS]}" = "$host/.cache/fbx-ci/slots/r1" ] || fail "slot r1's tool home is ${first[FBX_CI_TOOLS]}"
[ "${first[CARGO_HOME]}" = "$host/.cache/fbx-ci/slots/r1/cargo" ] || fail "slot r1's Cargo home is ${first[CARGO_HOME]}"
[ "${first[RUSTUP_HOME]}" = "$host/.cache/fbx-ci/slots/r1/rustup" ] || fail "slot r1's rustup home is ${first[RUSTUP_HOME]}"
[ "${first[FBX_CI_MINIO_DATA]}" = /dev/shm/fbx-r1-minio-data ] || fail "slot r1's MinIO data is ${first[FBX_CI_MINIO_DATA]}"
[ -d "${first[FBX_CI_TOOLS]}" ] || fail "ci_slot.sh did not make slot r1's tool home"
grep -qxF "$host/.cache/fbx-ci/slots/r1/cargo/bin" "$work/path" || fail "ci_slot.sh did not put slot r1's cargo bin on GITHUB_PATH"

slot "$host" RUNNER_NAME=fbx-exchange-dl380-7-r2
[ "$rc" = 0 ] || fail "the slot of runner fbx-exchange-dl380-7-r2 was refused (exit $rc)"
[ "$(value FBX_SLOT "$work/out")" = r2 ] || fail "runner fbx-exchange-dl380-7-r2 did not get slot r2"
for key in FBX_CI_TOOLS CARGO_HOME RUSTUP_HOME FBX_CI_MINIO_DATA; do
  got="$(value "$key" "$work/out")"
  [ -n "$got" ] && [ "$got" != "${first[$key]}" ] || fail "slots r1 and r2 share $key ${first[$key]}"
  case "$got" in "${first[FBX_CI_TOOLS]}" | "${first[FBX_CI_TOOLS]}"/*) fail "slot r2's $key $got is inside slot r1's tool home" ;; esac
done

slot "$host" FBX_SLOT=a1
[ "$rc" = 0 ] && [ "$(value FBX_SLOT "$work/out")" = a1 ] || fail "agent slot a1 was refused outside a runner job (exit $rc)"
[ "$(value CARGO_HOME "$work/out")" = "$host/.cache/fbx-ci/slots/a1/cargo" ] || fail "agent slot a1 did not get its own Cargo home"

refused() {
  local what="$1" says="$2"
  shift 2
  slot "$@"
  [ "$rc" != 0 ] || fail "ci_slot.sh took $what"
  grep -qF -- "$says" "$work/err" || fail "ci_slot.sh refused $what without saying '$says'"
  [ ! -s "$work/env" ] && [ ! -s "$work/path" ] || fail "ci_slot.sh wrote GITHUB_ENV or GITHUB_PATH while it refused $what"
}

refused "a runner slot outside a runner job" "a1 or a2" "$host" FBX_SLOT=r1
refused "no slot at all" "FBX_SLOT" "$host"
refused "an unknown slot name" "a1 or a2" "$host" FBX_SLOT=r9
refused "FBX_SLOT set inside a runner job" "from its name" "$host" RUNNER_NAME=fbx-exchange-dl380-7 FBX_SLOT=r2
refused "a runner name with no slot rule" "fbx-exchange-m93p-4" "$host" RUNNER_NAME=fbx-exchange-m93p-4
refused "a fifth slot" "fbx-exchange-dl380-7-r5" "$host" RUNNER_NAME=fbx-exchange-dl380-7-r5
refused "a runner not registered on this host" "fbx-exchange-dl380-8" "$host" RUNNER_NAME=fbx-exchange-dl380-8

clash="$work/clash"
register "$clash" fbx-exchange fbx-exchange-dl380-7 fbx-exchange
register "$clash" fbx-exchange-b fbx-exchange-dl380-8 fbx-exchange
refused "two runners on one host that hold slot r1" "$clash/actions-runner-fbx-exchange/.runner" "$clash" RUNNER_NAME=fbx-exchange-dl380-7
grep -qF "$clash/actions-runner-fbx-exchange-b/.runner" "$work/err" || fail "ci_slot.sh did not name the other runner's registration that holds slot r1"

echo "PASS: ci_slot.sh gives each runner slot and agent slot its own tool, Cargo and rustup homes and MinIO data, writes them for the job, and refuses an unset, unknown or doubly held slot"

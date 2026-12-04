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
[ "${first[FBX_CI_TOOLS]}" = "$host/.cache/fbx-ci" ] || fail "slot r1's tool home is ${first[FBX_CI_TOOLS]}, not main's $host/.cache/fbx-ci"
[ "${first[CARGO_HOME]}" = "$host/.cache/fbx-ci/cargo" ] || fail "slot r1's Cargo home is ${first[CARGO_HOME]}, not main's $host/.cache/fbx-ci/cargo"
[ "${first[RUSTUP_HOME]}" = "$host/.cache/fbx-ci/rustup" ] || fail "slot r1's rustup home is ${first[RUSTUP_HOME]}, not main's $host/.cache/fbx-ci/rustup"
[ "${first[FBX_CI_MINIO_DATA]}" = /dev/shm/minio-data ] || fail "slot r1's MinIO data is ${first[FBX_CI_MINIO_DATA]}, not main's /dev/shm/minio-data"
[ -d "${first[FBX_CI_TOOLS]}" ] || fail "ci_slot.sh did not make slot r1's tool home"
[ "$(cat "$work/path")" = "$host/.cache/fbx-ci/cargo/bin" ] || fail "slot r1 put '$(cat "$work/path")' on GITHUB_PATH, not main's $host/.cache/fbx-ci/cargo/bin alone"

slot "$host" RUNNER_NAME=fbx-exchange-dl380-7-r2
[ "$rc" = 0 ] || fail "the slot of runner fbx-exchange-dl380-7-r2 was refused (exit $rc)"
[ "$(value FBX_SLOT "$work/out")" = r2 ] || fail "runner fbx-exchange-dl380-7-r2 did not get slot r2"
[ "$(value FBX_CI_TOOLS "$work/out")" = "$host/.cache/fbx-ci-r2" ] || fail "slot r2's tool home is $(value FBX_CI_TOOLS "$work/out"), not $host/.cache/fbx-ci-r2"
[ "$(value FBX_CI_MINIO_DATA "$work/out")" = /dev/shm/fbx-r2-minio-data ] || fail "slot r2's MinIO data is $(value FBX_CI_MINIO_DATA "$work/out")"
for key in FBX_CI_TOOLS CARGO_HOME RUSTUP_HOME FBX_CI_MINIO_DATA; do
  got="$(value "$key" "$work/out")"
  [ -n "$got" ] && [ "$got" != "${first[$key]}" ] || fail "slots r1 and r2 share $key ${first[$key]}"
  case "$got" in "${first[FBX_CI_TOOLS]}" | "${first[FBX_CI_TOOLS]}"/*) fail "slot r2's $key $got is inside slot r1's tool home" ;; esac
done

register "$host" fbx-exchange-l1 fbx-exchange-dl380-7-l1 fbx-exchange
slot "$host" RUNNER_NAME=fbx-exchange-dl380-7-l1
[ "$rc" = 0 ] || fail "the slot of the light runner fbx-exchange-dl380-7-l1 was refused (exit $rc)"
[ "$(value FBX_SLOT "$work/out")" = l1 ] || fail "runner fbx-exchange-dl380-7-l1 did not get slot l1"
[ "$(value FBX_CI_TOOLS "$work/out")" = "$host/.cache/fbx-ci-l1" ] || fail "slot l1's tool home is $(value FBX_CI_TOOLS "$work/out"), not $host/.cache/fbx-ci-l1"
[ "$(value FBX_CI_MINIO_DATA "$work/out")" = /dev/shm/fbx-l1-minio-data ] || fail "slot l1's MinIO data is $(value FBX_CI_MINIO_DATA "$work/out")"
for key in FBX_CI_TOOLS CARGO_HOME RUSTUP_HOME FBX_CI_MINIO_DATA; do
  got="$(value "$key" "$work/out")"
  [ -n "$got" ] && [ "$got" != "${first[$key]}" ] || fail "slots r1 and l1 share $key ${first[$key]}"
done

slot "$host" FBX_SLOT=a1
[ "$rc" = 0 ] && [ "$(value FBX_SLOT "$work/out")" = a1 ] || fail "agent slot a1 was refused outside a runner job (exit $rc)"
[ "$(value CARGO_HOME "$work/out")" = "$host/.cache/fbx-ci-a1/cargo" ] || fail "agent slot a1 did not get its own Cargo home"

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
register "$host" fbx-exchange-x1 fbx-exchange-dl380-7-x1 fbx-exchange
register "$host" fbx-exchange-x2 fbx-exchange-dl380-7-x2 fbx-exchange
for x in x1 x2; do
  slot "$host" RUNNER_NAME=fbx-exchange-dl380-7-$x
  [ "$rc" = 0 ] || fail "the slot of the aux runner fbx-exchange-dl380-7-$x was refused (exit $rc)"
  [ "$(value FBX_SLOT "$work/out")" = "$x" ] || fail "runner fbx-exchange-dl380-7-$x did not get slot $x"
  [ "$(value FBX_CI_TOOLS "$work/out")" = "$host/.cache/fbx-ci-$x" ] || fail "slot $x's tool home is $(value FBX_CI_TOOLS "$work/out")"
  [ "$(value FBX_CI_MINIO_DATA "$work/out")" = "/dev/shm/fbx-$x-minio-data" ] || fail "slot $x's MinIO data is $(value FBX_CI_MINIO_DATA "$work/out")"
done
refused "a third aux slot" "fbx-exchange-dl380-7-x3" "$host" RUNNER_NAME=fbx-exchange-dl380-7-x3
refused "a second light slot" "fbx-exchange-dl380-7-l2" "$host" RUNNER_NAME=fbx-exchange-dl380-7-l2
refused "a runner not registered on this host" "fbx-exchange-dl380-8" "$host" RUNNER_NAME=fbx-exchange-dl380-8

clash="$work/clash"
register "$clash" fbx-exchange fbx-exchange-dl380-7 fbx-exchange
register "$clash" fbx-exchange-b fbx-exchange-dl380-8 fbx-exchange
refused "two runners on one host that hold slot r1" "$clash/actions-runner-fbx-exchange/.runner" "$clash" RUNNER_NAME=fbx-exchange-dl380-7
grep -qF "$clash/actions-runner-fbx-exchange-b/.runner" "$work/err" || fail "ci_slot.sh did not name the other runner's registration that holds slot r1"

echo "PASS: ci_slot.sh gives slot r1 main's tool, Cargo and rustup homes and MinIO data, each other runner slot, the light slot l1, the aux slots x1 and x2 and each agent slot its own tool, Cargo and rustup homes and MinIO data, writes them for the job, and refuses an unset, unknown or doubly held slot"

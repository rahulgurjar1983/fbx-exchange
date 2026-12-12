#!/usr/bin/env bash
set -euo pipefail

stop_out="$("$(dirname "$0")/ci_leftover_stop.sh")"
printf '%s\n' "$stop_out"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
stopped="$(sed -n 's/^PASS: stopped \([0-9][0-9]*\) process(es).*/\1/p' <<<"$stop_out")"
[ -n "$stopped" ] || { echo "the leftover stopper printed no 'PASS: stopped N process(es)' line" >&2; exit 1; }
ws="${GITHUB_WORKSPACE:?GITHUB_WORKSPACE is required}"
ws="$(cd "$ws" && pwd -P)"
list_bound="${FBX_CI_DOCKER_BOUND_S:-60}"
down_bound="${FBX_CI_DOCKER_DOWN_BOUND_S:-180}"
settle_bound="${FBX_CI_DOCKER_SETTLE_S:-300}"
refused() {
  local what="$1" rc="$2" out="$3"
  case "$rc" in 124 | 137) what="$what within its time bound" ;; esac
  echo "could not $what (exit $rc): ${out:-its error is above}" >&2
  exit 1
}

if [ "$stopped" -gt 0 ]; then
  start="$(date +%s)"
  rc=0
  timeout -k 10 "$settle_bound" docker ps -q >/dev/null || rc=$?
  case "$rc" in
    0) echo "Docker answered in $(($(date +%s) - start)) s after $stopped leftover process(es) were stopped (settle bound $settle_bound s)" ;;
    124 | 137)
      echo "Docker did not answer within the settle bound of $settle_bound s after $stopped leftover process(es) were stopped (exit $rc)" >&2
      exit 1
      ;;
    *) refused "list Docker's containers after $stopped leftover process(es) were stopped" "$rc" "" ;;
  esac
fi

projects="$(timeout -k 10 "$list_bound" docker ps -a --format '{{.Label "com.docker.compose.project"}}|{{.Label "com.docker.compose.project.working_dir"}}')" \
  || refused "list Docker's containers" $? ""
sorted="$(sort -u <<<"$projects")" || refused "sort Docker's project list" $? ""
removed=0
while IFS='|' read -r project dir; do
  [ -n "$project" ] || continue
  case "$dir" in
    "$ws" | "$ws"/*)
      out="$(timeout -k 10 "$down_bound" docker compose -p "$project" down -v --remove-orphans --timeout 5 2>&1)" \
        || refused "take down the Compose project $project" $? "$out"
      removed=$((removed + 1))
      ;;
  esac
done <<<"$sorted"

envs="$(timeout -k 10 "$list_bound" docker ps -aq --filter "label=fbx.test-env.root=$ws")" \
  || refused "list this checkout's test databases" $? ""
count=0
if [ -n "$envs" ]; then
  mapfile -t ids <<<"$envs"
  count=${#ids[@]}
  deadline=$(($(date +%s) + list_bound))
  rc=0
  out="$(timeout -k 10 "$list_bound" docker rm -f -v "${ids[@]}" 2>&1)" || rc=$?
  if [ "$rc" != 0 ]; then
    case "$rc" in 124 | 137) refused "remove a test environment's database" "$rc" "$out" ;; esac
    if grep -qvE '^Error response from daemon: removal of container [0-9a-f]+ is already in progress$' <<<"$out"; then
      refused "remove a test environment's database" "$rc" "$out"
    fi
    while :; do
      left=$((deadline - $(date +%s)))
      if [ "$left" -le 0 ]; then
        echo "could not remove a test environment's database within its time bound: it was still there $list_bound s after Docker said: $out" >&2
        exit 1
      fi
      still="$(timeout -k 10 "$left" docker ps -aq --filter "label=fbx.test-env.root=$ws")" \
        || refused "list this checkout's test databases while another removal of them was in progress" $? ""
      [ -n "$still" ] || break
      sleep 1
    done
  fi
fi

out="$(timeout -k 10 "$down_bound" "$(dirname "$0")/test_env.sh" stop 2>&1)" || refused "stop this checkout's test_env.sh environment" $? "$out"
"$(dirname "$0")/ci_minio_stop.sh"

echo "PASS: removed $removed Compose project(s) and $count test database(s) left from this repo's checkout, stopped its test_env.sh environment and slot ${FBX_SLOT:-?}'s MinIO"
